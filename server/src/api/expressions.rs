//! Custom emoji, stickers, soundboard sounds (guild + instance defaults) and
//! soundboard playback. The loaders are used by GUILD_CREATE.
//!
//! Permissions: creating needs `CREATE_EXPRESSIONS` or `MANAGE_EXPRESSIONS`;
//! editing / deleting needs `MANAGE_EXPRESSIONS`, or `CREATE_EXPRESSIONS` for
//! items you created yourself.

use super::{Json, Path, no_content};
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::perms::GuildAccess;
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;
use sqlx::postgres::PgRow;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::GUILD_EMOJIS, get(list_emojis).post(create_emoji))
        .route(r::GUILD_EMOJI, patch(update_emoji).delete(delete_emoji))
        .route(r::GUILD_STICKERS, get(list_stickers).post(create_sticker))
        .route(r::GUILD_STICKER, axum::routing::delete(delete_sticker))
        .route(r::STICKER, get(get_sticker))
        .route(r::GUILD_SOUNDS, get(list_sounds).post(create_sound))
        .route(r::GUILD_SOUND, patch(update_sound).delete(delete_sound))
        .route(r::DEFAULT_SOUNDS, get(default_sounds))
        .route(r::CHANNEL_SOUNDBOARD, post(play_sound))
}

// ─── shared permission helpers (also used by guild GIF libraries) ─────────

pub(crate) fn require_create(a: &GuildAccess) -> ApiResult<()> {
    if a.perms
        .intersects(Permissions::CREATE_EXPRESSIONS | Permissions::MANAGE_EXPRESSIONS)
    {
        Ok(())
    } else {
        Err(ApiError::missing(Permissions::CREATE_EXPRESSIONS))
    }
}

pub(crate) fn require_manage(a: &GuildAccess, creator: Option<UserId>) -> ApiResult<()> {
    if a.perms.contains(Permissions::MANAGE_EXPRESSIONS)
        || (a.perms.contains(Permissions::CREATE_EXPRESSIONS) && creator == Some(a.user_id))
    {
        Ok(())
    } else {
        Err(ApiError::missing(Permissions::MANAGE_EXPRESSIONS))
    }
}

fn opt_user(r: &PgRow, col: &str) -> sqlx::Result<Option<UserId>> {
    Ok(r.try_get::<Option<uuid::Uuid>, _>(col)?.map(UserId))
}

// ─── loaders ──────────────────────────────────────────────────────────────

fn emoji_from_row(r: &PgRow) -> sqlx::Result<Emoji> {
    let roles: Vec<uuid::Uuid> = r.try_get("roles")?;
    Ok(Emoji {
        id: EmojiId(r.try_get("id")?),
        guild_id: GuildId(r.try_get("guild_id")?),
        name: r.try_get("name")?,
        animated: r.try_get("animated")?,
        key: r.try_get("key")?,
        creator_id: opt_user(r, "creator_id")?,
        roles: roles.into_iter().map(RoleId).collect(),
    })
}

pub async fn load_emojis(db: &sqlx::PgPool, guild: GuildId) -> sqlx::Result<Vec<Emoji>> {
    let rows = sqlx::query(
        "SELECT id, guild_id, name, animated, key, creator_id, roles FROM emojis WHERE guild_id = $1 ORDER BY created_at, id",
    )
    .bind(guild.0)
    .fetch_all(db)
    .await?;
    rows.iter().map(emoji_from_row).collect()
}

fn sticker_from_row(r: &PgRow) -> sqlx::Result<Sticker> {
    Ok(Sticker {
        id: StickerId(r.try_get("id")?),
        guild_id: GuildId(r.try_get("guild_id")?),
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        tags: r.try_get("tags")?,
        format: db::parse_enum_or(&r.try_get::<String, _>("format")?, StickerFormat::Png),
        key: r.try_get("key")?,
    })
}

const STICKER_COLS: &str = "id, guild_id, name, description, tags, format, key, creator_id";

pub async fn load_stickers(db: &sqlx::PgPool, guild: GuildId) -> sqlx::Result<Vec<Sticker>> {
    let rows = sqlx::query(&format!(
        "SELECT {STICKER_COLS} FROM stickers WHERE guild_id = $1 ORDER BY created_at, id"
    ))
    .bind(guild.0)
    .fetch_all(db)
    .await?;
    rows.iter().map(sticker_from_row).collect()
}

