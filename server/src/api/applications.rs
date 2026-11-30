//! Bot applications, slash commands and interactions.
//!
//! * An application *is* a bot user (`UserFlags::BOT`); its token is a
//!   long-lived session token shown once (on creation / reset).
//! * Adding a bot to a guild creates a managed role with the requested
//!   permissions, which must be a subset of the installer's permissions.
//! * Invoking a command creates an `interactions` row with a one-shot token
//!   (only its hash is stored, valid 15 minutes) and delivers
//!   `INTERACTION_CREATE` to the bot's gateway sessions; the bot answers via
//!   the callback route with its own credentials *and* the token.

use super::{Json, Path, no_content};
use crate::auth::{Auth, session};
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::ratelimit::{Quota, quotas};
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;
use std::collections::HashSet;

const MAX_APPS_PER_USER: i64 = 25;
const MAX_COMMANDS: usize = 100;
const MAX_OPTIONS: usize = 25;
const BOT_TOKEN_TTL_DAYS: u32 = 36_500;
const INTERACTION_TTL_SECS: i64 = 15 * 60;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::APPLICATIONS, get(list_apps).post(create_app))
        .route(
            r::APPLICATION,
            get(get_app).patch(update_app).delete(delete_app),
        )
        .route(r::APPLICATION_RESET_TOKEN, post(reset_token))
        .route(r::APPLICATION_COMMANDS, put(put_global_commands))
        .route(r::APPLICATION_GUILD_COMMANDS, put(put_guild_commands))
        .route(r::GUILD_BOTS, post(add_bot))
        .route(r::GUILD_COMMANDS, get(guild_commands))
        .route(r::INTERACTIONS, post(invoke))
        .route(r::INTERACTION_CALLBACK, post(callback))
}

// ─── applications ─────────────────────────────────────────────────────────

async fn load_app(state: &AppState, id: UserId) -> ApiResult<Option<BotApplication>> {
    let q = format!(
        "SELECT a.owner_id, a.description, a.public, a.permissions, a.interactions_url, {}
         FROM applications a JOIN users u ON u.id = a.id WHERE a.id = $1",
        db::user_cols("u", "u_")
    );
    let Some(row) = sqlx::query(&q).bind(id.0).fetch_optional(&state.db).await? else {
        return Ok(None);
    };
    Ok(Some(BotApplication {
        id,
        owner_id: UserId(row.try_get("owner_id")?),
        user: db::user_from_row(&row, "u_")?,
        description: row.try_get("description")?,
        public: row.try_get("public")?,
        token: None,
        permissions: Permissions::from_bits_truncate(row.try_get::<i64, _>("permissions")? as u64),
        interactions_url: row.try_get("interactions_url")?,
    }))
}

/// The application, if `user` owns it (404 otherwise).
async fn owned_app(state: &AppState, user: UserId, id: UserId) -> ApiResult<BotApplication> {
    load_app(state, id)
        .await?
        .filter(|a| a.owner_id == user)
        .ok_or_else(|| ApiError::not_found("application"))
}

