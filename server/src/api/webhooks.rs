//! Incoming webhooks: management (MANAGE_WEBHOOKS) and token-authenticated
//! execution. Tokens are 256-bit random values returned once; only their
//! SHA-256 is stored and comparisons are constant-time.

use super::{Json, Path, no_content};
use crate::auth::Auth;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::ratelimit::{Quota, quotas};
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::validate::is_safe_storage_key;
use miackalvin_proto::*;
use sqlx::Row;
use sqlx::postgres::PgRow;

const MAX_WEBHOOKS_PER_CHANNEL: i64 = 15;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::CHANNEL_WEBHOOKS, get(list_channel).post(create_webhook))
        .route(r::GUILD_WEBHOOKS, get(list_guild))
        .route(r::WEBHOOK, patch(update_webhook).delete(delete_webhook))
        .route(r::WEBHOOK_EXECUTE, post(execute))
}

// ─── shared validation (also used by bot interaction replies) ──────────────

fn http_url(u: &str) -> bool {
    u.len() <= 2048 && url::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "http" | "https"))
}

/// Validate rich embeds sent by bots / webhooks.
pub(crate) fn validate_embeds(embeds: &[Embed], v: &mut Validator) {
    if embeds.len() > limits::MAX_EMBEDS_PER_MESSAGE {
        v.fail("embeds", "too many embeds");
        return;
    }
    let mut total = 0usize;
    let len = |s: &Option<String>| s.as_ref().map(|s| s.chars().count()).unwrap_or(0);
    for e in embeds {
        let checks = [
            (len(&e.title), 256, "title"),
            (len(&e.description), 4096, "description"),
            (len(&e.site_name), 256, "site_name"),
            (len(&e.footer), 2048, "footer"),
            (
                e.author
                    .as_ref()
                    .map(|a| a.name.chars().count())
                    .unwrap_or(0),
                256,
                "author",
            ),
        ];
        for (n, max, field) in checks {
            total += n;
            if n > max {
                v.fail(&format!("embeds.{field}"), "too long");
            }
        }
        for s in [&e.title, &e.description, &e.footer, &e.site_name]
            .into_iter()
            .flatten()
        {
            if validate::content_text(s, 4096).is_err() {
                v.fail("embeds", "contains forbidden characters");
            }
        }
        if e.fields.len() > 25 {
            v.fail("embeds.fields", "at most 25 fields");
        }
        for f in &e.fields {
            total += f.name.chars().count() + f.value.chars().count();
            if f.name.chars().count() > 256 || f.value.chars().count() > 1024 {
                v.fail("embeds.fields", "field too long");
            }
        }
        let urls = [
            e.url.as_deref(),
            e.author.as_ref().and_then(|a| a.url.as_deref()),
        ];
        if urls.into_iter().flatten().any(|u| !http_url(u)) {
            v.fail("embeds.url", "urls must be http(s)");
        }
        for m in [&e.image, &e.thumbnail, &e.video].into_iter().flatten() {
            if !is_safe_storage_key(&m.key) {
                v.fail("embeds.image", "media must reference an uploaded key");
            }
        }
    }
    if total > 6000 {
        v.fail("embeds", "embeds are too long in total");
    }
}

/// User/role mentions allowed for bot & webhook content (no @everyone).
pub(crate) async fn safe_mentions(
    state: &AppState,
    guild: Option<GuildId>,
    content: &str,
) -> ApiResult<(Vec<UserId>, Vec<RoleId>)> {
    let (mut users, mut roles, _) = crate::api::messages::parse_mentions(content);
    users.truncate(limits::MAX_MENTIONS_PER_MESSAGE);
    match guild {
        Some(g) if !roles.is_empty() => {
            let ok: Vec<uuid::Uuid> = sqlx::query_scalar(
                "SELECT id FROM roles WHERE guild_id = $1 AND id = ANY($2) AND mentionable",
            )
            .bind(g.0)
            .bind(roles.iter().map(|r| r.0).collect::<Vec<_>>())
            .fetch_all(&state.db)
            .await?;
            roles.retain(|r| ok.contains(&r.0));
        }
        _ => roles.clear(),
    }
    Ok((users, roles))
}

// ─── management ───────────────────────────────────────────────────────────

const WEBHOOK_COLS: &str = "id, guild_id, channel_id, name, avatar_key, creator_id, created_at";

fn webhook_from_row(r: &PgRow) -> sqlx::Result<Webhook> {
    Ok(Webhook {
        id: WebhookId(r.try_get("id")?),
        guild_id: GuildId(r.try_get("guild_id")?),
        channel_id: ChannelId(r.try_get("channel_id")?),
        name: r.try_get("name")?,
        avatar: db::asset(r.try_get("avatar_key")?, false),
        creator_id: UserId(r.try_get("creator_id")?),
        token: None,
        created_at: r.try_get("created_at")?,
    })
}