fn sound_from_row(r: &PgRow) -> sqlx::Result<Sound> {
    Ok(Sound {
        id: SoundId(r.try_get("id")?),
        guild_id: r.try_get::<Option<uuid::Uuid>, _>("guild_id")?.map(GuildId),
        name: r.try_get("name")?,
        emoji: r
            .try_get::<Option<serde_json::Value>, _>("emoji")?
            .and_then(|v| serde_json::from_value(v).ok()),
        volume: r.try_get("volume")?,
        key: r.try_get("key")?,
        duration_ms: r.try_get::<i32, _>("duration_ms")?.max(0) as u32,
        creator_id: opt_user(r, "creator_id")?,
    })
}

const SOUND_COLS: &str = "id, guild_id, name, emoji, volume, key, duration_ms, creator_id";

/// `guild = None` → instance default sounds.
pub async fn load_sounds(db: &sqlx::PgPool, guild: Option<GuildId>) -> sqlx::Result<Vec<Sound>> {
    let rows = sqlx::query(&format!(
        "SELECT {SOUND_COLS} FROM sounds WHERE guild_id IS NOT DISTINCT FROM $1 ORDER BY created_at, id"
    ))
    .bind(guild.map(|g| g.0))
    .fetch_all(db)
    .await?;
    rows.iter().map(sound_from_row).collect()
}

async fn load_sound(db: &sqlx::PgPool, id: SoundId) -> ApiResult<Option<Sound>> {
    let row = sqlx::query(&format!("SELECT {SOUND_COLS} FROM sounds WHERE id = $1"))
        .bind(id.0)
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| sound_from_row(&r)).transpose()?)
}

// ─── emoji ────────────────────────────────────────────────────────────────

