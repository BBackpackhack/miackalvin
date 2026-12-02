//! Poll voting, early expiry and the background finaliser.

use super::{Path, no_content};
use crate::api::messages::{
    NewMessage, channel_target, insert_message, load_message, message_meta, poll_from_json,
};
use crate::auth::Auth;
use crate::error::{ApiError, ApiResult};
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{post, put};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use std::time::Duration;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::POLL_VOTE, put(vote).delete(unvote))
        .route(r::POLL_EXPIRE, post(expire))
}

/// Background worker hook (called once at startup): finalise expired polls.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tick.tick().await;
            if let Err(e) = finalize_expired(&state).await {
                tracing::warn!(?e, "poll finaliser failed");
            }
        }
    });
}

/// Finalise every poll whose deadline has passed. Returns how many were ended.
pub async fn finalize_expired(state: &AppState) -> ApiResult<usize> {
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM messages
         WHERE poll IS NOT NULL AND NOT deleted AND COALESCE((poll->>'finalized')::boolean, FALSE) = FALSE
           AND (poll->>'expires_at')::timestamptz <= now()
         ORDER BY id LIMIT 500",
    )
    .fetch_all(&state.db)
    .await?;
    let mut n = 0;
    for id in ids {
        if finalize(state, MessageId(id), false).await? {
            n += 1;
        }
    }
    Ok(n)
}

/// End a poll: mark it finalised (atomically, so it only happens once),
/// broadcast MESSAGE_UPDATE and post a POLL_RESULT reply. `early` also moves
/// the deadline to now.
pub async fn finalize(state: &AppState, message: MessageId, early: bool) -> ApiResult<bool> {
    let now = serde_json::to_value(crate::util::now()).unwrap_or_default();
    let row: Option<(uuid::Uuid, Option<uuid::Uuid>, uuid::Uuid)> = sqlx::query_as(
        "UPDATE messages SET poll = jsonb_set(poll, '{finalized}', 'true'::jsonb)
             || CASE WHEN $2 THEN jsonb_build_object('expires_at', $3::jsonb) ELSE '{}'::jsonb END
         WHERE id = $1 AND poll IS NOT NULL AND NOT deleted
           AND COALESCE((poll->>'finalized')::boolean, FALSE) = FALSE
         RETURNING channel_id, guild_id, author_id",
    )
    .bind(message.0)
    .bind(early)
    .bind(now)
    .fetch_optional(&state.db)
    .await?;
    let Some((channel, guild, author)) = row else {
        return Ok(false);
    };
    let (channel, guild, author) = (ChannelId(channel), guild.map(GuildId), UserId(author));
    let msg = load_message(state, author, channel, message).await?;
    let target = channel_target(state, channel, guild).await;
    state
        .dispatch(target, Event::MessageUpdate(Box::new(msg.clone())))
        .await;
    if let Some(p) = &msg.poll {
        let winner = p
            .answers
            .iter()
            .filter(|a| a.votes > 0)
            .max_by_key(|a| a.votes);
        let description = match winner {
            Some(w) => format!(
                "**{}** won with {} vote{}",
                w.text,
                w.votes,
                if w.votes == 1 { "" } else { "s" }
            ),
            None => "No votes".to_string(),
        };
        let embed = Embed {
            kind: EmbedKind::Rich,
            title: Some(p.question.clone()),
            description: Some(description),
            fields: p
                .answers
                .iter()
                .map(|a| EmbedField {
                    name: a.text.clone(),
                    value: format!("{} vote{}", a.votes, if a.votes == 1 { "" } else { "s" }),
                    inline: true,
                })
                .collect(),
            footer: Some(format!("{} total", p.total_votes)),
            ..Default::default()
        };
        insert_message(
            state,
            NewMessage {
                channel_id: channel,
                guild_id: guild,
                author_id: author,
                kind: MessageKind::PollResult,
                reply_to: Some(message),
                embeds: vec![embed],
                flags: MessageFlags::SILENT,
                ..Default::default()
            },
        )
        .await?;
    }
    Ok(true)
}

