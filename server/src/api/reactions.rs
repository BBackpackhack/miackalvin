//! Message reactions (unicode + custom emoji, normal + burst).

use super::{Path, Query, no_content};
use crate::api::messages::{channel_target, message_meta};
use crate::auth::Auth;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::perms::ChannelAccess;
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, put};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            r::REACTION_ME,
            put(add_reaction).delete(remove_own_reaction),
        )
        .route(r::REACTION, get(list_reactors).delete(remove_emoji))
        .route(r::REACTION_USER, delete(remove_user_reaction))
        .route(r::REACTIONS, delete(remove_all))
}

/// A reaction emoji resolved against the database.
struct Resolved {
    /// `reactions.emoji_key`: unicode value, or the custom emoji's uuid.
    key: String,
    emoji: ReactionEmoji,
}

fn parse(raw: &str) -> ApiResult<ReactionEmoji> {
    let emoji =
        ReactionEmoji::parse_key(raw).ok_or_else(|| ApiError::bad_request("invalid emoji"))?;
    if let ReactionEmoji::Unicode { value } = &emoji
        && (value.is_ascii()
            || value
                .chars()
                .any(|c| c.is_whitespace() || validate::is_forbidden_char(c)))
    {
        return Err(ApiError::bad_request("invalid emoji"));
    }
    Ok(emoji)
}

fn key_of(e: &ReactionEmoji) -> String {
    match e {
        ReactionEmoji::Unicode { value } => value.clone(),
        ReactionEmoji::Custom { id, .. } => id.to_string(),
    }
}

/// Resolve for *adding*: custom emoji must exist and be usable here.
async fn resolve_for_use(
    state: &AppState,
    access: &ChannelAccess,
    user: UserId,
    raw: &str,
) -> ApiResult<Resolved> {
    let emoji = parse(raw)?;
    let ReactionEmoji::Custom { id, .. } = emoji else {
        return Ok(Resolved {
            key: key_of(&emoji),
            emoji,
        });
    };
    let row: Option<(uuid::Uuid, String, bool, Vec<uuid::Uuid>)> =
        sqlx::query_as("SELECT guild_id, name, animated, roles FROM emojis WHERE id = $1")
            .bind(id.0)
            .fetch_optional(&state.db)
            .await?;
    let (eg, name, animated, roles) = row.ok_or_else(|| ApiError::not_found("emoji"))?;
    let eg = GuildId(eg);
    if access.guild_id != Some(eg) {
        access.require(Permissions::USE_EXTERNAL_EMOJIS)?;
    }
    // Must be a member of the emoji's guild (and hold a whitelisted role, if any).
    let member =
        state.perms.member(eg, user).await?.ok_or_else(|| {
            ApiError::forbidden("you can't use emoji from a server you're not in")
        })?;
    if !roles.is_empty() {
        let owner = state.perms.snapshot(eg).await?.owner_id == user;
        if !owner && !member.roles.iter().any(|r| roles.contains(&r.0)) {
            return Err(ApiError::forbidden("you can't use this emoji"));
        }
    }
    Ok(Resolved {
        key: id.to_string(),
        emoji: ReactionEmoji::Custom { id, name, animated },
    })
}

/// Look up the stored representation of an emoji key on a message (for events
/// when removing), falling back to the parsed form.
async fn stored_emoji(state: &AppState, m: MessageId, raw: &str) -> ApiResult<Resolved> {
    let emoji =
        ReactionEmoji::parse_key(raw).ok_or_else(|| ApiError::bad_request("invalid emoji"))?;
    let key = key_of(&emoji);
    if let ReactionEmoji::Custom { id, .. } = &emoji {
        let row: Option<(String, bool)> = sqlx::query_as(
            "SELECT emoji_name, emoji_animated FROM reactions WHERE message_id = $1 AND emoji_key = $2 LIMIT 1",
        )
        .bind(m.0)
        .bind(&key)
        .fetch_optional(&state.db)
        .await?;
        if let Some((name, animated)) = row {
            return Ok(Resolved {
                key,
                emoji: ReactionEmoji::Custom {
                    id: *id,
                    name,
                    animated,
                },
            });
        }
    }
    Ok(Resolved { key, emoji })
}

async fn add_reaction(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m, raw)): Path<(ChannelId, MessageId, String)>,
    Query(q): Query<ReactionQuery>,
) -> ApiResult<StatusCode> {
    let user = auth.user_id;
    let access = state.perms.channel(user, c).await?;
    access.require(Permissions::READ_MESSAGE_HISTORY)?;
    if let Some(g) = access.guild_id
        && state
            .perms
            .member(g, user)
            .await?
            .is_some_and(|mp| mp.timed_out())
    {
        return Err(ApiError::new(ErrorCode::TimedOut, "you are timed out"));
    }
    message_meta(&state, user, c, m).await?;
    let e = resolve_for_use(&state, &access, user, &raw).await?;
    state
        .ratelimit
        .enforce(&format!("reaction:{user}"), quotas::REACTION)?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM reactions WHERE message_id = $1 AND emoji_key = $2)",
    )
    .bind(m.0)
    .bind(&e.key)
    .fetch_one(&state.db)
    .await?;
    // Starting a new reaction needs ADD_REACTIONS; joining an existing one only
    // needs history access (except in DMs, where a block makes you read-only).
    if !exists || access.guild_id.is_none() {
        access.require(Permissions::ADD_REACTIONS)?;
    }
    if !exists {
        let distinct: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT emoji_key) FROM reactions WHERE message_id = $1",
        )
        .bind(m.0)
        .fetch_one(&state.db)
        .await?;
        if distinct as usize >= limits::MAX_REACTIONS_PER_MESSAGE {
            return Err(ApiError::field(
                "emoji",
                "this message has the maximum number of reactions",
            ));
        }
    }
    let (eid, name, animated) = match &e.emoji {
        ReactionEmoji::Unicode { value } => (None, value.clone(), false),
        ReactionEmoji::Custom { id, name, animated } => (Some(id.0), name.clone(), *animated),
    };
    let n = sqlx::query(
        "INSERT INTO reactions (message_id, user_id, emoji_key, emoji_id, emoji_name, emoji_animated, burst)
         VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
    )
    .bind(m.0)
    .bind(user.0)
    .bind(&e.key)
    .bind(eid)
    .bind(name)
    .bind(animated)
    .bind(q.burst)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n == 1 {
        let target = channel_target(&state, c, access.guild_id).await;
        state
            .dispatch(
                target,
                Event::ReactionAdd {
                    channel_id: c,
                    message_id: m,
                    user_id: user,
                    emoji: e.emoji,
                    burst: q.burst,
                },
            )
            .await;
    }
    Ok(no_content())
}

