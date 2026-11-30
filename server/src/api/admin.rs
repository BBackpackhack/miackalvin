//! Instance administration. Every route requires `INSTANCE_ADMIN`.

use super::{Json, Path, Query, no_content};
use crate::auth::{Auth, session};
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, patch, post};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;

const PAGE: i64 = 50;
pub const EFFECT_MOTIONS: &[&str] = &["rise", "fall", "orbit", "burst", "drift"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::ADMIN_STATS, get(stats))
        .route(r::ADMIN_USERS, get(list_users))
        .route(r::ADMIN_USER, patch(update_user).delete(delete_user))
        .route(r::ADMIN_GUILDS, get(list_guilds))
        .route(r::ADMIN_GUILD, delete(delete_guild))
        .route(r::ADMIN_INSTANCE, get(get_instance).patch(update_instance))
        .route(r::ADMIN_INVITES, get(list_invites).post(create_invite))
        .route(r::ADMIN_INVITE, delete(delete_invite))
        .route(r::ADMIN_REPORTS, get(list_reports))
        .route(r::ADMIN_NOTICE, post(notice))
        .route(r::ADMIN_EFFECTS, post(create_effect))
        .route(r::ADMIN_EFFECT, delete(delete_effect))
        .route(r::ADMIN_DECORATIONS, post(create_decoration))
        .route(r::ADMIN_DECORATION, delete(delete_decoration))
        .route(r::ADMIN_SOUNDS, post(create_default_sound))
}

fn like(q: &str) -> String {
    let mut s = String::from("%");
    for c in q.chars().take(100) {
        if matches!(c, '%' | '_' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('%');
    s
}

async fn stats(State(state): State<AppState>, auth: Auth) -> ApiResult<axum::Json<InstanceStats>> {
    auth.require_admin()?;
    let (users, guilds, messages, storage): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM users WHERE flags & $1 = 0),
                (SELECT count(*) FROM guilds),
                (SELECT count(*) FROM messages WHERE NOT deleted),
                (SELECT COALESCE(sum(size), 0)::bigint FROM uploads)",
    )
    .bind(UserFlags::BOT.bits() as i32)
    .fetch_one(&state.db)
    .await?;
    Ok(axum::Json(InstanceStats {
        users: users.max(0) as u64,
        guilds: guilds.max(0) as u64,
        messages: messages.max(0) as u64,
        storage_bytes: storage.max(0) as u64,
        online_sessions: state.registry.session_count() as u64,
        voice_users: state.voice.connected_count() as u64,
    }))
}

// ─── users ────────────────────────────────────────────────────────────────

fn admin_user_select() -> String {
    format!(
        "SELECT {}, u.email, u.created_at, u.approved, u.disabled,
            (SELECT count(*) FROM members m WHERE m.user_id = u.id) AS guild_count,
            (SELECT COALESCE(sum(size), 0)::bigint FROM uploads up WHERE up.owner_id = u.id) AS storage_bytes
         FROM users u",
        db::user_cols("u", "u_")
    )
}

fn admin_user_from_row(r: &sqlx::postgres::PgRow) -> sqlx::Result<AdminUser> {
    Ok(AdminUser {
        user: db::user_from_row(r, "u_")?,
        email: r.try_get("email")?,
        created_at: r.try_get("created_at")?,
        approved: r.try_get("approved")?,
        disabled: r.try_get("disabled")?,
        guild_count: r.try_get::<i64, _>("guild_count")?.max(0) as u32,
        storage_bytes: r.try_get::<i64, _>("storage_bytes")?.max(0) as u64,
    })
}

async fn load_admin_user(state: &AppState, id: UserId) -> ApiResult<AdminUser> {
    let row = sqlx::query(&format!("{} WHERE u.id = $1", admin_user_select()))
        .bind(id.0)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("user"))?;
    Ok(admin_user_from_row(&row)?)
}

async fn list_users(
    State(state): State<AppState>,
    auth: Auth,
    Query(q): Query<AdminUserQuery>,
) -> ApiResult<axum::Json<Vec<AdminUser>>> {
    auth.require_admin()?;
    let pattern =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(like);
    let rows = sqlx::query(&format!(
        "{} WHERE ($1::text IS NULL OR u.username ILIKE $1 ESCAPE '\\' OR u.email ILIKE $1 ESCAPE '\\' OR u.display_name ILIKE $1 ESCAPE '\\')
           AND (NOT $2 OR NOT u.approved)
         ORDER BY u.created_at, u.id LIMIT $3 OFFSET $4",
        admin_user_select()
    ))
    .bind(pattern)
    .bind(q.pending_only.unwrap_or(false))
    .bind(PAGE)
    .bind(q.offset.unwrap_or(0).min(1_000_000) as i64)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.iter()
            .map(admin_user_from_row)
            .collect::<sqlx::Result<_>>()?,
    ))
}