/// Load the poll of a live message in `channel`, or `not_found`.
async fn load_poll(state: &AppState, channel: ChannelId, m: MessageId) -> ApiResult<Poll> {
    let v: Option<Option<serde_json::Value>> = sqlx::query_scalar(
        "SELECT poll FROM messages WHERE id = $1 AND channel_id = $2 AND NOT deleted",
    )
    .bind(m.0)
    .bind(channel.0)
    .fetch_optional(&state.db)
    .await?;
    v.flatten()
        .as_ref()
        .and_then(poll_from_json)
        .ok_or_else(|| ApiError::not_found("poll"))
}

fn ensure_open(p: &Poll) -> ApiResult<()> {
    if p.finalized || p.expires_at.is_some_and(|e| e <= crate::util::now()) {
        Err(ApiError::bad_request("this poll has ended"))
    } else {
        Ok(())
    }
}

async fn vote(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m, answer)): Path<(ChannelId, MessageId, u8)>,
) -> ApiResult<StatusCode> {
    let user = auth.user_id;
    let access = state.perms.channel(user, c).await?;
    access.require(Permissions::READ_MESSAGE_HISTORY)?;
    message_meta(&state, user, c, m).await?;
    let poll = load_poll(&state, c, m).await?;
    ensure_open(&poll)?;
    if !poll.answers.iter().any(|a| a.id == answer) {
        return Err(ApiError::not_found("answer"));
    }
    state
        .ratelimit
        .enforce(&format!("vote:{user}"), quotas::REACTION)?;
    let mut tx = state.db.begin().await?;
    let replaced: Vec<i16> = if poll.allow_multiselect {
        vec![]
    } else {
        // Serialise this voter's votes on this poll so concurrent single-select
        // votes can't interleave their delete/insert and leave two answers.
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended($1::text || ':' || $2::text, 0))",
        )
        .bind(m.0)
        .bind(user.0)
        .execute(&mut *tx)
        .await?;
        sqlx::query_scalar(
            "DELETE FROM poll_votes WHERE message_id = $1 AND user_id = $2 AND answer_id <> $3 RETURNING answer_id",
        )
        .bind(m.0)
        .bind(user.0)
        .bind(answer as i16)
        .fetch_all(&mut *tx)
        .await?
    };
    let added = sqlx::query(
        "INSERT INTO poll_votes (message_id, user_id, answer_id) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
    )
    .bind(m.0)
    .bind(user.0)
    .bind(answer as i16)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    tx.commit().await?;
    let target = channel_target(&state, c, access.guild_id).await;
    for old in replaced {
        state
            .dispatch(
                target.clone(),
                Event::PollVote {
                    channel_id: c,
                    message_id: m,
                    user_id: user,
                    answer_id: old as u8,
                    added: false,
                },
            )
            .await;
    }
    if added {
        state
            .dispatch(
                target,
                Event::PollVote {
                    channel_id: c,
                    message_id: m,
                    user_id: user,
                    answer_id: answer,
                    added: true,
                },
            )
            .await;
    }
    Ok(no_content())
}

async fn unvote(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m, answer)): Path<(ChannelId, MessageId, u8)>,
) -> ApiResult<StatusCode> {
    let user = auth.user_id;
    let access = state.perms.channel(user, c).await?;
    message_meta(&state, user, c, m).await?;
    let poll = load_poll(&state, c, m).await?;
    ensure_open(&poll)?;
    let n = sqlx::query(
        "DELETE FROM poll_votes WHERE message_id = $1 AND user_id = $2 AND answer_id = $3",
    )
    .bind(m.0)
    .bind(user.0)
    .bind(answer as i16)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n == 1 {
        let target = channel_target(&state, c, access.guild_id).await;
        state
            .dispatch(
                target,
                Event::PollVote {
                    channel_id: c,
                    message_id: m,
                    user_id: user,
                    answer_id: answer,
                    added: false,
                },
            )
            .await;
    }
    Ok(no_content())
}

async fn expire(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
) -> ApiResult<axum::Json<Message>> {
    let access = state.perms.channel(auth.user_id, c).await?;
    let meta = message_meta(&state, auth.user_id, c, m).await?;
    if !meta.authored_by(auth.user_id) {
        if access.guild_id.is_none() {
            return Err(ApiError::forbidden("only the author can end this poll"));
        }
        access.require(Permissions::MANAGE_MESSAGES)?;
    }
    load_poll(&state, c, m).await?;
    finalize(&state, m, true).await?;
    Ok(axum::Json(load_message(&state, auth.user_id, c, m).await?))
}