fn check_name(n: &str) -> Result<(), &'static str> {
    validate::display_text(n, 1, 80)?;
    let l = n.trim().to_lowercase();
    if l == "everyone" || l == "here" || l.contains("@everyone") {
        return Err("reserved name");
    }
    Ok(())
}

/// Channel must be a guild text-capable, non-E2EE, non-thread channel.
async fn webhook_channel(
    state: &AppState,
    user: UserId,
    c: ChannelId,
) -> ApiResult<crate::perms::ChannelAccess> {
    let access = state
        .perms
        .require_channel(user, c, Permissions::MANAGE_WEBHOOKS)
        .await?;
    if access.guild_id.is_none()
        || !access.kind.is_text()
        || access.kind.is_thread()
        || access.kind.is_private()
    {
        return Err(ApiError::bad_request(
            "webhooks can only post in guild text channels",
        ));
    }
    if access.e2ee {
        return Err(ApiError::bad_request(
            "webhooks can't post in end-to-end encrypted channels",
        ));
    }
    Ok(access)
}

async fn list_channel(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
) -> ApiResult<axum::Json<Vec<Webhook>>> {
    state
        .perms
        .require_channel(auth.user_id, c, Permissions::MANAGE_WEBHOOKS)
        .await?;
    let rows = sqlx::query(&format!(
        "SELECT {WEBHOOK_COLS} FROM webhooks WHERE channel_id = $1 ORDER BY created_at"
    ))
    .bind(c.0)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.iter()
            .map(webhook_from_row)
            .collect::<sqlx::Result<_>>()?,
    ))
}

async fn list_guild(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Webhook>>> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_WEBHOOKS)
        .await?;
    let rows = sqlx::query(&format!(
        "SELECT {WEBHOOK_COLS} FROM webhooks WHERE guild_id = $1 ORDER BY created_at"
    ))
    .bind(g.0)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.iter()
            .map(webhook_from_row)
            .collect::<sqlx::Result<_>>()?,
    ))
}