async fn update_user(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<UserId>,
    Json(req): Json<AdminUpdateUser>,
) -> ApiResult<axum::Json<AdminUser>> {
    auth.require_admin()?;
    load_admin_user(&state, id).await?;
    if id == auth.user_id {
        if req.instance_admin == Some(false) {
            return Err(ApiError::bad_request(
                "you can't remove your own admin rights",
            ));
        }
        if req.disabled == Some(true) {
            return Err(ApiError::bad_request("you can't disable your own account"));
        }
    }
    let mut tx = state.db.begin().await?;
    if let Some(d) = req.disabled {
        sqlx::query(
            "UPDATE users SET disabled = $2,
             flags = CASE WHEN $2 THEN flags | $3 ELSE flags & ~$3 END WHERE id = $1",
        )
        .bind(id.0)
        .bind(d)
        .bind(UserFlags::DISABLED.bits() as i32)
        .execute(&mut *tx)
        .await?;
    }
    if let Some(a) = req.approved {
        sqlx::query("UPDATE users SET approved = $2 WHERE id = $1")
            .bind(id.0)
            .bind(a)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(a) = req.instance_admin {
        sqlx::query(
            "UPDATE users SET flags = CASE WHEN $2 THEN flags | $3 ELSE flags & ~$3 END WHERE id = $1",
        )
        .bind(id.0)
        .bind(a)
        .bind(UserFlags::INSTANCE_ADMIN.bits() as i32)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    if req.disabled == Some(true) || req.approved == Some(false) {
        session::revoke_all(&state, id, None).await?;
    }
    tracing::info!(admin = %auth.user_id, user = %id, ?req, "admin updated user");
    Ok(axum::Json(load_admin_user(&state, id).await?))
}

/// Remove a user from every guild (broadcasting MEMBER_REMOVE).
async fn leave_all_guilds(state: &AppState, user: UserId) -> ApiResult<()> {
    let guilds: Vec<uuid::Uuid> =
        sqlx::query_scalar("DELETE FROM members WHERE user_id = $1 RETURNING guild_id")
            .bind(user.0)
            .fetch_all(&state.db)
            .await?;
    for g in guilds {
        let g = GuildId(g);
        state.perms.invalidate_member(g, user);
        state.registry.leave_guild(user, g);
        state
            .dispatch(
                Target::Guild(g),
                Event::MemberRemove {
                    guild_id: g,
                    user_id: user,
                },
            )
            .await;
    }
    Ok(())
}

/// Accounts are anonymised rather than hard-deleted: their messages keep
/// referencing the (now empty, disabled) user row.
async fn delete_user(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<UserId>,
) -> ApiResult<StatusCode> {
    auth.require_admin()?;
    if id == auth.user_id {
        return Err(ApiError::bad_request(
            "you can't delete your own account here",
        ));
    }
    load_admin_user(&state, id).await?;
    let owns: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM guilds WHERE owner_id = $1)")
        .bind(id.0)
        .fetch_one(&state.db)
        .await?;
    if owns {
        return Err(ApiError::conflict(
            "the user owns guilds; transfer or delete them first",
        ));
    }
    session::revoke_all(&state, id, None).await?;
    leave_all_guilds(&state, id).await?;
    let bots: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM applications WHERE owner_id = $1")
            .bind(id.0)
            .fetch_all(&state.db)
            .await?;
    for b in &bots {
        session::revoke_all(&state, UserId(*b), None).await?;
    }
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE users SET username = 'deleted_user_' || substr(replace(id::text, '-', ''), 21),
            display_name = NULL, email = NULL, email_verified = FALSE, avatar_key = NULL, banner_key = NULL,
            accent_color = NULL, theme_colors = NULL, bio = '', pronouns = NULL, profile_effect_id = NULL,
            avatar_decoration_id = NULL, name_style = '{}', settings = '{}', custom_status = NULL,
            disabled = TRUE, flags = $2 WHERE id = $1",
    )
    .bind(id.0)
    .bind(UserFlags::DISABLED.bits() as i32)
    .execute(&mut *tx)
    .await?;
    let devices: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM devices WHERE user_id = $1")
        .bind(id.0)
        .fetch_all(&mut *tx)
        .await?;
    crate::api::e2ee::drop_welcome_recipients(&mut tx, &devices).await?;
    for q in [
        "DELETE FROM user_credentials WHERE user_id = $1",
        "DELETE FROM webauthn_credentials WHERE user_id = $1",
        "DELETE FROM devices WHERE user_id = $1",
        "DELETE FROM relationships WHERE user_id = $1 OR other_id = $1",
        "DELETE FROM cross_signing_keys WHERE user_id = $1",
        "DELETE FROM key_backups WHERE user_id = $1",
        "DELETE FROM gifs WHERE owner_user = $1",
        "DELETE FROM auth_tickets WHERE user_id = $1",
    ] {
        sqlx::query(q).bind(id.0).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE users SET disabled = TRUE, flags = flags | $2 WHERE id = ANY($1)")
        .bind(&bots)
        .bind(UserFlags::DISABLED.bits() as i32)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    tracing::info!(admin = %auth.user_id, user = %id, "admin deleted user");
    Ok(no_content())
}

// ─── guilds ───────────────────────────────────────────────────────────────

async fn list_guilds(
    State(state): State<AppState>,
    auth: Auth,
    Query(q): Query<DiscoveryQuery>,
) -> ApiResult<axum::Json<Vec<GuildPreview>>> {
    auth.require_admin()?;
    let pattern =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(like);
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM guilds WHERE ($1::text IS NULL OR name ILIKE $1 ESCAPE '\\')
         ORDER BY created_at, id LIMIT $2 OFFSET $3",
    )
    .bind(pattern)
    .bind(PAGE)
    .bind(q.offset.unwrap_or(0).min(1_000_000) as i64)
    .fetch_all(&state.db)
    .await?;
    let mut out = Vec::with_capacity(ids.len());
    for g in ids {
        out.push(crate::api::invites::guild_preview(&state, GuildId(g)).await?);
    }
    Ok(axum::Json(out))
}