async fn list_emojis(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Emoji>>> {
    state.perms.guild(auth.user_id, g).await?;
    Ok(axum::Json(load_emojis(&state.db, g).await?))
}

/// Roles that may use an emoji: must exist in the guild; `@everyone` is implied.
async fn validate_roles(state: &AppState, g: GuildId, roles: &[RoleId]) -> ApiResult<Vec<RoleId>> {
    let mut roles: Vec<RoleId> = roles
        .iter()
        .copied()
        .filter(|r| !r.is_everyone_of(g))
        .collect();
    roles.sort();
    roles.dedup();
    if roles.len() > 50 {
        return Err(ApiError::field("roles", "too many roles"));
    }
    if !roles.is_empty() {
        let n: i64 =
            sqlx::query_scalar("SELECT count(*) FROM roles WHERE guild_id = $1 AND id = ANY($2)")
                .bind(g.0)
                .bind(roles.iter().map(|r| r.0).collect::<Vec<_>>())
                .fetch_one(&state.db)
                .await?;
        if n as usize != roles.len() {
            return Err(ApiError::field("roles", "unknown role"));
        }
    }
    Ok(roles)
}

async fn broadcast_emojis(state: &AppState, g: GuildId) {
    if let Ok(emojis) = load_emojis(&state.db, g).await {
        state
            .dispatch(
                Target::Guild(g),
                Event::EmojisUpdate {
                    guild_id: g,
                    emojis,
                },
            )
            .await;
    }
}

async fn create_emoji(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<CreateEmojiRequest>,
) -> ApiResult<axum::Json<Emoji>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    require_create(&access)?;
    state
        .ratelimit
        .enforce(&format!("expr:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    Validator::new()
        .check("name", validate::emoji_name(&req.name))
        .finish()?;
    let roles = validate_roles(&state, g, &req.roles).await?;
    let mut tx = state.db.begin().await?;
    // Serialise per-guild creation so the count limit holds.
    sqlx::query("SELECT id FROM guilds WHERE id = $1 FOR UPDATE")
        .bind(g.0)
        .execute(&mut *tx)
        .await?;
    let (count, dup): (i64, bool) = sqlx::query_as(
        "SELECT count(*), COALESCE(bool_or(lower(name) = lower($2)), FALSE) FROM emojis WHERE guild_id = $1",
    )
    .bind(g.0)
    .bind(&req.name)
    .fetch_one(&mut *tx)
    .await?;
    if count >= i64::from(state.config.limits.emojis_per_guild) {
        return Err(ApiError::bad_request("maximum number of emoji reached"));
    }
    if dup {
        return Err(ApiError::conflict("an emoji with that name already exists"));
    }
    let up =
        crate::media::claim_upload(&mut *tx, auth.user_id, req.upload_id, &[UploadKind::Emoji])
            .await?;
    let id = EmojiId::new();
    sqlx::query("INSERT INTO emojis (id, guild_id, name, animated, key, creator_id, roles) VALUES ($1,$2,$3,$4,$5,$6,$7)")
        .bind(id.0)
        .bind(g.0)
        .bind(&req.name)
        .bind(up.animated)
        .bind(&up.key)
        .bind(auth.user_id.0)
        .bind(roles.iter().map(|r| r.0).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::EmojiCreate,
        Some(id.to_string()),
        serde_json::json!({ "name": { "new": req.name } }),
        None,
    )
    .await?;
    tx.commit().await?;
    broadcast_emojis(&state, g).await;
    Ok(axum::Json(Emoji {
        id,
        guild_id: g,
        name: req.name,
        animated: up.animated,
        key: up.key,
        creator_id: Some(auth.user_id),
        roles,
    }))
}

async fn find_emoji(state: &AppState, g: GuildId, id: EmojiId) -> ApiResult<Emoji> {
    let row = sqlx::query(
        "SELECT id, guild_id, name, animated, key, creator_id, roles FROM emojis WHERE guild_id = $1 AND id = $2",
    )
    .bind(g.0)
    .bind(id.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("emoji"))?;
    Ok(emoji_from_row(&row)?)
}

async fn update_emoji(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, EmojiId)>,
    Json(req): Json<UpdateEmojiRequest>,
) -> ApiResult<axum::Json<Emoji>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    let mut emoji = find_emoji(&state, g, id).await?;
    require_manage(&access, emoji.creator_id)?;
    let mut changes = serde_json::Map::new();
    if let Some(name) = &req.name {
        Validator::new()
            .check("name", validate::emoji_name(name))
            .finish()?;
        let dup: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM emojis WHERE guild_id = $1 AND id <> $2 AND lower(name) = lower($3))",
        )
        .bind(g.0)
        .bind(id.0)
        .bind(name)
        .fetch_one(&state.db)
        .await?;
        if dup {
            return Err(ApiError::conflict("an emoji with that name already exists"));
        }
        changes.insert(
            "name".into(),
            serde_json::json!({ "old": emoji.name, "new": name }),
        );
        emoji.name = name.clone();
    }
    if let Some(roles) = &req.roles {
        emoji.roles = validate_roles(&state, g, roles).await?;
        changes.insert("roles".into(), serde_json::json!({ "new": emoji.roles }));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE emojis SET name = $2, roles = $3 WHERE id = $1")
        .bind(id.0)
        .bind(&emoji.name)
        .bind(emoji.roles.iter().map(|r| r.0).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::EmojiUpdate,
        Some(id.to_string()),
        serde_json::Value::Object(changes),
        None,
    )
    .await?;
    tx.commit().await?;
    broadcast_emojis(&state, g).await;
    Ok(axum::Json(emoji))
}

async fn delete_emoji(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, EmojiId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.guild(auth.user_id, g).await?;
    let emoji = find_emoji(&state, g, id).await?;
    require_manage(&access, emoji.creator_id)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM emojis WHERE id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::EmojiDelete,
        Some(id.to_string()),
        serde_json::json!({ "name": { "old": emoji.name } }),
        None,
    )
    .await?;
    tx.commit().await?;
    broadcast_emojis(&state, g).await;
    Ok(no_content())
}

// ─── stickers ─────────────────────────────────────────────────────────────