async fn create_webhook(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
    Json(req): Json<CreateWebhookRequest>,
) -> ApiResult<axum::Json<Webhook>> {
    let access = webhook_channel(&state, auth.user_id, c).await?;
    let g = access.guild_id.ok_or_else(ApiError::internal)?;
    state
        .ratelimit
        .enforce(&format!("webhook:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    Validator::new()
        .check("name", check_name(&req.name))
        .finish()?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM webhooks WHERE channel_id = $1")
        .bind(c.0)
        .fetch_one(&state.db)
        .await?;
    if count >= MAX_WEBHOOKS_PER_CHANNEL {
        return Err(ApiError::bad_request("maximum number of webhooks reached"));
    }
    let avatar = match &req.avatar {
        Some(a) => Some(
            crate::media::resolve_image_ref(&state, auth.user_id, a, &[UploadKind::Avatar])
                .await?
                .0,
        ),
        None => None,
    };
    let token = crate::util::random_token(32);
    let id = WebhookId::new();
    let mut tx = state.db.begin().await?;
    let row = sqlx::query(&format!(
        "INSERT INTO webhooks (id, guild_id, channel_id, name, avatar_key, creator_id, token_hash)
         VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING {WEBHOOK_COLS}"
    ))
    .bind(id.0)
    .bind(g.0)
    .bind(c.0)
    .bind(req.name.trim())
    .bind(&avatar)
    .bind(auth.user_id.0)
    .bind(crate::util::sha256(token.as_bytes()))
    .fetch_one(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::WebhookCreate,
        Some(id.to_string()),
        serde_json::json!({ "name": { "new": req.name.trim() }, "channel_id": c }),
        None,
    )
    .await?;
    tx.commit().await?;
    let mut wh = webhook_from_row(&row)?;
    wh.token = Some(token);
    Ok(axum::Json(wh))
}

/// Load a webhook the user may manage (404 if they can't see it, 403 if they
/// lack MANAGE_WEBHOOKS).
async fn managed_webhook(state: &AppState, user: UserId, id: WebhookId) -> ApiResult<Webhook> {
    let row = sqlx::query(&format!(
        "SELECT {WEBHOOK_COLS} FROM webhooks WHERE id = $1"
    ))
    .bind(id.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("webhook"))?;
    let wh = webhook_from_row(&row)?;
    state
        .perms
        .channel(user, wh.channel_id)
        .await
        .map_err(|_| ApiError::not_found("webhook"))?
        .require(Permissions::MANAGE_WEBHOOKS)?;
    Ok(wh)
}

async fn update_webhook(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<WebhookId>,
    Json(req): Json<UpdateWebhookRequest>,
) -> ApiResult<axum::Json<Webhook>> {
    let mut wh = managed_webhook(&state, auth.user_id, id).await?;
    let mut changes = serde_json::Map::new();
    if let Some(n) = &req.name {
        Validator::new().check("name", check_name(n)).finish()?;
        changes.insert(
            "name".into(),
            serde_json::json!({ "old": wh.name, "new": n.trim() }),
        );
        wh.name = n.trim().to_string();
    }
    if let Some(c) = req.channel_id {
        let access = webhook_channel(&state, auth.user_id, c).await?;
        if access.guild_id != Some(wh.guild_id) {
            return Err(ApiError::field(
                "channel_id",
                "channel must be in the same guild",
            ));
        }
        changes.insert(
            "channel_id".into(),
            serde_json::json!({ "old": wh.channel_id, "new": c }),
        );
        wh.channel_id = c;
    }
    let avatar_key = match &req.avatar {
        Patch::Keep => wh.avatar.as_ref().map(|a| a.key.clone()),
        Patch::Clear => None,
        Patch::Set(a) => Some(
            crate::media::resolve_image_ref(&state, auth.user_id, a, &[UploadKind::Avatar])
                .await?
                .0,
        ),
    };
    wh.avatar = db::asset(avatar_key.clone(), false);
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE webhooks SET name = $2, channel_id = $3, avatar_key = $4 WHERE id = $1")
        .bind(id.0)
        .bind(&wh.name)
        .bind(wh.channel_id.0)
        .bind(&avatar_key)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        wh.guild_id,
        Some(auth.user_id),
        AuditAction::WebhookUpdate,
        Some(id.to_string()),
        serde_json::Value::Object(changes),
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(axum::Json(wh))
}

async fn delete_webhook(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<WebhookId>,
) -> ApiResult<StatusCode> {
    let wh = managed_webhook(&state, auth.user_id, id).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM webhooks WHERE id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        wh.guild_id,
        Some(auth.user_id),
        AuditAction::WebhookDelete,
        Some(id.to_string()),
        serde_json::json!({ "name": { "old": wh.name } }),
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(no_content())
}

// ─── execution ────────────────────────────────────────────────────────────

/// Accept `avatar_url` only when it points at an existing image on this
/// instance's `/media/` (never fetch remote URLs). Returns the storage key.
async fn local_avatar(state: &AppState, url: &str) -> Option<String> {
    let base = state.config.server.public_url.trim_end_matches('/');
    let path = url.strip_prefix(base).unwrap_or(url);
    let key = path.strip_prefix("/media/")?;
    if !is_safe_storage_key(key)
        || !crate::api::uploads::content_type_for_ext(key).starts_with("image/")
    {
        return None;
    }
    state
        .storage
        .exists(key)
        .await
        .ok()?
        .then(|| key.to_string())
}

async fn execute(
    State(state): State<AppState>,
    Path((id, token)): Path<(WebhookId, String)>,
    Json(req): Json<ExecuteWebhookRequest>,
) -> ApiResult<axum::Json<Message>> {
    /// (guild, channel, name, avatar key, creator, token hash)
    type HookRow = (
        uuid::Uuid,
        uuid::Uuid,
        String,
        Option<String>,
        uuid::Uuid,
        Vec<u8>,
    );
    let not_found = || ApiError::not_found("webhook");
    let row: Option<HookRow> = sqlx::query_as(
        "SELECT guild_id, channel_id, name, avatar_key, creator_id, token_hash FROM webhooks WHERE id = $1",
    )
    .bind(id.0)
    .fetch_optional(&state.db)
    .await?;
    let (g, c, name, avatar, creator, hash) = row.ok_or_else(not_found)?;
    if token.len() > 128 || !crate::util::ct_eq(&crate::util::sha256(token.as_bytes()), &hash) {
        return Err(not_found());
    }
    state
        .ratelimit
        .enforce(&format!("webhook-exec:{id}"), Quota::new(30, 60))?;
    let e2ee: bool = sqlx::query_scalar("SELECT e2ee FROM channels WHERE id = $1")
        .bind(c)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?;
    if e2ee {
        return Err(ApiError::bad_request("channel is end-to-end encrypted"));
    }
    let mut v = Validator::new();
    v.check(
        "content",
        validate::content_text(&req.content, limits::MESSAGE_CONTENT_MAX),
    );
    validate_embeds(&req.embeds, &mut v);
    if req.content.trim().is_empty() && req.embeds.is_empty() {
        v.fail("content", "message is empty");
    }
    if let Some(u) = &req.username {
        v.check("username", check_name(u));
    }
    v.finish()?;
    let display = req
        .username
        .as_deref()
        .map(str::trim)
        .map(str::to_string)
        .unwrap_or(name);
    let avatar = match &req.avatar_url {
        Some(u) => local_avatar(&state, u).await.or(avatar),
        None => avatar,
    };
    let (mentions, mention_roles) = safe_mentions(&state, Some(GuildId(g)), &req.content).await?;
    let msg = crate::api::messages::insert_message(
        &state,
        crate::api::messages::NewMessage {
            channel_id: ChannelId(c),
            guild_id: Some(GuildId(g)),
            author_id: UserId(creator),
            kind: MessageKind::Default,
            content: req.content,
            embeds: req.embeds,
            mentions,
            mention_roles,
            webhook: Some((id, display, avatar)),
            ..Default::default()
        },
    )
    .await?;
    Ok(axum::Json(msg))
}