async fn remove_one(
    state: &AppState,
    access: &ChannelAccess,
    m: MessageId,
    user: UserId,
    raw: &str,
    burst: bool,
) -> ApiResult<()> {
    let e = stored_emoji(state, m, raw).await?;
    let n = sqlx::query(
        "DELETE FROM reactions WHERE message_id = $1 AND user_id = $2 AND emoji_key = $3 AND burst = $4",
    )
    .bind(m.0)
    .bind(user.0)
    .bind(&e.key)
    .bind(burst)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n == 1 {
        let target = channel_target(state, access.channel_id, access.guild_id).await;
        state
            .dispatch(
                target,
                Event::ReactionRemove {
                    channel_id: access.channel_id,
                    message_id: m,
                    user_id: user,
                    emoji: e.emoji,
                    burst,
                },
            )
            .await;
    }
    Ok(())
}

async fn remove_own_reaction(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m, raw)): Path<(ChannelId, MessageId, String)>,
    Query(q): Query<ReactionQuery>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    message_meta(&state, auth.user_id, c, m).await?;
    remove_one(&state, &access, m, auth.user_id, &raw, q.burst).await?;
    Ok(no_content())
}

async fn remove_user_reaction(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m, raw, target)): Path<(ChannelId, MessageId, String, UserId)>,
    Query(q): Query<ReactionQuery>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if target != auth.user_id {
        if access.guild_id.is_none() {
            return Err(ApiError::forbidden(
                "you can only remove your own reactions here",
            ));
        }
        access.require(Permissions::MANAGE_MESSAGES)?;
    }
    message_meta(&state, auth.user_id, c, m).await?;
    remove_one(&state, &access, m, target, &raw, q.burst).await?;
    Ok(no_content())
}

async fn list_reactors(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m, raw)): Path<(ChannelId, MessageId, String)>,
) -> ApiResult<axum::Json<Vec<User>>> {
    let access = state.perms.channel(auth.user_id, c).await?;
    access.require(Permissions::READ_MESSAGE_HISTORY)?;
    message_meta(&state, auth.user_id, c, m).await?;
    let emoji =
        ReactionEmoji::parse_key(&raw).ok_or_else(|| ApiError::bad_request("invalid emoji"))?;
    let q = format!(
        "SELECT {} FROM users u JOIN (SELECT user_id, min(created_at) AS t FROM reactions
           WHERE message_id = $1 AND emoji_key = $2 GROUP BY user_id) r ON r.user_id = u.id
         ORDER BY r.t LIMIT 100",
        db::user_cols("u", "u_")
    );
    let rows = sqlx::query(&q)
        .bind(m.0)
        .bind(key_of(&emoji))
        .fetch_all(&state.db)
        .await?;
    Ok(axum::Json(
        rows.iter()
            .map(|r| db::user_from_row(r, "u_"))
            .collect::<sqlx::Result<Vec<_>>>()?,
    ))
}

async fn remove_emoji(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m, raw)): Path<(ChannelId, MessageId, String)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if access.guild_id.is_none() {
        return Err(ApiError::forbidden(
            "you can only remove your own reactions here",
        ));
    }
    access.require(Permissions::MANAGE_MESSAGES)?;
    message_meta(&state, auth.user_id, c, m).await?;
    let e = stored_emoji(&state, m, &raw).await?;
    let removed: Vec<(uuid::Uuid, bool)> = sqlx::query_as(
        "DELETE FROM reactions WHERE message_id = $1 AND emoji_key = $2 RETURNING user_id, burst",
    )
    .bind(m.0)
    .bind(&e.key)
    .fetch_all(&state.db)
    .await?;
    let target = channel_target(&state, c, access.guild_id).await;
    for (u, burst) in removed {
        state
            .dispatch(
                target.clone(),
                Event::ReactionRemove {
                    channel_id: c,
                    message_id: m,
                    user_id: UserId(u),
                    emoji: e.emoji.clone(),
                    burst,
                },
            )
            .await;
    }
    Ok(no_content())
}

async fn remove_all(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if access.guild_id.is_none() {
        return Err(ApiError::forbidden(
            "you can only remove your own reactions here",
        ));
    }
    access.require(Permissions::MANAGE_MESSAGES)?;
    message_meta(&state, auth.user_id, c, m).await?;
    let n = sqlx::query("DELETE FROM reactions WHERE message_id = $1")
        .bind(m.0)
        .execute(&state.db)
        .await?
        .rows_affected();
    if n > 0 {
        let target = channel_target(&state, c, access.guild_id).await;
        state
            .dispatch(
                target,
                Event::ReactionRemoveAll {
                    channel_id: c,
                    message_id: m,
                },
            )
            .await;
    }
    Ok(no_content())
}