async fn delete_guild(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<StatusCode> {
    auth.require_admin()?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM guilds WHERE id = $1)")
        .bind(g.0)
        .fetch_one(&state.db)
        .await?;
    if !exists {
        return Err(ApiError::not_found("guild"));
    }
    let members = db::guild_member_ids(&state.db, g).await?;
    sqlx::query("DELETE FROM guilds WHERE id = $1")
        .bind(g.0)
        .execute(&state.db)
        .await?;
    state.perms.forget_guild(g);
    state.registry.forget_guild(g);
    crate::api::automod::invalidate(g);
    state
        .dispatch(
            Target::Users(members),
            Event::GuildDelete {
                guild_id: g,
                unavailable: false,
            },
        )
        .await;
    tracing::info!(admin = %auth.user_id, guild = %g, "admin deleted guild");
    Ok(no_content())
}

// ─── instance ─────────────────────────────────────────────────────────────

async fn get_instance(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<InstanceInfo>> {
    auth.require_admin()?;
    Ok(axum::Json(
        crate::gateway::ready::instance_info(&state).await?,
    ))
}

async fn update_instance(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<AdminUpdateInstance>,
) -> ApiResult<axum::Json<InstanceInfo>> {
    auth.require_admin()?;
    let mut v = Validator::new();
    if let Some(n) = &req.name {
        v.check("name", validate::display_text(n, 1, 64));
    }
    if let Some(d) = &req.description {
        v.check("description", validate::content_text(d, 500));
    }
    if let Some(m) = req.max_upload_bytes
        && !(1024 * 1024..=crate::api::uploads::UPLOAD_HARD_CAP).contains(&m)
    {
        v.fail("max_upload_bytes", "must be between 1 MiB and 1 GiB");
    }
    v.finish()?;
    sqlx::query(
        "UPDATE instance_settings SET name = COALESCE($1, name), description = COALESCE($2, description),
         registration = COALESCE($3, registration), max_upload_bytes = COALESCE($4, max_upload_bytes)",
    )
    .bind(req.name.as_deref().map(str::trim))
    .bind(&req.description)
    .bind(req.registration.as_ref().map(db::enum_str))
    .bind(req.max_upload_bytes.map(|m| m as i64))
    .execute(&state.db)
    .await?;
    Ok(axum::Json(
        crate::gateway::ready::instance_info(&state).await?,
    ))
}

fn invite_from_row(r: &sqlx::postgres::PgRow) -> sqlx::Result<InstanceInvite> {
    Ok(InstanceInvite {
        code: r.try_get("code")?,
        uses: r.try_get::<i32, _>("uses")?.max(0) as u32,
        max_uses: r
            .try_get::<Option<i32>, _>("max_uses")?
            .map(|v| v.max(0) as u32),
        expires_at: r.try_get("expires_at")?,
        created_by: UserId(r.try_get("created_by")?),
    })
}

async fn list_invites(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<Vec<InstanceInvite>>> {
    auth.require_admin()?;
    let rows = sqlx::query(
        "SELECT code, uses, max_uses, expires_at, created_by FROM instance_invites ORDER BY created_at DESC",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.iter()
            .map(invite_from_row)
            .collect::<sqlx::Result<_>>()?,
    ))
}

async fn create_invite(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateInviteRequest>,
) -> ApiResult<axum::Json<InstanceInvite>> {
    auth.require_admin()?;
    let max_age = req.max_age_secs.unwrap_or(7 * 86400).min(365 * 86400);
    let max_uses = req
        .max_uses
        .filter(|u| *u > 0)
        .map(|u| u.min(100_000) as i32);
    let code = crate::util::random_code(limits::INVITE_CODE_LEN);
    let row = sqlx::query(
        "INSERT INTO instance_invites (code, created_by, max_uses, expires_at)
         VALUES ($1,$2,$3, CASE WHEN $4::int = 0 THEN NULL ELSE now() + make_interval(secs => $4::int) END)
         RETURNING code, uses, max_uses, expires_at, created_by",
    )
    .bind(&code)
    .bind(auth.user_id.0)
    .bind(max_uses)
    .bind(max_age as i32)
    .fetch_one(&state.db)
    .await?;
    Ok(axum::Json(invite_from_row(&row)?))
}

async fn delete_invite(
    State(state): State<AppState>,
    auth: Auth,
    Path(code): Path<String>,
) -> ApiResult<StatusCode> {
    auth.require_admin()?;
    let n = sqlx::query("DELETE FROM instance_invites WHERE code = $1")
        .bind(&code)
        .execute(&state.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("invite"));
    }
    Ok(no_content())
}

