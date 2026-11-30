//! Threads: from a message, standalone (public/private) and forum posts;
//! joining/leaving; audience resolution for (private) thread events.

use super::{Json, Path, Query, no_content};
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::perms::{ChannelAccess, PermService};
use crate::ratelimit::quotas;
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
use serde::Deserialize;
use std::collections::HashSet;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::MESSAGE_THREADS, post(thread_from_message))
        .route(r::CHANNEL_THREADS, get(list_threads).post(create_thread))
        .route(r::THREAD_MEMBER_ME, put(join_thread).delete(leave_thread))
}

pub(crate) const MAX_APPLIED_TAGS: usize = 5;

/// Validate forum tags applied to a post.
pub(crate) fn validate_applied_tags(
    available: &[ForumTag],
    applied: &[ForumTagId],
    manage_threads: bool,
) -> Result<Vec<ForumTagId>, &'static str> {
    let mut out: Vec<ForumTagId> = vec![];
    for t in applied {
        if out.contains(t) {
            continue;
        }
        let Some(tag) = available.iter().find(|a| a.id == *t) else {
            return Err("unknown tag");
        };
        if tag.moderated && !manage_threads {
            return Err("this tag can only be applied by moderators");
        }
        out.push(*t);
    }
    if out.len() > MAX_APPLIED_TAGS {
        return Err("at most 5 tags");
    }
    Ok(out)
}

/// Users who may see a private thread: its members and owner, plus online
/// members with MANAGE_THREADS — all filtered to those who can view the parent.
pub async fn private_thread_audience(
    state: &AppState,
    guild: GuildId,
    thread: ChannelId,
) -> Vec<UserId> {
    let Ok(snap) = state.perms.snapshot(guild).await else {
        return vec![];
    };
    let Some(info) = snap.channels.get(&thread) else {
        return vec![];
    };
    let members: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT user_id FROM thread_members WHERE channel_id = $1")
            .bind(thread.0)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    let joined: HashSet<UserId> = members.into_iter().map(UserId).collect();
    let mut candidates: HashSet<UserId> = joined.clone();
    candidates.extend(info.owner_id);
    candidates.extend(state.registry.online_in_guild(guild));
    let mut out = vec![];
    for u in candidates {
        let Ok(Some(m)) = state.perms.member(guild, u).await else {
            continue;
        };
        let p = PermService::compute(&snap, &m, u, thread).unwrap_or_default();
        if !p.contains(Permissions::VIEW_CHANNEL) {
            continue;
        }
        if joined.contains(&u)
            || info.owner_id == Some(u)
            || p.contains(Permissions::MANAGE_THREADS)
        {
            out.push(u);
        }
    }
    out
}

/// Audience for THREAD_* events: viewers of the parent for public threads, the
/// private audience for private ones.
pub async fn thread_target(state: &AppState, guild: GuildId, thread: &Channel) -> Target {
    match thread.kind {
        ChannelKind::PrivateThread => {
            Target::Users(private_thread_audience(state, guild, thread.id).await)
        }
        _ => Target::GuildChannel {
            guild,
            channel: thread.parent_id.unwrap_or(thread.id),
            perm: Permissions::VIEW_CHANNEL,
        },
    }
}

/// Add users mentioned in a private thread (who can see its parent) as members,
/// so they can see it. Called by the message pipeline before persisting.
pub async fn add_mentioned_members(
    state: &AppState,
    access: &ChannelAccess,
    mentioned: &[UserId],
) -> ApiResult<()> {
    let (Some(guild), Some(parent)) = (access.guild_id, access.parent_id) else {
        return Ok(());
    };
    let mut added = vec![];
    for &u in mentioned.iter().take(limits::MAX_MENTIONS_PER_MESSAGE) {
        if state.perms.channel(u, parent).await.is_err() {
            continue;
        }
        let n = sqlx::query(
            "INSERT INTO thread_members (channel_id, user_id) VALUES ($1,$2) ON CONFLICT DO NOTHING",
        )
        .bind(access.channel_id.0)
        .bind(u.0)
        .execute(&state.db)
        .await?
        .rows_affected();
        if n == 1 {
            added.push(u);
        }
    }
    if !added.is_empty()
        && let Some(ch) = db::load_channel(&state.db, access.channel_id).await?
    {
        state
            .dispatch(Target::Users(added), Event::ThreadCreate(ch.clone()))
            .await;
        let target = thread_target(state, guild, &ch).await;
        state.dispatch(target, Event::ThreadUpdate(ch)).await;
    }
    Ok(())
}

