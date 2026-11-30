//! Guild lifecycle and guild-level channel management.
//! (Foundation implements create + get; the community-core workstream owns the rest.)

use super::{Json, Path};
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::routing::{get, post};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::GUILDS, post(create_guild))
        .route(r::GUILD, get(get_guild))
}

struct TemplateChannel {
    name: &'static str,
    kind: ChannelKind,
    category: Option<usize>,
}

fn template(name: Option<&str>) -> (Vec<&'static str>, Vec<TemplateChannel>) {
    use ChannelKind::*;
    let t = |name, kind, category| TemplateChannel {
        name,
        kind,
        category,
    };
    match name.unwrap_or("default") {
        "blank" => (vec![], vec![t("general", Text, None)]),
        "gaming" => (
            vec!["Information", "Text Channels", "Voice Channels"],
            vec![
                t("welcome", Text, Some(0)),
                t("announcements", Announcement, Some(0)),
                t("general", Text, Some(1)),
                t("clips-and-highlights", Text, Some(1)),
                t("looking-for-group", Forum, Some(1)),
                t("Lobby", Voice, Some(2)),
                t("Gaming", Voice, Some(2)),
            ],
        ),
        "study" => (
            vec!["Information", "Study", "Voice"],
            vec![
                t("welcome", Text, Some(0)),
                t("general", Text, Some(1)),
                t("homework-help", Forum, Some(1)),
                t("resources", Text, Some(1)),
                t("Study Room", Voice, Some(2)),
                t("Lecture Hall", Stage, Some(2)),
            ],
        ),
        "friends" => (
            vec!["Text Channels", "Voice Channels"],
            vec![
                t("general", Text, Some(0)),
                t("memes", Text, Some(0)),
                t("Hangout", Voice, Some(1)),
            ],
        ),
        _ => (
            vec!["Text Channels", "Voice Channels"],
            vec![t("general", Text, Some(0)), t("General", Voice, Some(1))],
        ),
    }
}

async fn create_guild(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateGuildRequest>,
) -> ApiResult<axum::Json<GuildFull>> {
    auth.require_human()?;
    state.ratelimit.enforce(
        &format!("guild-create:{}", auth.user_id),
        crate::ratelimit::Quota::new(10, 3600),
    )?;
    Validator::new()
        .check(
            "name",
            validate::display_text(&req.name, limits::GUILD_NAME_MIN, limits::GUILD_NAME_MAX),
        )
        .finish()?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM members WHERE user_id = $1")
        .bind(auth.user_id.0)
        .fetch_one(&state.db)
        .await?;
    if count as usize >= limits::MAX_GUILDS_PER_USER {
        return Err(ApiError::forbidden("you are in too many guilds"));
    }
    let icon = match &req.icon {
        Some(reference) => Some(
            crate::media::resolve_image_ref(
                &state,
                auth.user_id,
                reference,
                &[UploadKind::GuildIcon],
            )
            .await?,
        ),
        None => None,
    };
    let gid = GuildId::new();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO guilds (id, name, owner_id, icon_key, icon_animated) VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(gid.0)
    .bind(req.name.trim())
    .bind(auth.user_id.0)
    .bind(icon.as_ref().map(|i| i.0.clone()))
    .bind(icon.as_ref().is_some_and(|i| i.1))
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO roles (id, guild_id, name, position, permissions) VALUES ($1,$1,'@everyone',0,$2)")
        .bind(gid.0)
        .bind(Permissions::DEFAULT_EVERYONE.bits() as i64)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO members (guild_id, user_id) VALUES ($1,$2)")
        .bind(gid.0)
        .bind(auth.user_id.0)
        .execute(&mut *tx)
        .await?;
    let (cats, chans) = template(req.template.as_deref());
    let mut cat_ids = vec![];
    for (i, name) in cats.iter().enumerate() {
        let id = ChannelId::new();
        sqlx::query("INSERT INTO channels (id, guild_id, kind, name, position) VALUES ($1,$2,'category',$3,$4)")
            .bind(id.0)
            .bind(gid.0)
            .bind(name)
            .bind(i as i32)
            .execute(&mut *tx)
            .await?;
        cat_ids.push(id);
    }
    let mut system_channel = None;
    for (i, c) in chans.iter().enumerate() {
        let id = ChannelId::new();
        let name = if c.kind.is_voice() || c.kind == ChannelKind::Stage {
            c.name.to_string()
        } else {
            validate::normalize_channel_name(c.name)
        };
        sqlx::query("INSERT INTO channels (id, guild_id, kind, name, position, parent_id, bitrate) VALUES ($1,$2,$3,$4,$5,$6,$7)")
            .bind(id.0)
            .bind(gid.0)
            .bind(db::enum_str(&c.kind))
            .bind(name)
            .bind(i as i32)
            .bind(c.category.map(|ci| cat_ids[ci].0))
            .bind(c.kind.is_voice().then_some(state.config.voice.default_bitrate as i32))
            .execute(&mut *tx)
            .await?;
        if system_channel.is_none()
            && c.kind == ChannelKind::Text
            && (c.name == "general" || c.name == "welcome")
        {
            system_channel = Some(id);
        }
    }
    sqlx::query("UPDATE guilds SET system_channel_id = $2 WHERE id = $1")
        .bind(gid.0)
        .bind(system_channel.map(|c| c.0))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.registry.join_guild(auth.user_id, gid);
    let full = crate::gateway::ready::guild_full(&state, gid, auth.user_id).await?;
    state
        .dispatch(
            Target::User(auth.user_id),
            Event::GuildCreate(Box::new(full.clone())),
        )
        .await;
    Ok(axum::Json(full))
}

async fn get_guild(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Guild>> {
    state.perms.guild(auth.user_id, g).await?;
    Ok(axum::Json(
        db::load_guild(&state.db, g)
            .await?
            .ok_or_else(|| ApiError::not_found("guild"))?,
    ))
}