async fn list_reports(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<Vec<Report>>> {
    auth.require_admin()?;
    let rows = sqlx::query(&format!(
        "SELECT {} FROM reports ORDER BY created_at DESC LIMIT 500",
        crate::api::reports::REPORT_COLS
    ))
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(crate::api::reports::reports_from_rows(&rows)?))
}

async fn notice(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<NoticeRequest>,
) -> ApiResult<StatusCode> {
    auth.require_admin()?;
    let message = req.message.trim().to_string();
    Validator::new()
        .check(
            "message",
            if message.is_empty() {
                Err("message is required")
            } else {
                validate::content_text(&message, 2000)
            },
        )
        .finish()?;
    state
        .dispatch(Target::Everyone, Event::Notice { message })
        .await;
    Ok(no_content())
}

// ─── cosmetics ────────────────────────────────────────────────────────────

/// A cosmetic asset referenced by key must be the admin's own `cosmetic` upload.
async fn claim_cosmetic_key(state: &AppState, admin: UserId, asset: &Asset) -> ApiResult<()> {
    let n = sqlx::query(
        "UPDATE uploads SET claimed = TRUE WHERE key = $1 AND kind = 'cosmetic' AND owner_id = $2",
    )
    .bind(&asset.key)
    .bind(admin.0)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(ApiError::field(
            "renderer",
            "assets must be cosmetic uploads",
        ));
    }
    Ok(())
}

fn validate_colors(colors: &[Color], min: usize, v: &mut Validator) {
    if colors.len() < min || colors.len() > 16 {
        v.fail("renderer.colors", format!("{min}-16 colours"));
    }
    if colors.iter().any(|c| c.0 > 0xFF_FFFF) {
        v.fail("renderer.colors", "colours are 0xRRGGBB");
    }
}

fn finite_in(x: f32, lo: f32, hi: f32) -> bool {
    x.is_finite() && (lo..=hi).contains(&x)
}

