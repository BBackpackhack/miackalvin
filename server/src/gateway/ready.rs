//! Builds the READY payload and per-guild GUILD_CREATE payloads.

use crate::db;
use crate::state::AppState;
use miackalvin_proto::gateway::Ready;
use miackalvin_proto::models::*;
use miackalvin_proto::*;
use sqlx::Row;

pub async fn instance_info(state: &AppState) -> anyhow::Result<InstanceInfo> {
    let row = sqlx::query(
        "SELECT name, description, registration, max_upload_bytes, icon_key FROM instance_settings",
    )
    .fetch_one(&state.db)
    .await?;
    Ok(InstanceInfo {
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROTOCOL_VERSION,
        registration: db::parse_enum(row.try_get::<String, _>("registration")?.as_str()),
        max_upload_bytes: row.try_get::<i64, _>("max_upload_bytes")? as u64,
        gif_provider_enabled: state
            .config
            .gifs
            .provider
            .as_deref()
            .is_some_and(|p| p != "none")
            && state.config.gifs.api_key.is_some(),
        voice_enabled: state.config.voice.enabled,
        icon: db::asset(row.try_get("icon_key")?, false),
        captcha_required: false,
        expression_limits: state.config.limits,
        webauthn_rp_id: state
            .config
            .instance
            .webauthn_rp_id
            .clone()
            .unwrap_or_else(|| {
                url::Url::parse(&state.config.server.public_url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_default()
            }),
    })
}

/// Full guild state for `user` (channels filtered by VIEW_CHANNEL).
pub async fn guild_full(
    state: &AppState,
    guild_id: GuildId,
    user: UserId,
) -> crate::ApiResult<GuildFull> {
    let guild = db::load_guild(&state.db, guild_id)
        .await?
        .ok_or_else(|| crate::ApiError::not_found("guild"))?;
    let roles = db::load_roles(&state.db, guild_id).await?;
    let me = db::load_member(&state.db, guild_id, user)
        .await?
        .ok_or_else(|| crate::ApiError::not_found("guild"))?;
    let access = state.perms.guild(user, guild_id).await?;
    let snap = access.snapshot.clone();
    let channels: Vec<Channel> = db::load_guild_channels(&state.db, guild_id)
        .await?
        .into_iter()
        .filter(|c| {
            crate::perms::PermService::compute(&snap, &access.member, user, c.id)
                .is_some_and(|p| p.contains(Permissions::VIEW_CHANNEL))
        })
        .collect();
    let emojis = crate::api::expressions::load_emojis(&state.db, guild_id)
        .await
        .unwrap_or_default();
    let stickers = crate::api::expressions::load_stickers(&state.db, guild_id)
        .await
        .unwrap_or_default();
    let sounds = crate::api::expressions::load_sounds(&state.db, Some(guild_id))
        .await
        .unwrap_or_default();
    let voice_states = state.voice.guild_voice_states(guild_id);
    let scheduled_events = crate::api::events::load_upcoming(&state.db, guild_id, user)
        .await
        .unwrap_or_default();
    Ok(GuildFull {
        guild,
        roles,
        channels,
        emojis,
        stickers,
        sounds,
        me,
        voice_states,
        scheduled_events,
    })
}

pub async fn build(
    state: &AppState,
    user: UserId,
    session_id: String,
    device_id: Option<DeviceId>,
) -> crate::ApiResult<Ready> {
    let current = db::load_current_user(&state.db, user)
        .await?
        .ok_or_else(crate::ApiError::unauthorized)?;
    let guild_ids: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT guild_id FROM members WHERE user_id = $1 ORDER BY joined_at")
            .bind(user.0)
            .fetch_all(&state.db)
            .await?;
    let mut guilds = Vec::with_capacity(guild_ids.len());
    for g in guild_ids {
        match guild_full(state, GuildId(g), user).await {
            Ok(full) => guilds.push(full),
            Err(e) => tracing::warn!(guild = %g, ?e, "skipping guild in READY"),
        }
    }
    let private_channels = db::load_private_channels(&state.db, user).await?;
    let read_states: Vec<ReadState> = sqlx::query_as::<_, (uuid::Uuid, Option<uuid::Uuid>, i32)>(
        "SELECT channel_id, last_read_message_id, mention_count FROM read_states WHERE user_id = $1",
    )
    .bind(user.0)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|(c, m, n)| ReadState { channel_id: ChannelId(c), last_read_message_id: m.map(MessageId), mention_count: n.max(0) as u32 })
    .collect();
    let relationships = crate::api::users::load_relationships(&state.db, user)
        .await
        .unwrap_or_default();
    let mut presence_ids: Vec<UserId> = relationships.iter().map(|r| r.user.id).collect();
    for c in &private_channels {
        presence_ids.extend(c.recipients.iter().map(|u| u.id));
    }
    presence_ids.sort();
    presence_ids.dedup();
    let presences = presence_ids
        .into_iter()
        .filter(|u| *u != user)
        .map(|u| state.registry.presence(u))
        .collect();
    let settings_json: serde_json::Value =
        sqlx::query_scalar("SELECT settings FROM users WHERE id = $1")
            .bind(user.0)
            .fetch_one(&state.db)
            .await?;
    let settings = serde_json::from_value(settings_json).unwrap_or_default();
    Ok(Ready {
        session_id,
        user: current,
        guilds,
        private_channels,
        read_states,
        relationships,
        presences,
        settings,
        instance: instance_info(state).await?,
        device_id,
    })
}