async fn list_apps(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<Vec<BotApplication>>> {
    let ids: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM applications WHERE owner_id = $1 ORDER BY id")
            .bind(auth.user_id.0)
            .fetch_all(&state.db)
            .await?;
    let mut out = vec![];
    for id in ids {
        if let Some(a) = load_app(&state, UserId(id)).await? {
            out.push(a);
        }
    }
    Ok(axum::Json(out))
}

fn bot_username(name: &str) -> String {
    name.trim().to_lowercase()
}

async fn create_app(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateApplicationRequest>,
) -> ApiResult<axum::Json<BotApplication>> {
    auth.require_human()?;
    state
        .ratelimit
        .enforce(&format!("app-create:{}", auth.user_id), Quota::new(5, 3600))?;
    let username = bot_username(&req.name);
    Validator::new()
        .check("name", validate::username(&username))
        .check("description", validate::content_text(&req.description, 400))
        .finish()?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM applications WHERE owner_id = $1")
        .bind(auth.user_id.0)
        .fetch_one(&state.db)
        .await?;
    if count >= MAX_APPS_PER_USER {
        return Err(ApiError::bad_request("you have too many applications"));
    }
    let id = UserId::new();
    let mut tx = state.db.begin().await?;
    let taken: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE lower(username) = $1)")
            .bind(&username)
            .fetch_one(&mut *tx)
            .await?;
    if taken {
        return Err(ApiError::new(
            ErrorCode::UsernameTaken,
            "that username is taken",
        ));
    }
    sqlx::query("INSERT INTO users (id, username, flags, approved) VALUES ($1,$2,$3,TRUE)")
        .bind(id.0)
        .bind(&username)
        .bind(UserFlags::BOT.bits() as i32)
        .execute(&mut *tx)
        .await
        .map_err(|e| match ApiError::from(e) {
            e if e.code() == ErrorCode::Conflict => {
                ApiError::new(ErrorCode::UsernameTaken, "that username is taken")
            }
            e => e,
        })?;
    sqlx::query(
        "INSERT INTO applications (id, owner_id, description, public, permissions) VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(id.0)
    .bind(auth.user_id.0)
    .bind(&req.description)
    .bind(req.public)
    .bind(req.permissions.bits() as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let (_, token) =
        session::create(&state, id, "bot token", None, Some(BOT_TOKEN_TTL_DAYS)).await?;
    let mut app = load_app(&state, id).await?.ok_or_else(ApiError::internal)?;
    app.token = Some(token);
    Ok(axum::Json(app))
}

async fn get_app(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<UserId>,
) -> ApiResult<axum::Json<BotApplication>> {
    Ok(axum::Json(owned_app(&state, auth.user_id, id).await?))
}

fn valid_interactions_url(state: &AppState, u: &str) -> bool {
    u.len() <= 512
        && url::Url::parse(u).is_ok_and(|p| {
            p.scheme() == "https"
                || (state.config.security.allow_private_fetch && p.scheme() == "http")
        })
}

async fn update_app(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<UserId>,
    Json(req): Json<UpdateApplicationRequest>,
) -> ApiResult<axum::Json<BotApplication>> {
    owned_app(&state, auth.user_id, id).await?;
    let mut v = Validator::new();
    let username = req.name.as_deref().map(bot_username);
    if let Some(u) = &username {
        v.check("name", validate::username(u));
    }
    if let Some(d) = &req.description {
        v.check("description", validate::content_text(d, 400));
    }
    if let Patch::Set(u) = &req.interactions_url
        && !valid_interactions_url(&state, u)
    {
        v.fail("interactions_url", "must be an https URL");
    }
    v.finish()?;
    let avatar = match &req.avatar {
        Patch::Keep => None,
        Patch::Clear => Some(None),
        Patch::Set(r) => Some(Some(
            crate::media::resolve_image_ref(&state, auth.user_id, r, &[UploadKind::Avatar]).await?,
        )),
    };
    let mut tx = state.db.begin().await?;
    if let Some(u) = &username {
        sqlx::query("UPDATE users SET username = $2 WHERE id = $1")
            .bind(id.0)
            .bind(u)
            .execute(&mut *tx)
            .await
            .map_err(|e| match ApiError::from(e) {
                e if e.code() == ErrorCode::Conflict => {
                    ApiError::new(ErrorCode::UsernameTaken, "that username is taken")
                }
                e => e,
            })?;
    }
    if let Some(a) = avatar {
        sqlx::query("UPDATE users SET avatar_key = $2, avatar_animated = $3 WHERE id = $1")
            .bind(id.0)
            .bind(a.as_ref().map(|x| x.0.clone()))
            .bind(a.as_ref().is_some_and(|x| x.1))
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "UPDATE applications SET description = COALESCE($2, description), public = COALESCE($3, public),
         permissions = COALESCE($4, permissions),
         interactions_url = CASE WHEN $5 THEN $6 ELSE interactions_url END WHERE id = $1",
    )
    .bind(id.0)
    .bind(&req.description)
    .bind(req.public)
    .bind(req.permissions.map(|p| p.bits() as i64))
    .bind(!req.interactions_url.is_keep())
    .bind(match &req.interactions_url {
        Patch::Set(u) => Some(u.clone()),
        _ => None,
    })
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if (username.is_some() || !req.avatar.is_keep())
        && let Some(me) = db::load_current_user(&state.db, id).await?
    {
        crate::api::users::broadcast_user_update(&state, id, &me).await;
    }
    Ok(axum::Json(
        load_app(&state, id).await?.ok_or_else(ApiError::internal)?,
    ))
}

/// Remove a bot from every guild (and its managed roles).
async fn remove_bot_everywhere(state: &AppState, bot: UserId) -> ApiResult<()> {
    let guilds: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT guild_id FROM members WHERE user_id = $1")
            .bind(bot.0)
            .fetch_all(&state.db)
            .await?;
    for g in guilds {
        let g = GuildId(g);
        let roles: Vec<uuid::Uuid> = sqlx::query_scalar(
            "DELETE FROM roles WHERE guild_id = $1 AND managed
               AND id IN (SELECT role_id FROM member_roles WHERE guild_id = $1 AND user_id = $2)
             RETURNING id",
        )
        .bind(g.0)
        .bind(bot.0)
        .fetch_all(&state.db)
        .await?;
        sqlx::query("DELETE FROM members WHERE guild_id = $1 AND user_id = $2")
            .bind(g.0)
            .bind(bot.0)
            .execute(&state.db)
            .await?;
        state.perms.invalidate_guild(g);
        state.perms.invalidate_member(g, bot);
        state.registry.leave_guild(bot, g);
        for role in roles {
            state
                .dispatch(
                    Target::Guild(g),
                    Event::RoleDelete {
                        guild_id: g,
                        role_id: RoleId(role),
                    },
                )
                .await;
        }
        state
            .dispatch(
                Target::Guild(g),
                Event::MemberRemove {
                    guild_id: g,
                    user_id: bot,
                },
            )
            .await;
    }
    Ok(())
}

async fn delete_app(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<UserId>,
) -> ApiResult<StatusCode> {
    owned_app(&state, auth.user_id, id).await?;
    session::revoke_all(&state, id, None).await?;
    remove_bot_everywhere(&state, id).await?;
    // The bot user stays (its messages reference it) but is disabled and its
    // username released.
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM applications WHERE id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE users SET disabled = TRUE, flags = flags | $2, username = $3, avatar_key = NULL WHERE id = $1")
        .bind(id.0)
        .bind(UserFlags::DISABLED.bits() as i32)
        .bind(format!("deleted_bot_{}", &id.0.simple().to_string()[20..]))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(no_content())
}

async fn reset_token(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<UserId>,
) -> ApiResult<axum::Json<BotApplication>> {
    auth.require_human()?;
    let mut app = owned_app(&state, auth.user_id, id).await?;
    session::revoke_all(&state, id, None).await?;
    let (_, token) =
        session::create(&state, id, "bot token", None, Some(BOT_TOKEN_TTL_DAYS)).await?;
    app.token = Some(token);
    Ok(axum::Json(app))
}

// ─── commands ─────────────────────────────────────────────────────────────

fn validate_options(opts: &[CommandOption], depth: u8, v: &mut Validator) {
    if opts.len() > MAX_OPTIONS {
        v.fail("options", "at most 25 options");
    }
    let mut names = HashSet::new();
    for o in opts {
        v.check("options.name", validate::command_name(&o.name));
        if !names.insert(o.name.as_str()) {
            v.fail("options.name", "duplicate option name");
        }
        v.check(
            "options.description",
            validate::display_text(&o.description, 1, 100),
        );
        if o.choices.len() > 25 {
            v.fail("options.choices", "at most 25 choices");
        }
        for c in &o.choices {
            v.check(
                "options.choices.name",
                validate::display_text(&c.name, 1, 100),
            );
            let ok = match &c.value {
                serde_json::Value::String(s) => s.chars().count() <= 100,
                serde_json::Value::Number(_) => true,
                _ => false,
            };
            if !ok {
                v.fail(
                    "options.choices.value",
                    "choice values must be strings or numbers",
                );
            }
        }
        if !o.options.is_empty() {
            if o.kind != CommandOptionKind::SubCommand || depth >= 2 {
                v.fail(
                    "options.options",
                    "only sub-commands may nest options (2 levels)",
                );
            } else {
                validate_options(&o.options, depth + 1, v);
            }
        }
    }
}

fn validate_commands(cmds: &[NewCommand]) -> ApiResult<()> {
    let mut v = Validator::new();
    if cmds.len() > MAX_COMMANDS {
        v.fail("commands", "at most 100 commands");
    }
    let mut names = HashSet::new();
    for c in cmds {
        v.check("name", validate::command_name(&c.name));
        if !names.insert(c.name.as_str()) {
            v.fail("name", "duplicate command name");
        }
        v.check(
            "description",
            validate::display_text(&c.description, 1, 100),
        );
        validate_options(&c.options, 0, &mut v);
    }
    v.finish()
}

fn command_from_row(r: &sqlx::postgres::PgRow) -> sqlx::Result<ApplicationCommand> {
    Ok(ApplicationCommand {
        id: CommandId(r.try_get("id")?),
        application_id: UserId(r.try_get("application_id")?),
        guild_id: r.try_get::<Option<uuid::Uuid>, _>("guild_id")?.map(GuildId),
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        options: serde_json::from_value(r.try_get("options")?).unwrap_or_default(),
        default_member_permissions: r
            .try_get::<Option<i64>, _>("default_member_permissions")?
            .map(|p| Permissions::from_bits_truncate(p as u64)),
    })
}

const COMMAND_COLS: &str =
    "id, application_id, guild_id, name, description, options, default_member_permissions";

/// Owner or the bot itself may manage its commands.
async fn command_manager(state: &AppState, auth: &Auth, app: UserId) -> ApiResult<()> {
    let a = load_app(state, app)
        .await?
        .ok_or_else(|| ApiError::not_found("application"))?;
    if a.owner_id != auth.user_id && auth.user_id != app {
        return Err(ApiError::not_found("application"));
    }
    Ok(())
}

async fn overwrite_commands(
    state: &AppState,
    app: UserId,
    guild: Option<GuildId>,
    cmds: Vec<NewCommand>,
) -> ApiResult<Vec<ApplicationCommand>> {
    validate_commands(&cmds)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM application_commands WHERE application_id = $1 AND guild_id IS NOT DISTINCT FROM $2")
        .bind(app.0)
        .bind(guild.map(|g| g.0))
        .execute(&mut *tx)
        .await?;
    let mut out = vec![];
    for c in cmds {
        let row = sqlx::query(&format!(
            "INSERT INTO application_commands (id, application_id, guild_id, name, description, options, default_member_permissions)
             VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING {COMMAND_COLS}"
        ))
        .bind(CommandId::new().0)
        .bind(app.0)
        .bind(guild.map(|g| g.0))
        .bind(&c.name)
        .bind(c.description.trim())
        .bind(serde_json::to_value(&c.options).unwrap_or_default())
        .bind(c.default_member_permissions.map(|p| p.bits() as i64))
        .fetch_one(&mut *tx)
        .await?;
        out.push(command_from_row(&row)?);
    }
    tx.commit().await?;
    Ok(out)
}

async fn put_global_commands(
    State(state): State<AppState>,
    auth: Auth,
    Path(app): Path<UserId>,
    Json(cmds): Json<Vec<NewCommand>>,
) -> ApiResult<axum::Json<Vec<ApplicationCommand>>> {
    command_manager(&state, &auth, app).await?;
    state
        .ratelimit
        .enforce(&format!("commands:{app}"), quotas::GENERAL_WRITE)?;
    Ok(axum::Json(
        overwrite_commands(&state, app, None, cmds).await?,
    ))
}

async fn put_guild_commands(
    State(state): State<AppState>,
    auth: Auth,
    Path((app, g)): Path<(UserId, GuildId)>,
    Json(cmds): Json<Vec<NewCommand>>,
) -> ApiResult<axum::Json<Vec<ApplicationCommand>>> {
    command_manager(&state, &auth, app).await?;
    if state.perms.member(g, app).await?.is_none() {
        return Err(ApiError::not_found("guild"));
    }
    state
        .ratelimit
        .enforce(&format!("commands:{app}"), quotas::GENERAL_WRITE)?;
    Ok(axum::Json(
        overwrite_commands(&state, app, Some(g), cmds).await?,
    ))
}

async fn guild_commands(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<ApplicationCommand>>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    let rows = sqlx::query(&format!(
        "SELECT {COMMAND_COLS} FROM application_commands c
         WHERE EXISTS(SELECT 1 FROM members m WHERE m.guild_id = $1 AND m.user_id = c.application_id)
           AND (c.guild_id IS NULL OR c.guild_id = $1)
         ORDER BY c.application_id, c.name"
    ))
    .bind(g.0)
    .fetch_all(&state.db)
    .await?;
    let cmds = rows
        .iter()
        .map(command_from_row)
        .collect::<sqlx::Result<Vec<_>>>()?
        .into_iter()
        .filter(|c| {
            c.default_member_permissions
                .is_none_or(|p| access.perms.contains(p))
        })
        .collect();
    Ok(axum::Json(cmds))
}

// ─── installing bots ──────────────────────────────────────────────────────

async fn add_bot(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<AddBotRequest>,
) -> ApiResult<axum::Json<Member>> {
    auth.require_human()?;
    let access = state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_GUILD)
        .await?;
    let app = load_app(&state, req.application_id)
        .await?
        .filter(|a| a.public || a.owner_id == auth.user_id)
        .ok_or_else(|| ApiError::not_found("application"))?;
    let bot = app.id;
    if !access.perms.contains(req.permissions) {
        return Err(ApiError::missing(req.permissions - access.perms));
    }
    if state.perms.member(g, bot).await?.is_some() {
        return Err(ApiError::conflict("that bot is already in this guild"));
    }
    crate::api::invites::add_member(&state, g, bot).await?;
    let role_id = RoleId::new();
    let role_name: String = app
        .user
        .username
        .chars()
        .take(limits::ROLE_NAME_MAX)
        .collect();
    let mut tx = state.db.begin().await?;
    // Bots never sit in onboarding screening.
    sqlx::query("UPDATE members SET pending = FALSE WHERE guild_id = $1 AND user_id = $2")
        .bind(g.0)
        .bind(bot.0)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO roles (id, guild_id, name, position, permissions, managed) VALUES ($1,$2,$3,1,$4,TRUE)",
    )
    .bind(role_id.0)
    .bind(g.0)
    .bind(&role_name)
    .bind(req.permissions.bits() as i64)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO member_roles (guild_id, user_id, role_id) VALUES ($1,$2,$3)")
        .bind(g.0)
        .bind(bot.0)
        .bind(role_id.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::BotAdd,
        Some(bot.to_string()),
        serde_json::json!({ "permissions": req.permissions }),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(g);
    state.perms.invalidate_member(g, bot);
    if let Some(role) = db::load_role(&state.db, g, role_id).await? {
        state
            .dispatch(Target::Guild(g), Event::RoleCreate(role))
            .await;
    }
    let member = db::load_member(&state.db, g, bot)
        .await?
        .ok_or_else(ApiError::internal)?;
    state
        .dispatch(Target::Guild(g), Event::MemberUpdate(member.clone()))
        .await;
    Ok(axum::Json(member))
}

// ─── interactions ─────────────────────────────────────────────────────────

fn options_depth_ok(opts: &[InteractionOptionValue], depth: u8) -> bool {
    opts.len() <= MAX_OPTIONS
        && opts.iter().all(|o| {
            o.name.len() <= 32
                && (o.options.is_empty() || (depth < 2 && options_depth_ok(&o.options, depth + 1)))
        })
}

async fn invoke(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<InvokeCommandRequest>,
) -> ApiResult<StatusCode> {
    auth.require_human()?;
    let access = state.perms.channel(auth.user_id, req.channel_id).await?;
    access.require(Permissions::USE_APPLICATION_COMMANDS)?;
    let g = access
        .guild_id
        .ok_or_else(|| ApiError::bad_request("commands are only available in guilds"))?;
    state
        .ratelimit
        .enforce(&format!("interaction:{}", auth.user_id), quotas::MESSAGE)?;
    let row = sqlx::query(&format!(
        "SELECT {COMMAND_COLS} FROM application_commands WHERE id = $1"
    ))
    .bind(req.command_id.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("command"))?;
    let cmd = command_from_row(&row)?;
    if cmd.guild_id.is_some_and(|cg| cg != g)
        || state.perms.member(g, cmd.application_id).await?.is_none()
    {
        return Err(ApiError::not_found("command"));
    }
    if let Some(p) = cmd.default_member_permissions {
        access.require(p)?;
    }
    let encoded = serde_json::to_string(&req.options).unwrap_or_default();
    if encoded.len() > 8 * 1024 || !options_depth_ok(&req.options, 0) {
        return Err(ApiError::field("options", "options are too large"));
    }
    let token = crate::util::random_token(32);
    let id = InteractionId::new();
    sqlx::query(
        "INSERT INTO interactions (id, application_id, token_hash, channel_id, guild_id, user_id, command_name, expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7, now() + make_interval(secs => $8::float8))",
    )
    .bind(id.0)
    .bind(cmd.application_id.0)
    .bind(crate::util::sha256(token.as_bytes()))
    .bind(req.channel_id.0)
    .bind(g.0)
    .bind(auth.user_id.0)
    .bind(&cmd.name)
    .bind(INTERACTION_TTL_SECS as f64)
    .execute(&state.db)
    .await?;
    let user = db::load_user(&state.db, auth.user_id)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let interaction = Interaction {
        id,
        application_id: cmd.application_id,
        token,
        command_id: cmd.id,
        command_name: cmd.name,
        options: req.options,
        guild_id: Some(g),
        channel_id: req.channel_id,
        user,
        created_at: chrono::Utc::now(),
    };
    state
        .dispatch(
            Target::User(cmd.application_id),
            Event::InteractionCreate(Box::new(interaction)),
        )
        .await;
    Ok(no_content())
}

async fn callback(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, token)): Path<(InteractionId, String)>,
    Json(req): Json<InteractionResponse>,
) -> ApiResult<axum::Json<Message>> {
    /// (application, token hash, channel, guild, invoking user, command name)
    type InteractionRow = (
        uuid::Uuid,
        Vec<u8>,
        uuid::Uuid,
        Option<uuid::Uuid>,
        uuid::Uuid,
        String,
    );
    let not_found = || ApiError::not_found("interaction");
    let row: Option<InteractionRow> = sqlx::query_as(
        "SELECT application_id, token_hash, channel_id, guild_id, user_id, command_name FROM interactions WHERE id = $1",
    )
    .bind(id.0)
    .fetch_optional(&state.db)
    .await?;
    let (app, hash, channel, guild, invoker, command_name) = row.ok_or_else(not_found)?;
    if auth.user_id.0 != app
        || token.len() > 128
        || !crate::util::ct_eq(&crate::util::sha256(token.as_bytes()), &hash)
    {
        return Err(not_found());
    }
    let mut v = Validator::new();
    v.check(
        "content",
        validate::content_text(&req.content, limits::MESSAGE_CONTENT_MAX),
    );
    crate::api::webhooks::validate_embeds(&req.embeds, &mut v);
    if req.content.trim().is_empty() && req.embeds.is_empty() {
        v.fail("content", "response is empty");
    }
    v.finish()?;
    // One response per interaction, within the token's lifetime.
    let claimed = sqlx::query(
        "UPDATE interactions SET responded = TRUE WHERE id = $1 AND NOT responded AND expires_at > now()",
    )
    .bind(id.0)
    .execute(&state.db)
    .await?
    .rows_affected();
    if claimed == 0 {
        return Err(ApiError::conflict(
            "interaction already answered or expired",
        ));
    }
    if let Some(g) = guild
        && state
            .perms
            .member(GuildId(g), auth.user_id)
            .await?
            .is_none()
    {
        return Err(not_found());
    }
    let e2ee: bool = sqlx::query_scalar("SELECT e2ee FROM channels WHERE id = $1")
        .bind(channel)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?;
    if e2ee {
        return Err(ApiError::bad_request("channel is end-to-end encrypted"));
    }
    let user = db::load_user(&state.db, UserId(invoker))
        .await?
        .ok_or_else(not_found)?;
    let guild = guild.map(GuildId);
    let (mentions, mention_roles) =
        crate::api::webhooks::safe_mentions(&state, guild, &req.content).await?;
    let msg = crate::api::messages::insert_message(
        &state,
        crate::api::messages::NewMessage {
            channel_id: ChannelId(channel),
            guild_id: guild,
            author_id: auth.user_id,
            kind: MessageKind::ChatInput,
            content: req.content,
            embeds: req.embeds,
            flags: if req.ephemeral {
                MessageFlags::EPHEMERAL
            } else {
                MessageFlags::empty()
            },
            mentions,
            mention_roles,
            interaction: Some(MessageInteraction {
                id,
                command_name,
                user,
            }),
            ephemeral_user: req.ephemeral.then_some(UserId(invoker)),
            ..Default::default()
        },
    )
    .await?;
    Ok(axum::Json(msg))
}