async fn list_stickers(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Sticker>>> {
    state.perms.guild(auth.user_id, g).await?;
    Ok(axum::Json(load_stickers(&state.db, g).await?))
}

async fn broadcast_stickers(state: &AppState, g: GuildId) {
    if let Ok(stickers) = load_stickers(&state.db, g).await {
        state
            .dispatch(
                Target::Guild(g),
                Event::StickersUpdate {
                    guild_id: g,
                    stickers,
                },
            )
            .await;
    }
}

fn sticker_format(up: &crate::media::UploadRow) -> ApiResult<StickerFormat> {
    Ok(match up.content_type.as_str() {
        "image/png" if up.animated => StickerFormat::Apng,
        "image/png" => StickerFormat::Png,
        "image/webp" => StickerFormat::Webp,
        "image/gif" => StickerFormat::Gif,
        _ => {
            return Err(ApiError::new(
                ErrorCode::UnsupportedMediaType,
                "stickers must be PNG, APNG, WebP or GIF",
            ));
        }
    })
}

async fn create_sticker(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<CreateStickerRequest>,
) -> ApiResult<axum::Json<Sticker>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    require_create(&access)?;
    state
        .ratelimit
        .enforce(&format!("expr:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    Validator::new()
        .check("name", validate::display_text(&req.name, 2, 30))
        .check("description", validate::content_text(&req.description, 100))
        .check(
            "tags",
            if req.tags.chars().count() > 200 {
                Err("too long")
            } else {
                validate::content_text(&req.tags, 200)
            },
        )
        .finish()?;
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT id FROM guilds WHERE id = $1 FOR UPDATE")
        .bind(g.0)
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM stickers WHERE guild_id = $1")
        .bind(g.0)
        .fetch_one(&mut *tx)
        .await?;
    if count >= i64::from(state.config.limits.stickers_per_guild) {
        return Err(ApiError::bad_request("maximum number of stickers reached"));
    }
    let up = crate::media::claim_upload(
        &mut *tx,
        auth.user_id,
        req.upload_id,
        &[UploadKind::Sticker],
    )
    .await?;
    let format = sticker_format(&up)?;
    let id = StickerId::new();
    let name = req.name.trim().to_string();
    sqlx::query("INSERT INTO stickers (id, guild_id, name, description, tags, format, key, creator_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(id.0)
        .bind(g.0)
        .bind(&name)
        .bind(&req.description)
        .bind(&req.tags)
        .bind(db::enum_str(&format))
        .bind(&up.key)
        .bind(auth.user_id.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::StickerCreate,
        Some(id.to_string()),
        serde_json::json!({ "name": { "new": name } }),
        None,
    )
    .await?;
    tx.commit().await?;
    broadcast_stickers(&state, g).await;
    Ok(axum::Json(Sticker {
        id,
        guild_id: g,
        name,
        description: req.description,
        tags: req.tags,
        format,
        key: up.key,
    }))
}

async fn delete_sticker(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, StickerId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.guild(auth.user_id, g).await?;
    let row: Option<(Option<uuid::Uuid>, String)> =
        sqlx::query_as("SELECT creator_id, name FROM stickers WHERE guild_id = $1 AND id = $2")
            .bind(g.0)
            .bind(id.0)
            .fetch_optional(&state.db)
            .await?;
    let (creator, name) = row.ok_or_else(|| ApiError::not_found("sticker"))?;
    require_manage(&access, creator.map(UserId))?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM stickers WHERE id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::StickerDelete,
        Some(id.to_string()),
        serde_json::json!({ "name": { "old": name } }),
        None,
    )
    .await?;
    tx.commit().await?;
    broadcast_stickers(&state, g).await;
    Ok(no_content())
}

/// Any sticker of a guild you're a member of.
async fn get_sticker(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<StickerId>,
) -> ApiResult<axum::Json<Sticker>> {
    let row = sqlx::query(&format!(
        "SELECT {STICKER_COLS} FROM stickers WHERE id = $1"
    ))
    .bind(id.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("sticker"))?;
    let sticker = sticker_from_row(&row)?;
    if state
        .perms
        .member(sticker.guild_id, auth.user_id)
        .await?
        .is_none()
    {
        return Err(ApiError::not_found("sticker"));
    }
    Ok(axum::Json(sticker))
}

// ─── sounds ───────────────────────────────────────────────────────────────

async fn list_sounds(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Sound>>> {
    state.perms.guild(auth.user_id, g).await?;
    Ok(axum::Json(load_sounds(&state.db, Some(g)).await?))
}

async fn default_sounds(
    State(state): State<AppState>,
    _auth: Auth,
) -> ApiResult<axum::Json<Vec<Sound>>> {
    Ok(axum::Json(load_sounds(&state.db, None).await?))
}

fn validate_emoji_ref(e: &ReactionEmoji) -> Result<(), &'static str> {
    match e {
        ReactionEmoji::Unicode { value } => {
            let n = value.chars().count();
            if n == 0 || n > 16 || value.chars().any(validate::is_forbidden_char) {
                return Err("invalid emoji");
            }
            Ok(())
        }
        ReactionEmoji::Custom { name, .. } => validate::emoji_name(name),
    }
}

fn validate_volume(v: f32) -> Result<(), &'static str> {
    if v.is_finite() && (0.0..=1.0).contains(&v) {
        Ok(())
    } else {
        Err("volume must be between 0 and 1")
    }
}

async fn broadcast_sounds(state: &AppState, g: GuildId) {
    if let Ok(sounds) = load_sounds(&state.db, Some(g)).await {
        state
            .dispatch(
                Target::Guild(g),
                Event::SoundsUpdate {
                    guild_id: g,
                    sounds,
                },
            )
            .await;
    }
}

/// Validate + insert a sound (guild sound, or an instance default when
/// `guild` is `None`). Writes the audit log for guild sounds.
pub(crate) async fn insert_sound(
    state: &AppState,
    guild: Option<GuildId>,
    creator: UserId,
    req: CreateSoundRequest,
) -> ApiResult<Sound> {
    let mut v = Validator::new();
    v.check("name", validate::display_text(&req.name, 1, 32));
    v.check("volume", validate_volume(req.volume));
    if let Some(e) = &req.emoji {
        v.check("emoji", validate_emoji_ref(e));
    }
    v.finish()?;
    let mut tx = state.db.begin().await?;
    if let Some(g) = guild {
        sqlx::query("SELECT id FROM guilds WHERE id = $1 FOR UPDATE")
            .bind(g.0)
            .execute(&mut *tx)
            .await?;
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sounds WHERE guild_id IS NOT DISTINCT FROM $1")
            .bind(guild.map(|g| g.0))
            .fetch_one(&mut *tx)
            .await?;
    if count >= i64::from(state.config.limits.sounds_per_guild) {
        return Err(ApiError::bad_request("maximum number of sounds reached"));
    }
    let up =
        crate::media::claim_upload(&mut *tx, creator, req.upload_id, &[UploadKind::Sound]).await?;
    let duration_ms = (up.duration_secs.unwrap_or(0.0) * 1000.0).round().max(0.0) as u32;
    if duration_ms == 0 || duration_ms > limits::SOUND_MAX_MS {
        return Err(ApiError::field("upload_id", "sound is too long"));
    }
    let id = SoundId::new();
    let name = req.name.trim().to_string();
    sqlx::query("INSERT INTO sounds (id, guild_id, name, emoji, volume, key, duration_ms, creator_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(id.0)
        .bind(guild.map(|g| g.0))
        .bind(&name)
        .bind(req.emoji.as_ref().map(|e| serde_json::to_value(e).unwrap_or_default()))
        .bind(req.volume)
        .bind(&up.key)
        .bind(duration_ms as i32)
        .bind(creator.0)
        .execute(&mut *tx)
        .await?;
    if let Some(g) = guild {
        db::audit(
            &mut *tx,
            g,
            Some(creator),
            AuditAction::SoundCreate,
            Some(id.to_string()),
            serde_json::json!({ "name": { "new": name } }),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Sound {
        id,
        guild_id: guild,
        name,
        emoji: req.emoji,
        volume: req.volume,
        key: up.key,
        duration_ms,
        creator_id: Some(creator),
    })
}

async fn create_sound(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<CreateSoundRequest>,
) -> ApiResult<axum::Json<Sound>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    require_create(&access)?;
    state
        .ratelimit
        .enforce(&format!("expr:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let sound = insert_sound(&state, Some(g), auth.user_id, req).await?;
    broadcast_sounds(&state, g).await;
    Ok(axum::Json(sound))
}

async fn find_guild_sound(state: &AppState, g: GuildId, id: SoundId) -> ApiResult<Sound> {
    load_sound(&state.db, id)
        .await?
        .filter(|s| s.guild_id == Some(g))
        .ok_or_else(|| ApiError::not_found("sound"))
}

async fn update_sound(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, SoundId)>,
    Json(req): Json<UpdateSoundRequest>,
) -> ApiResult<axum::Json<Sound>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    let mut sound = find_guild_sound(&state, g, id).await?;
    require_manage(&access, sound.creator_id)?;
    let mut v = Validator::new();
    if let Some(n) = &req.name {
        v.check("name", validate::display_text(n, 1, 32));
    }
    if let Some(vol) = req.volume {
        v.check("volume", validate_volume(vol));
    }
    if let Patch::Set(e) = &req.emoji {
        v.check("emoji", validate_emoji_ref(e));
    }
    v.finish()?;
    if let Some(n) = req.name {
        sound.name = n.trim().to_string();
    }
    if let Some(vol) = req.volume {
        sound.volume = vol;
    }
    match req.emoji {
        Patch::Keep => {}
        Patch::Clear => sound.emoji = None,
        Patch::Set(e) => sound.emoji = Some(e),
    }
    sqlx::query("UPDATE sounds SET name = $2, volume = $3, emoji = $4 WHERE id = $1")
        .bind(id.0)
        .bind(&sound.name)
        .bind(sound.volume)
        .bind(
            sound
                .emoji
                .as_ref()
                .map(|e| serde_json::to_value(e).unwrap_or_default()),
        )
        .execute(&state.db)
        .await?;
    broadcast_sounds(&state, g).await;
    Ok(axum::Json(sound))
}

async fn delete_sound(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, SoundId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.guild(auth.user_id, g).await?;
    let sound = find_guild_sound(&state, g, id).await?;
    require_manage(&access, sound.creator_id)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM sounds WHERE id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::SoundDelete,
        Some(id.to_string()),
        serde_json::json!({ "name": { "old": sound.name } }),
        None,
    )
    .await?;
    tx.commit().await?;
    broadcast_sounds(&state, g).await;
    Ok(no_content())
}

// ─── soundboard ───────────────────────────────────────────────────────────

/// Users currently connected to voice channel `c`.
fn voice_listeners(
    state: &AppState,
    guild: Option<GuildId>,
    c: ChannelId,
    recipients: &[UserId],
) -> Vec<UserId> {
    match guild {
        Some(g) => state
            .voice
            .guild_voice_states(g)
            .into_iter()
            .filter(|v| v.channel_id == Some(c))
            .map(|v| v.user_id)
            .collect(),
        None => recipients
            .iter()
            .copied()
            .filter(|u| {
                state
                    .voice
                    .user_voice_state(*u)
                    .is_some_and(|v| v.channel_id == Some(c))
            })
            .collect(),
    }
}

async fn play_sound(
    State(state): State<AppState>,
    auth: Auth,
    Path(channel): Path<ChannelId>,
    Json(req): Json<PlaySoundRequest>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, channel).await?;
    if !access.kind.is_voice() {
        return Err(ApiError::bad_request("not a voice channel"));
    }
    access.require(Permissions::USE_SOUNDBOARD)?;
    let vs = state
        .voice
        .user_voice_state(auth.user_id)
        .filter(|v| v.channel_id == Some(channel))
        .ok_or_else(|| ApiError::forbidden("you must be connected to this voice channel"))?;
    if vs.deaf || vs.self_deaf || vs.mute || vs.suppress {
        return Err(ApiError::forbidden(
            "you can't use the soundboard while muted or deafened",
        ));
    }
    state
        .ratelimit
        .enforce(&format!("soundboard:{}", auth.user_id), quotas::SOUNDBOARD)?;
    let sound = load_sound(&state.db, req.sound_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sound"))?;
    if req.source_guild_id.is_some() && req.source_guild_id != sound.guild_id {
        return Err(ApiError::not_found("sound"));
    }
    match sound.guild_id {
        None => {}
        Some(g) if Some(g) == access.guild_id => {}
        Some(g) => {
            if state.perms.member(g, auth.user_id).await?.is_none() {
                return Err(ApiError::not_found("sound"));
            }
            access.require(Permissions::USE_EXTERNAL_SOUNDS)?;
        }
    }
    let recipients = if access.guild_id.is_none() {
        db::channel_recipient_ids(&state.db, channel).await?
    } else {
        vec![]
    };
    let listeners = voice_listeners(&state, access.guild_id, channel, &recipients);
    state
        .dispatch(
            Target::Users(listeners),
            Event::SoundboardPlay {
                channel_id: channel,
                user_id: auth.user_id,
                sound_id: sound.id,
                key: sound.key,
                volume: sound.volume,
            },
        )
        .await;
    Ok(no_content())
}