struct NewThread<'a> {
    guild: GuildId,
    parent: ChannelId,
    kind: ChannelKind,
    name: &'a str,
    owner: UserId,
    starter: Option<MessageId>,
    applied_tags: Vec<ForumTagId>,
}

async fn insert_thread(state: &AppState, t: NewThread<'_>) -> ApiResult<ChannelId> {
    let id = ChannelId::new();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO channels (id, guild_id, kind, name, parent_id, owner_id, starter_message_id, applied_tags)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(id.0)
    .bind(t.guild.0)
    .bind(db::enum_str(&t.kind))
    .bind(t.name.trim())
    .bind(t.parent.0)
    .bind(t.owner.0)
    .bind(t.starter.map(|s| s.0))
    .bind(t.applied_tags.iter().map(|t| t.0).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO thread_members (channel_id, user_id) VALUES ($1,$2)")
        .bind(id.0)
        .bind(t.owner.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        t.guild,
        Some(t.owner),
        AuditAction::ThreadCreate,
        Some(id.to_string()),
        serde_json::json!({ "name": { "old": null, "new": t.name.trim() }, "kind": { "old": null, "new": t.kind } }),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(t.guild);
    Ok(id)
}

fn validate_thread_name(name: &str) -> ApiResult<()> {
    Validator::new()
        .check(
            "name",
            validate::display_text(name, 1, limits::CHANNEL_NAME_MAX),
        )
        .finish()
}

async fn thread_from_message(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
    Json(req): Json<CreateThreadRequest>,
) -> ApiResult<axum::Json<Channel>> {
    let access = state.perms.channel(auth.user_id, c).await?;
    let guild = access
        .guild_id
        .ok_or_else(|| ApiError::bad_request("threads are not available in direct messages"))?;
    if !matches!(access.kind, ChannelKind::Text | ChannelKind::Announcement) || access.e2ee {
        return Err(ApiError::bad_request(
            "threads cannot be created in this channel",
        ));
    }
    access.require(Permissions::CREATE_PUBLIC_THREADS | Permissions::READ_MESSAGE_HISTORY)?;
    validate_thread_name(&req.name)?;
    if !req.applied_tags.is_empty() {
        return Err(ApiError::field(
            "applied_tags",
            "only forum posts have tags",
        ));
    }
    let meta = crate::api::messages::message_meta(&state, auth.user_id, c, m).await?;
    if meta.thread_id.is_some() {
        return Err(ApiError::conflict("this message already has a thread"));
    }
    state
        .ratelimit
        .enforce(&format!("thread:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let tid = insert_thread(
        &state,
        NewThread {
            guild,
            parent: c,
            kind: ChannelKind::PublicThread,
            name: &req.name,
            owner: auth.user_id,
            starter: Some(m),
            applied_tags: vec![],
        },
    )
    .await?;
    let n = sqlx::query(
        "UPDATE messages SET thread_id = $2, flags = flags | $3 WHERE id = $1 AND thread_id IS NULL",
    )
    .bind(m.0)
    .bind(tid.0)
    .bind(MessageFlags::HAS_THREAD.bits() as i32)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n == 0 {
        sqlx::query("DELETE FROM channels WHERE id = $1")
            .bind(tid.0)
            .execute(&state.db)
            .await?;
        state.perms.invalidate_guild(guild);
        return Err(ApiError::conflict("this message already has a thread"));
    }
    let thread = db::require_channel_row(&state.db, tid).await?;
    let target = thread_target(&state, guild, &thread).await;
    state
        .dispatch(target, Event::ThreadCreate(thread.clone()))
        .await;
    if let Ok(msg) = crate::api::messages::load_message(&state, auth.user_id, c, m).await {
        let target = crate::api::messages::channel_target(&state, c, Some(guild)).await;
        state
            .dispatch(target, Event::MessageUpdate(Box::new(msg)))
            .await;
    }
    Ok(axum::Json(thread))
}

#[derive(Deserialize)]
struct ThreadsQuery {
    #[serde(default)]
    archived: bool,
}

async fn list_threads(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
    Query(q): Query<ThreadsQuery>,
) -> ApiResult<axum::Json<Vec<Channel>>> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if access.kind.is_thread() || access.guild_id.is_none() {
        return Ok(axum::Json(vec![]));
    }
    access.require(Permissions::READ_MESSAGE_HISTORY)?;
    let mut threads = db::load_threads(&state.db, c, q.archived).await?;
    if !access.has(Permissions::MANAGE_THREADS) {
        let private: Vec<uuid::Uuid> = threads
            .iter()
            .filter(|t| t.kind == ChannelKind::PrivateThread)
            .map(|t| t.id.0)
            .collect();
        let joined: Vec<uuid::Uuid> = if private.is_empty() {
            vec![]
        } else {
            sqlx::query_scalar(
                "SELECT channel_id FROM thread_members WHERE user_id = $1 AND channel_id = ANY($2)",
            )
            .bind(auth.user_id.0)
            .bind(&private)
            .fetch_all(&state.db)
            .await?
        };
        threads.retain(|t| {
            t.kind != ChannelKind::PrivateThread
                || joined.contains(&t.id.0)
                || t.thread
                    .as_ref()
                    .is_some_and(|m| m.owner_id == auth.user_id)
        });
    }
    Ok(axum::Json(threads))
}

async fn create_thread(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
    Json(req): Json<CreateThreadRequest>,
) -> ApiResult<axum::Json<Channel>> {
    let access = state.perms.channel(auth.user_id, c).await?;
    let guild = access
        .guild_id
        .ok_or_else(|| ApiError::bad_request("threads are not available in direct messages"))?;
    if access.e2ee {
        return Err(ApiError::bad_request(
            "threads are not available in encrypted channels",
        ));
    }
    validate_thread_name(&req.name)?;
    let (kind, tags) = match access.kind {
        ChannelKind::Forum => {
            access.require(Permissions::SEND_MESSAGES)?;
            if req.message.is_none() {
                return Err(ApiError::field(
                    "message",
                    "forum posts need a first message",
                ));
            }
            let parent = db::require_channel_row(&state.db, c).await?;
            let tags = validate_applied_tags(
                &parent.available_tags,
                &req.applied_tags,
                access.has(Permissions::MANAGE_THREADS),
            )
            .map_err(|e| ApiError::field("applied_tags", e))?;
            (ChannelKind::PublicThread, tags)
        }
        ChannelKind::Text | ChannelKind::Announcement => {
            let kind = req.kind.unwrap_or(ChannelKind::PublicThread);
            match kind {
                ChannelKind::PublicThread => {
                    access.require(Permissions::CREATE_PUBLIC_THREADS)?;
                }
                ChannelKind::PrivateThread if access.kind == ChannelKind::Text => {
                    access.require(Permissions::CREATE_PRIVATE_THREADS)?;
                }
                _ => {
                    return Err(ApiError::field(
                        "kind",
                        "must be public_thread or private_thread",
                    ));
                }
            }
            if !req.applied_tags.is_empty() {
                return Err(ApiError::field(
                    "applied_tags",
                    "only forum posts have tags",
                ));
            }
            (kind, vec![])
        }
        _ => {
            return Err(ApiError::bad_request(
                "threads cannot be created in this channel",
            ));
        }
    };
    state
        .ratelimit
        .enforce(&format!("thread:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let tid = insert_thread(
        &state,
        NewThread {
            guild,
            parent: c,
            kind,
            name: &req.name,
            owner: auth.user_id,
            starter: None,
            applied_tags: tags,
        },
    )
    .await?;
    let thread = db::require_channel_row(&state.db, tid).await?;
    let target = thread_target(&state, guild, &thread).await;
    state
        .dispatch(target.clone(), Event::ThreadCreate(thread.clone()))
        .await;
    if let Some(first) = req.message {
        let sent = match state.perms.channel(auth.user_id, tid).await {
            Ok(taccess) => {
                crate::api::messages::send_user_message(&state, &auth, &taccess, first).await
            }
            Err(e) => Err(e),
        };
        match sent {
            Ok(msg) => {
                if access.kind == ChannelKind::Forum {
                    sqlx::query("UPDATE channels SET starter_message_id = $2 WHERE id = $1")
                        .bind(tid.0)
                        .bind(msg.id.0)
                        .execute(&state.db)
                        .await?;
                }
            }
            Err(e) => {
                sqlx::query("DELETE FROM channels WHERE id = $1")
                    .bind(tid.0)
                    .execute(&state.db)
                    .await?;
                state.perms.invalidate_guild(guild);
                state
                    .dispatch(
                        target,
                        Event::ThreadDelete {
                            channel_id: tid,
                            parent_id: c,
                        },
                    )
                    .await;
                return Err(e);
            }
        }
        let thread = db::require_channel_row(&state.db, tid).await?;
        state
            .dispatch(target, Event::ThreadUpdate(thread.clone()))
            .await;
        return Ok(axum::Json(thread));
    }
    if kind == ChannelKind::PublicThread && access.kind == ChannelKind::Text {
        let _ = crate::api::messages::insert_message(
            &state,
            crate::api::messages::NewMessage {
                channel_id: c,
                guild_id: Some(guild),
                author_id: auth.user_id,
                kind: MessageKind::ThreadCreated,
                content: thread.name.clone(),
                flags: MessageFlags::SILENT,
                ..Default::default()
            },
        )
        .await;
    }
    Ok(axum::Json(thread))
}

/// DELETE on a thread channel (MANAGE_THREADS).
pub(crate) async fn delete_thread(
    state: &AppState,
    auth: &Auth,
    access: &ChannelAccess,
) -> ApiResult<()> {
    access.require(Permissions::MANAGE_THREADS)?;
    let guild = access.guild_id.ok_or_else(ApiError::internal)?;
    let thread = db::require_channel_row(&state.db, access.channel_id).await?;
    let parent = thread.parent_id.unwrap_or(thread.id);
    // Resolve the audience while the thread still exists.
    let audience = match thread.kind {
        ChannelKind::PrivateThread => private_thread_audience(state, guild, thread.id).await,
        _ => crate::api::channels::channel_audience(state, guild, parent).await,
    };
    let starter: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM messages WHERE thread_id = $1")
            .bind(thread.id.0)
            .fetch_optional(&state.db)
            .await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM channels WHERE id = $1")
        .bind(thread.id.0)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE messages SET thread_id = NULL, flags = flags & ~$2 WHERE thread_id = $1")
        .bind(thread.id.0)
        .bind(MessageFlags::HAS_THREAD.bits() as i32)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        guild,
        Some(auth.user_id),
        AuditAction::ThreadDelete,
        Some(thread.id.to_string()),
        serde_json::json!({ "name": { "old": thread.name, "new": null } }),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(guild);
    state
        .dispatch(
            Target::Users(audience),
            Event::ThreadDelete {
                channel_id: thread.id,
                parent_id: parent,
            },
        )
        .await;
    if let Some(s) = starter
        && let Ok(msg) =
            crate::api::messages::load_message(state, auth.user_id, parent, MessageId(s)).await
    {
        let target = crate::api::messages::channel_target(state, parent, Some(guild)).await;
        state
            .dispatch(target, Event::MessageUpdate(Box::new(msg)))
            .await;
    }
    Ok(())
}

async fn join_thread(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if !access.kind.is_thread() {
        return Err(ApiError::bad_request("not a thread"));
    }
    let guild = access.guild_id.ok_or_else(ApiError::internal)?;
    let n = sqlx::query(
        "INSERT INTO thread_members (channel_id, user_id) VALUES ($1,$2) ON CONFLICT DO NOTHING",
    )
    .bind(c.0)
    .bind(auth.user_id.0)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n == 1 {
        let thread = db::require_channel_row(&state.db, c).await?;
        let target = thread_target(&state, guild, &thread).await;
        state.dispatch(target, Event::ThreadUpdate(thread)).await;
    }
    Ok(no_content())
}

async fn leave_thread(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if !access.kind.is_thread() {
        return Err(ApiError::bad_request("not a thread"));
    }
    let guild = access.guild_id.ok_or_else(ApiError::internal)?;
    let n = sqlx::query("DELETE FROM thread_members WHERE channel_id = $1 AND user_id = $2")
        .bind(c.0)
        .bind(auth.user_id.0)
        .execute(&state.db)
        .await?
        .rows_affected();
    if n == 1 {
        let thread = db::require_channel_row(&state.db, c).await?;
        if state.perms.channel(auth.user_id, c).await.is_err() {
            state
                .dispatch(
                    Target::User(auth.user_id),
                    Event::ThreadDelete {
                        channel_id: c,
                        parent_id: thread.parent_id.unwrap_or(c),
                    },
                )
                .await;
        }
        let target = thread_target(&state, guild, &thread).await;
        state.dispatch(target, Event::ThreadUpdate(thread)).await;
    }
    Ok(no_content())
}