pub fn validate_renderer(r: &EffectRenderer, v: &mut Validator) {
    match r {
        EffectRenderer::Particles {
            colors,
            rate,
            motion,
            size,
            ..
        } => {
            validate_colors(colors, 1, v);
            if !finite_in(*rate, 0.0, 200.0) {
                v.fail("renderer.rate", "0-200 particles per second");
            }
            if !EFFECT_MOTIONS.contains(&motion.as_str()) {
                v.fail("renderer.motion", "rise, fall, orbit, burst or drift");
            }
            if !finite_in(*size, 0.1, 8.0) {
                v.fail("renderer.size", "0.1-8");
            }
        }
        EffectRenderer::Gradient {
            colors,
            speed,
            angle,
        } => {
            validate_colors(colors, 2, v);
            if !finite_in(*speed, 0.0, 10.0) {
                v.fail("renderer.speed", "0-10");
            }
            if !finite_in(*angle, 0.0, 360.0) {
                v.fail("renderer.angle", "0-360");
            }
        }
        EffectRenderer::Overlay { .. } => {}
    }
}

async fn create_effect(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateEffectRequest>,
) -> ApiResult<axum::Json<ProfileEffect>> {
    auth.require_admin()?;
    let mut v = Validator::new();
    v.check("name", validate::display_text(&req.name, 1, 64));
    v.check("description", validate::content_text(&req.description, 200));
    if !req.pack.is_empty() {
        v.check("pack", validate::display_text(&req.pack, 1, 64));
    }
    validate_renderer(&req.renderer, &mut v);
    v.finish()?;
    match &req.renderer {
        EffectRenderer::Particles {
            sprite: Some(a), ..
        }
        | EffectRenderer::Overlay { image: a } => {
            claim_cosmetic_key(&state, auth.user_id, a).await?
        }
        _ => {}
    }
    let id = EffectId::new();
    sqlx::query("INSERT INTO profile_effects (id, name, description, renderer, pack) VALUES ($1,$2,$3,$4,$5)")
        .bind(id.0)
        .bind(req.name.trim())
        .bind(&req.description)
        .bind(serde_json::to_value(&req.renderer).unwrap_or_default())
        .bind(req.pack.trim())
        .execute(&state.db)
        .await?;
    Ok(axum::Json(ProfileEffect {
        id,
        name: req.name.trim().to_string(),
        description: req.description,
        renderer: req.renderer,
        preview: None,
        pack: req.pack.trim().to_string(),
    }))
}

async fn delete_effect(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<EffectId>,
) -> ApiResult<StatusCode> {
    auth.require_admin()?;
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE users SET profile_effect_id = NULL WHERE profile_effect_id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    let n = sqlx::query("DELETE FROM profile_effects WHERE id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("effect"));
    }
    tx.commit().await?;
    Ok(no_content())
}

async fn create_decoration(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateDecorationRequest>,
) -> ApiResult<axum::Json<AvatarDecoration>> {
    auth.require_admin()?;
    let mut v = Validator::new();
    v.check("name", validate::display_text(&req.name, 1, 64));
    if !req.pack.is_empty() {
        v.check("pack", validate::display_text(&req.pack, 1, 64));
    }
    v.finish()?;
    let up = crate::media::claim_upload(
        &state.db,
        auth.user_id,
        req.upload_id,
        &[UploadKind::Cosmetic],
    )
    .await?;
    let id = DecorationId::new();
    sqlx::query("INSERT INTO avatar_decorations (id, name, image_key, animated, pack) VALUES ($1,$2,$3,$4,$5)")
        .bind(id.0)
        .bind(req.name.trim())
        .bind(&up.key)
        .bind(up.animated)
        .bind(req.pack.trim())
        .execute(&state.db)
        .await?;
    Ok(axum::Json(AvatarDecoration {
        id,
        name: req.name.trim().to_string(),
        image: Asset {
            key: up.key,
            animated: up.animated,
        },
        pack: req.pack.trim().to_string(),
    }))
}

async fn delete_decoration(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<DecorationId>,
) -> ApiResult<StatusCode> {
    auth.require_admin()?;
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE users SET avatar_decoration_id = NULL WHERE avatar_decoration_id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    let n = sqlx::query("DELETE FROM avatar_decorations WHERE id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("decoration"));
    }
    tx.commit().await?;
    Ok(no_content())
}

async fn create_default_sound(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateSoundRequest>,
) -> ApiResult<axum::Json<Sound>> {
    auth.require_admin()?;
    Ok(axum::Json(
        crate::api::expressions::insert_sound(&state, None, auth.user_id, req).await?,
    ))
}
