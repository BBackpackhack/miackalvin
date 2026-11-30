//! Current user, profiles and synced settings.

use super::{Json, Path, Query};
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::routing::get;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use serde::Deserialize;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::ME, get(get_me).patch(patch_me))
        .route(r::ME_SETTINGS, get(get_settings).put(put_settings))
        .route(r::USER_PROFILE, get(get_profile))
}

async fn get_me(State(state): State<AppState>, auth: Auth) -> ApiResult<axum::Json<CurrentUser>> {
    let me = db::load_current_user(&state.db, auth.user_id)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    Ok(axum::Json(me))
}

/// Display fonts the client bundles for name styles.
pub const NAME_FONTS: &[&str] = &[
    "default",
    "rounded",
    "serif",
    "mono",
    "display",
    "handwritten",
    "pixel",
];

async fn patch_me(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<UpdateProfileRequest>,
) -> ApiResult<axum::Json<CurrentUser>> {
    state.ratelimit.enforce(
        &format!("profile:{}", auth.user_id),
        crate::ratelimit::quotas::GENERAL_WRITE,
    )?;
    let mut v = Validator::new();
    if let Patch::Set(d) = &req.display_name {
        v.check(
            "display_name",
            validate::display_text(d, 1, limits::DISPLAY_NAME_MAX),
        );
    }
    if let Patch::Set(b) = &req.bio {
        v.check("bio", validate::content_text(b, limits::BIO_MAX));
    }
    if let Patch::Set(p) = &req.pronouns {
        v.check(
            "pronouns",
            validate::display_text(p, 1, limits::PRONOUNS_MAX),
        );
    }
    if let Some(e) = &req.email {
        v.check("email", validate::email(e));
    }
    if let Some(ns) = &req.name_style {
        if let Some(f) = &ns.font {
            if !NAME_FONTS.contains(&f.as_str()) {
                v.fail("name_style", "unknown font");
            }
        }
    }
    v.finish()?;

    let mut tx = state.db.begin().await?;
    let uid = auth.user_id.0;
    macro_rules! set_text {
        ($field:expr, $col:literal) => {
            match &$field {
                Patch::Keep => {}
                Patch::Clear => {
                    sqlx::query(concat!("UPDATE users SET ", $col, " = NULL WHERE id = $1"))
                        .bind(uid)
                        .execute(&mut *tx)
                        .await?;
                }
                Patch::Set(s) => {
                    sqlx::query(concat!("UPDATE users SET ", $col, " = $2 WHERE id = $1"))
                        .bind(uid)
                        .bind(s.trim())
                        .execute(&mut *tx)
                        .await?;
                }
            }
        };
    }
    set_text!(req.display_name, "display_name");
    set_text!(req.pronouns, "pronouns");
    match &req.bio {
        Patch::Keep => {}
        Patch::Clear => {
            sqlx::query("UPDATE users SET bio = '' WHERE id = $1")
                .bind(uid)
                .execute(&mut *tx)
                .await?;
        }
        Patch::Set(b) => {
            sqlx::query("UPDATE users SET bio = $2 WHERE id = $1")
                .bind(uid)
                .bind(b)
                .execute(&mut *tx)
                .await?;
        }
    }
    for (patch, kinds, key_col, anim_col) in [
        (
            &req.avatar,
            &[UploadKind::Avatar][..],
            "avatar_key",
            "avatar_animated",
        ),
        (
            &req.banner,
            &[UploadKind::Banner][..],
            "banner_key",
            "banner_animated",
        ),
    ] {
        match patch {
            Patch::Keep => {}
            Patch::Clear => {
                sqlx::query(&format!(
                    "UPDATE users SET {key_col} = NULL, {anim_col} = FALSE WHERE id = $1"
                ))
                .bind(uid)
                .execute(&mut *tx)
                .await?;
            }
            Patch::Set(reference) => {
                let (key, animated) =
                    crate::media::resolve_image_ref(&state, auth.user_id, reference, kinds).await?;
                sqlx::query(&format!(
                    "UPDATE users SET {key_col} = $2, {anim_col} = $3 WHERE id = $1"
                ))
                .bind(uid)
                .bind(key)
                .bind(animated)
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    for (patch, col) in [
        (&req.accent_color, "accent_color"),
        (&req.theme_colors, "theme_colors"),
    ] {
        match patch {
            Patch::Keep => {}
            Patch::Clear => {
                sqlx::query(&format!("UPDATE users SET {col} = NULL WHERE id = $1"))
                    .bind(uid)
                    .execute(&mut *tx)
                    .await?;
            }
            Patch::Set(c) => {
                sqlx::query(&format!("UPDATE users SET {col} = $2 WHERE id = $1"))
                    .bind(uid)
                    .bind(serde_json::to_value(c).unwrap_or_default())
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }
    match &req.profile_effect {
        Patch::Keep => {}
        Patch::Clear => {
            sqlx::query("UPDATE users SET profile_effect_id = NULL WHERE id = $1")
                .bind(uid)
                .execute(&mut *tx)
                .await?;
        }
        Patch::Set(e) => {
            let ok: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM profile_effects WHERE id = $1)")
                    .bind(e.0)
                    .fetch_one(&mut *tx)
                    .await?;
            if !ok {
                return Err(ApiError::field("profile_effect", "unknown effect"));
            }
            sqlx::query("UPDATE users SET profile_effect_id = $2 WHERE id = $1")
                .bind(uid)
                .bind(e.0)
                .execute(&mut *tx)
                .await?;
        }
    }
    match &req.avatar_decoration {
        Patch::Keep => {}
        Patch::Clear => {
            sqlx::query("UPDATE users SET avatar_decoration_id = NULL WHERE id = $1")
                .bind(uid)
                .execute(&mut *tx)
                .await?;
        }
        Patch::Set(d) => {
            let ok: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM avatar_decorations WHERE id = $1)")
                    .bind(d.0)
                    .fetch_one(&mut *tx)
                    .await?;
            if !ok {
                return Err(ApiError::field("avatar_decoration", "unknown decoration"));
            }
            sqlx::query("UPDATE users SET avatar_decoration_id = $2 WHERE id = $1")
                .bind(uid)
                .bind(d.0)
                .execute(&mut *tx)
                .await?;
        }
    }
    if let Some(ns) = &req.name_style {
        sqlx::query("UPDATE users SET name_style = $2 WHERE id = $1")
            .bind(uid)
            .bind(serde_json::to_value(ns).unwrap_or_default())
            .execute(&mut *tx)
            .await?;
    }
    if let Some(e) = &req.email {
        sqlx::query("UPDATE users SET email = $2, email_verified = FALSE WHERE id = $1")
            .bind(uid)
            .bind(e.trim().to_lowercase())
            .execute(&mut *tx)
            .await
            .map_err(|e| match ApiError::from(e) {
                e if e.code() == ErrorCode::Conflict => {
                    ApiError::field("email", "email already in use")
                }
                e => e,
            })?;
    }
    tx.commit().await?;
    let me = db::load_current_user(&state.db, auth.user_id)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    broadcast_user_update(&state, auth.user_id, &me).await;
    Ok(axum::Json(me))
}

/// Tell everyone who can see `user` about their new public profile, and the
/// user's own sessions about the private one.
pub async fn broadcast_user_update(state: &AppState, user: UserId, me: &CurrentUser) {
    let audience = crate::gateway::socket::presence_audience(state, user).await;
    state
        .dispatch(
            Target::Users(audience),
            Event::UserUpdate(me.profile.user.clone()),
        )
        .await;
    state
        .dispatch(
            Target::User(user),
            Event::CurrentUserUpdate(Box::new(me.clone())),
        )
        .await;
}

async fn get_settings(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<UserSettings>> {
    let v: serde_json::Value = sqlx::query_scalar("SELECT settings FROM users WHERE id = $1")
        .bind(auth.user_id.0)
        .fetch_one(&state.db)
        .await?;
    Ok(axum::Json(serde_json::from_value(v).unwrap_or_default()))
}

async fn put_settings(
    State(state): State<AppState>,
    auth: Auth,
    Json(s): Json<UserSettings>,
) -> ApiResult<axum::Json<UserSettings>> {
    if let Some(t) = &s.theme {
        t.validate()
            .map_err(|e| ApiError::field("theme", e.join("; ")))?;
    }
    let json = serde_json::to_value(&s).map_err(|_| ApiError::bad_request("invalid settings"))?;
    if json.to_string().len() > 64 * 1024 {
        return Err(ApiError::too_large("settings too large"));
    }
    sqlx::query("UPDATE users SET settings = $2 WHERE id = $1")
        .bind(auth.user_id.0)
        .bind(&json)
        .execute(&state.db)
        .await?;
    state
        .dispatch(
            Target::User(auth.user_id),
            Event::UserSettingsUpdate(Box::new(s.clone())),
        )
        .await;
    Ok(axum::Json(s))
}

#[derive(Deserialize)]
struct ProfileQuery {
    guild_id: Option<GuildId>,
}

async fn get_profile(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<UserId>,
    Query(q): Query<ProfileQuery>,
) -> ApiResult<axum::Json<UserProfile>> {
    // Only visible if you share a guild/DM/friendship, or it's yourself.
    if id != auth.user_id && !can_see_user(&state, auth.user_id, id).await? {
        return Err(ApiError::not_found("user"));
    }
    let guild = match q.guild_id {
        Some(g) if state.perms.member(g, auth.user_id).await?.is_some() => Some(g),
        _ => None,
    };
    let p = db::load_profile(&state.db, id, Some(auth.user_id), guild)
        .await?
        .ok_or_else(|| ApiError::not_found("user"))?;
    Ok(axum::Json(p))
}

pub async fn can_see_user(state: &AppState, viewer: UserId, target: UserId) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM members a JOIN members b ON a.guild_id = b.guild_id WHERE a.user_id = $1 AND b.user_id = $2)
         OR EXISTS(SELECT 1 FROM relationships WHERE user_id = $1 AND other_id = $2)
         OR EXISTS(SELECT 1 FROM channel_recipients a JOIN channel_recipients b ON a.channel_id = b.channel_id WHERE a.user_id = $1 AND b.user_id = $2)",
    )
    .bind(viewer.0)
    .bind(target.0)
    .fetch_one(&state.db)
    .await?)
}

pub async fn load_relationships(
    db_pool: &sqlx::PgPool,
    user: UserId,
) -> sqlx::Result<Vec<Relationship>> {
    use sqlx::Row;
    let q = format!(
        "SELECT r.kind, r.since, {} FROM relationships r JOIN users u ON u.id = r.other_id WHERE r.user_id = $1",
        db::user_cols("u", "u_")
    );
    let rows = sqlx::query(&q).bind(user.0).fetch_all(db_pool).await?;
    rows.iter()
        .map(|row| {
            Ok(Relationship {
                user: db::user_from_row(row, "u_")?,
                kind: serde_json::from_value(serde_json::Value::String(row.try_get("kind")?))
                    .unwrap_or(RelationshipKind::Friend),
                since: row.try_get("since")?,
            })
        })
        .collect()
}
