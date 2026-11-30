//! Bans and the audit log.

use super::{Path, Query, no_content};
use crate::api::members::{opt_body, remove_member};
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, put};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::can_act_on;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;
use std::collections::BTreeMap;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::GUILD_BANS, get(list_bans))
        .route(r::GUILD_BAN, put(ban).delete(unban))
        .route(r::GUILD_AUDIT_LOG, get(audit_log))
}

const MAX_DELETE_MESSAGE_SECS: u32 = 7 * 86_400;

async fn list_bans(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Ban>>> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::BAN_MEMBERS)
        .await?;
    let q = format!(
        "SELECT b.reason, b.moderator_id, b.created_at, {} FROM bans b JOIN users u ON u.id = b.user_id
         WHERE b.guild_id = $1 ORDER BY b.created_at DESC LIMIT 1000",
        db::user_cols("u", "u_")
    );
    let rows = sqlx::query(&q).bind(g.0).fetch_all(&state.db).await?;
    let bans = rows
        .iter()
        .map(|r| {
            Ok(Ban {
                user: db::user_from_row(r, "u_")?,
                reason: r.try_get("reason")?,
                moderator_id: UserId(r.try_get("moderator_id")?),
                created_at: r.try_get("created_at")?,
            })
        })
        .collect::<sqlx::Result<Vec<_>>>()?;
    Ok(axum::Json(bans))
}

async fn ban(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, target)): Path<(GuildId, UserId)>,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    let req: BanRequest = opt_body(&body)?;
    let actor = state
        .perms
        .require_guild(auth.user_id, g, Permissions::BAN_MEMBERS)
        .await?;
    if target == auth.user_id {
        return Err(ApiError::bad_request("you can't ban yourself"));
    }
    if req.delete_message_secs > MAX_DELETE_MESSAGE_SECS {
        return Err(ApiError::field(
            "delete_message_secs",
            "at most 7 days (604800)",
        ));
    }
    if db::load_user(&state.db, target).await?.is_none() {
        return Err(ApiError::not_found("user"));
    }
    if target == actor.snapshot.owner_id {
        return Err(ApiError::forbidden("the owner can't be banned"));
    }
    if let Ok(tgt) = state.perms.guild(target, g).await
        && !can_act_on(&actor.ctx(), &tgt.ctx())
    {
        return Err(ApiError::forbidden(
            "you can't ban someone with an equal or higher role",
        ));
    }
    state
        .ratelimit
        .enforce(&format!("ban:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let reason =
        crate::util::non_empty(req.reason.clone()).map(|r| r.chars().take(512).collect::<String>());
    sqlx::query(
        "INSERT INTO bans (guild_id, user_id, moderator_id, reason) VALUES ($1,$2,$3,$4)
         ON CONFLICT (guild_id, user_id) DO UPDATE SET moderator_id = $3, reason = $4",
    )
    .bind(g.0)
    .bind(target.0)
    .bind(auth.user_id.0)
    .bind(&reason)
    .execute(&state.db)
    .await?;
    remove_member(&state, g, target).await?;
    state
        .dispatch(
            Target::GuildPerm {
                guild: g,
                perm: Permissions::BAN_MEMBERS,
            },
            Event::BanAdd {
                guild_id: g,
                user_id: target,
            },
        )
        .await;
    let mut deleted_count = 0usize;
    if req.delete_message_secs > 0 {
        let cutoff = miackalvin_proto::ids_time::min_id_at(
            crate::util::now() - chrono::Duration::seconds(req.delete_message_secs as i64),
        );
        let deleted: Vec<(uuid::Uuid, uuid::Uuid)> = sqlx::query_as(
            "UPDATE messages SET deleted = TRUE, pinned_at = NULL
             WHERE guild_id = $1 AND author_id = $2 AND webhook_id IS NULL AND NOT deleted AND id >= $3
             RETURNING id, channel_id",
        )
        .bind(g.0)
        .bind(target.0)
        .bind(cutoff)
        .fetch_all(&state.db)
        .await?;
        deleted_count = deleted.len();
        let mut by_channel: BTreeMap<uuid::Uuid, Vec<MessageId>> = BTreeMap::new();
        for (m, c) in deleted {
            by_channel.entry(c).or_default().push(MessageId(m));
        }
        for (c, ids) in by_channel {
            let target = crate::api::messages::channel_target(&state, ChannelId(c), Some(g)).await;
            state
                .dispatch(
                    target,
                    Event::MessageDeleteBulk {
                        channel_id: ChannelId(c),
                        message_ids: ids,
                    },
                )
                .await;
        }
    }
    db::audit(
        &state.db,
        g,
        Some(auth.user_id),
        AuditAction::MemberBan,
        Some(target.to_string()),
        serde_json::json!({ "delete_message_secs": req.delete_message_secs, "deleted_messages": deleted_count }),
        reason,
    )
    .await?;
    Ok(no_content())
}

async fn unban(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, target)): Path<(GuildId, UserId)>,
) -> ApiResult<StatusCode> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::BAN_MEMBERS)
        .await?;
    let n = sqlx::query("DELETE FROM bans WHERE guild_id = $1 AND user_id = $2")
        .bind(g.0)
        .bind(target.0)
        .execute(&state.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("ban"));
    }
    db::audit(
        &state.db,
        g,
        Some(auth.user_id),
        AuditAction::MemberUnban,
        Some(target.to_string()),
        serde_json::json!({}),
        None,
    )
    .await?;
    state
        .dispatch(
            Target::GuildPerm {
                guild: g,
                perm: Permissions::BAN_MEMBERS,
            },
            Event::BanRemove {
                guild_id: g,
                user_id: target,
            },
        )
        .await;
    Ok(no_content())
}

async fn audit_log(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Query(q): Query<AuditLogQuery>,
) -> ApiResult<axum::Json<Vec<AuditLogEntry>>> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::VIEW_AUDIT_LOG)
        .await?;
    let limit = q.limit.unwrap_or(50).clamp(1, 100) as i64;
    let before = q.before.map(|b| b.0).unwrap_or(uuid::Uuid::max());
    let rows = sqlx::query(
        "SELECT id, actor_id, action, target_id, changes, reason, created_at FROM audit_log
         WHERE guild_id = $1 AND id < $2 AND ($3::uuid IS NULL OR actor_id = $3) AND ($4::text IS NULL OR action = $4)
         ORDER BY id DESC LIMIT $5",
    )
    .bind(g.0)
    .bind(before)
    .bind(q.user_id.map(|u| u.0))
    .bind(q.action.as_ref().map(db::enum_str))
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let action: String = r.try_get("action")?;
        let Ok(action) = serde_json::from_value::<AuditAction>(serde_json::Value::String(action))
        else {
            continue;
        };
        out.push(AuditLogEntry {
            id: AuditLogId(r.try_get("id")?),
            guild_id: g,
            actor_id: r.try_get::<Option<uuid::Uuid>, _>("actor_id")?.map(UserId),
            action,
            target_id: r.try_get("target_id")?,
            changes: r.try_get("changes")?,
            reason: r.try_get("reason")?,
            created_at: r.try_get("created_at")?,
        });
    }
    Ok(axum::Json(out))
}
