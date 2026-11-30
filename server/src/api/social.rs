//! Relationships (friends / requests / blocks), DMs and group DMs, bookmarks,
//! the mentions inbox and per-target notification settings.

use super::{Json, Path, Query, no_content};
use crate::api::members::opt_body;
use crate::api::messages::load_messages_by_ids;
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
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
use std::collections::HashMap;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::ME_RELATIONSHIPS, get(list_relationships))
        .route(r::ME_FRIEND_REQUESTS, post(friend_request))
        .route(
            r::ME_RELATIONSHIP,
            put(set_relationship).delete(remove_relationship),
        )
        .route(r::ME_CHANNELS, get(list_dms).post(create_dm))
        .route(r::ME_BOOKMARKS, get(list_bookmarks))
        .route(r::ME_BOOKMARK, put(put_bookmark).delete(delete_bookmark))
        .route(r::ME_MENTIONS, get(mentions))
        .route(r::ME_NOTIFICATIONS, put(set_notifications))
}

const BOOKMARK_NOTE_MAX: usize = 500;
const MENTIONS_MAX: u32 = 50;

// ─── relationships ────────────────────────────────────────────────────────

async fn list_relationships(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<Vec<Relationship>>> {
    Ok(axum::Json(
        crate::api::users::load_relationships(&state.db, auth.user_id).await?,
    ))
}

async fn set_rel<'e, E: sqlx::Executor<'e, Database = sqlx::Postgres>>(
    db: E,
    user: UserId,
    other: UserId,
    kind: RelationshipKind,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO relationships (user_id, other_id, kind) VALUES ($1,$2,$3)
         ON CONFLICT (user_id, other_id) DO UPDATE SET kind = $3, since = now()",
    )
    .bind(user.0)
    .bind(other.0)
    .bind(db::enum_str(&kind))
    .execute(db)
    .await?;
    Ok(())
}

async fn del_rel<'e, E: sqlx::Executor<'e, Database = sqlx::Postgres>>(
    db: E,
    user: UserId,
    other: UserId,
) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("DELETE FROM relationships WHERE user_id = $1 AND other_id = $2")
            .bind(user.0)
            .bind(other.0)
            .execute(db)
            .await?
            .rows_affected()
            == 1,
    )
}

/// Send RELATIONSHIP_ADD to `owner` describing their row towards `other`.
async fn emit_rel(state: &AppState, owner: UserId, other: UserId) {
    let rel = crate::api::users::load_relationships(&state.db, owner)
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.user.id == other);
    if let Some(rel) = rel {
        state
            .dispatch(Target::User(owner), Event::RelationshipAdd(rel))
            .await;
    }
}

async fn emit_removed(state: &AppState, owner: UserId, other: UserId) {
    state
        .dispatch(
            Target::User(owner),
            Event::RelationshipRemove { user_id: other },
        )
        .await;
}

async fn load_target(state: &AppState, me: UserId, other: UserId) -> ApiResult<User> {
    if other == me {
        return Err(ApiError::bad_request("that's you"));
    }
    db::load_user(&state.db, other)
        .await?
        .ok_or_else(|| ApiError::not_found("user"))
}

/// Send (or accept) a friend request from `me` to `other`.
async fn request_friend(state: &AppState, me: UserId, other: UserId) -> ApiResult<()> {
    let target = load_target(state, me, other).await?;
    if target.is_bot() {
        return Err(ApiError::bad_request("bots can't be added as friends"));
    }
    let mine = db::relationship_kind(&state.db, me, other).await?;
    let theirs = db::relationship_kind(&state.db, other, me).await?;
    if theirs == Some(RelationshipKind::Blocked) {
        // Don't reveal the block.
        return Ok(());
    }
    match mine {
        Some(RelationshipKind::Blocked) => Err(ApiError::forbidden("unblock this user first")),
        Some(RelationshipKind::Friend) | Some(RelationshipKind::OutgoingRequest) => Ok(()),
        Some(RelationshipKind::IncomingRequest) => {
            let mut tx = state.db.begin().await?;
            set_rel(&mut *tx, me, other, RelationshipKind::Friend).await?;
            set_rel(&mut *tx, other, me, RelationshipKind::Friend).await?;
            tx.commit().await?;
            emit_rel(state, me, other).await;
            emit_rel(state, other, me).await;
            Ok(())
        }
        None => {
            let mut tx = state.db.begin().await?;
            set_rel(&mut *tx, me, other, RelationshipKind::OutgoingRequest).await?;
            set_rel(&mut *tx, other, me, RelationshipKind::IncomingRequest).await?;
            tx.commit().await?;
            emit_rel(state, me, other).await;
            emit_rel(state, other, me).await;
            Ok(())
        }
    }
}

async fn friend_request(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<FriendRequest>,
) -> ApiResult<StatusCode> {
    auth.require_human()?;
    state
        .ratelimit
        .enforce(&format!("friend:{}", auth.user_id), quotas::FRIEND_REQUEST)?;
    let other: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM users WHERE lower(username) = lower($1)")
            .bind(req.username.trim())
            .fetch_optional(&state.db)
            .await?;
    let other = other.ok_or_else(|| ApiError::not_found("user"))?;
    request_friend(&state, auth.user_id, UserId(other)).await?;
    Ok(no_content())
}

async fn set_relationship(
    State(state): State<AppState>,
    auth: Auth,
    Path(other): Path<UserId>,
    Json(req): Json<SetRelationshipRequest>,
) -> ApiResult<StatusCode> {
    auth.require_human()?;
    let me = auth.user_id;
    match req.kind {
        RelationshipKind::Friend => {
            state
                .ratelimit
                .enforce(&format!("friend:{me}"), quotas::FRIEND_REQUEST)?;
            request_friend(&state, me, other).await?;
        }
        RelationshipKind::Blocked => {
            load_target(&state, me, other).await?;
            state
                .ratelimit
                .enforce(&format!("block:{me}"), quotas::GENERAL_WRITE)?;
            let theirs = db::relationship_kind(&state.db, other, me).await?;
            let mut tx = state.db.begin().await?;
            set_rel(&mut *tx, me, other, RelationshipKind::Blocked).await?;
            let removed_theirs = match theirs {
                Some(RelationshipKind::Blocked) | None => false,
                Some(_) => del_rel(&mut *tx, other, me).await?,
            };
            tx.commit().await?;
            emit_rel(&state, me, other).await;
            if removed_theirs {
                emit_removed(&state, other, me).await;
            }
        }
        _ => {
            return Err(ApiError::field("kind", "must be `friend` or `blocked`"));
        }
    }
    Ok(no_content())
}

async fn remove_relationship(
    State(state): State<AppState>,
    auth: Auth,
    Path(other): Path<UserId>,
) -> ApiResult<StatusCode> {
    let me = auth.user_id;
    let Some(mine) = db::relationship_kind(&state.db, me, other).await? else {
        return Ok(no_content());
    };
    let theirs = db::relationship_kind(&state.db, other, me).await?;
    let paired = match mine {
        RelationshipKind::Friend => Some(RelationshipKind::Friend),
        RelationshipKind::OutgoingRequest => Some(RelationshipKind::IncomingRequest),
        RelationshipKind::IncomingRequest => Some(RelationshipKind::OutgoingRequest),
        RelationshipKind::Blocked => None,
    };
    let mut tx = state.db.begin().await?;
    del_rel(&mut *tx, me, other).await?;
    let removed_theirs =
        paired.is_some() && theirs == paired && del_rel(&mut *tx, other, me).await?;
    tx.commit().await?;
    emit_removed(&state, me, other).await;
    if removed_theirs {
        emit_removed(&state, other, me).await;
    }
    Ok(no_content())
}

// ─── DMs ──────────────────────────────────────────────────────────────────

/// May `me` start a 1:1 DM with `other`? Not blocked either way, and friends
/// or sharing a guild.
async fn check_can_dm(state: &AppState, me: UserId, other: UserId) -> ApiResult<()> {
    if db::load_user(&state.db, other).await?.is_none() {
        return Err(ApiError::not_found("user"));
    }
    if db::blocked_either(&state.db, me, other).await? {
        return Err(ApiError::forbidden("you can't message this user"));
    }
    let friends =
        db::relationship_kind(&state.db, me, other).await? == Some(RelationshipKind::Friend);
    if !friends && !db::share_guild(&state.db, me, other).await? {
        return Err(ApiError::forbidden(
            "you can only message friends or people you share a server with",
        ));
    }
    Ok(())
}

/// May `me` add `other` to a group DM? Same rules as a DM.
pub(crate) async fn check_can_group(state: &AppState, me: UserId, other: UserId) -> ApiResult<()> {
    if other == me {
        return Err(ApiError::bad_request("that's you"));
    }
    check_can_dm(state, me, other).await
}

async fn list_dms(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<Vec<Channel>>> {
    Ok(axum::Json(
        db::load_private_channels(&state.db, auth.user_id).await?,
    ))
}

async fn create_dm(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateDmRequest>,
) -> ApiResult<axum::Json<Channel>> {
    let me = auth.user_id;
    state
        .ratelimit
        .enforce(&format!("dm-create:{me}"), quotas::GENERAL_WRITE)?;
    let mut recipients: Vec<UserId> = req
        .recipients
        .iter()
        .copied()
        .filter(|u| *u != me)
        .collect();
    recipients.sort();
    recipients.dedup();
    let mut v = Validator::new();
    if recipients.is_empty() {
        v.fail("recipients", "at least one other user is required");
    }
    if recipients.len() + 1 > limits::MAX_GROUP_DM_MEMBERS {
        v.fail("recipients", "group DMs are limited to 25 members");
    }
    if let Some(n) = &req.name {
        if recipients.len() == 1 {
            v.fail("name", "1:1 DMs have no name");
        }
        v.check(
            "name",
            validate::display_text(n, 1, limits::CHANNEL_NAME_MAX),
        );
    }
    v.finish()?;

    if recipients.len() == 1 {
        let other = recipients[0];
        let existing: Option<(uuid::Uuid, bool)> = sqlx::query_as(
            "SELECT c.id, a.closed FROM channels c
             JOIN channel_recipients a ON a.channel_id = c.id AND a.user_id = $1
             JOIN channel_recipients b ON b.channel_id = c.id AND b.user_id = $2
             WHERE c.kind = 'dm' LIMIT 1",
        )
        .bind(me.0)
        .bind(other.0)
        .fetch_optional(&state.db)
        .await?;
        if let Some((id, closed)) = existing {
            let id = ChannelId(id);
            if closed {
                sqlx::query(
                    "UPDATE channel_recipients SET closed = FALSE WHERE channel_id = $1 AND user_id = $2",
                )
                .bind(id.0)
                .bind(me.0)
                .execute(&state.db)
                .await?;
            }
            let ch = db::require_channel_row(&state.db, id).await?;
            if closed {
                state
                    .dispatch(Target::User(me), Event::ChannelCreate(ch.clone()))
                    .await;
            }
            return Ok(axum::Json(ch));
        }
        check_can_dm(&state, me, other).await?;
    } else {
        for u in &recipients {
            check_can_group(&state, me, *u).await?;
        }
    }

    let id = ChannelId::new();
    let group = recipients.len() > 1;
    let mut tx = state.db.begin().await?;
    sqlx::query("INSERT INTO channels (id, kind, name, owner_id, e2ee) VALUES ($1,$2,$3,$4,$5)")
        .bind(id.0)
        .bind(if group { "group_dm" } else { "dm" })
        .bind(req.name.as_deref().map(str::trim).unwrap_or(""))
        .bind(group.then_some(me.0))
        .bind(req.e2ee)
        .execute(&mut *tx)
        .await?;
    let mut all = recipients.clone();
    all.push(me);
    sqlx::query(
        "INSERT INTO channel_recipients (channel_id, user_id) SELECT $1, unnest($2::uuid[])",
    )
    .bind(id.0)
    .bind(all.iter().map(|u| u.0).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let ch = db::require_channel_row(&state.db, id).await?;
    state
        .dispatch(Target::Users(all), Event::ChannelCreate(ch.clone()))
        .await;
    Ok(axum::Json(ch))
}

// ─── bookmarks ────────────────────────────────────────────────────────────

/// Can `user` read message history in `channel`? (Cached per call.)
async fn can_read(
    state: &AppState,
    cache: &mut HashMap<ChannelId, bool>,
    user: UserId,
    channel: ChannelId,
) -> bool {
    if let Some(v) = cache.get(&channel) {
        return *v;
    }
    let ok = state
        .perms
        .channel(user, channel)
        .await
        .is_ok_and(|a| a.has(Permissions::READ_MESSAGE_HISTORY));
    cache.insert(channel, ok);
    ok
}

async fn list_bookmarks(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<Vec<Bookmark>>> {
    let rows: Vec<(uuid::Uuid, uuid::Uuid, Option<String>, Timestamp)> = sqlx::query_as(
        "SELECT b.message_id, m.channel_id, b.note, b.saved_at FROM bookmarks b
         JOIN messages m ON m.id = b.message_id
         WHERE b.user_id = $1 AND NOT m.deleted ORDER BY b.saved_at DESC LIMIT 500",
    )
    .bind(auth.user_id.0)
    .fetch_all(&state.db)
    .await?;
    let mut cache = HashMap::new();
    let mut visible = vec![];
    for (m, c, note, saved_at) in rows {
        if can_read(&state, &mut cache, auth.user_id, ChannelId(c)).await {
            visible.push((MessageId(m), note, saved_at));
        }
    }
    let ids: Vec<MessageId> = visible.iter().map(|v| v.0).collect();
    let mut msgs: HashMap<MessageId, Message> = load_messages_by_ids(&state, auth.user_id, &ids)
        .await?
        .into_iter()
        .map(|m| (m.id, m))
        .collect();
    Ok(axum::Json(
        visible
            .into_iter()
            .filter_map(|(id, note, saved_at)| {
                msgs.remove(&id).map(|message| Bookmark {
                    message,
                    saved_at,
                    note,
                })
            })
            .collect(),
    ))
}

async fn put_bookmark(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    #[derive(Default, Deserialize)]
    struct Body {
        #[serde(default)]
        note: Option<String>,
    }
    let req: Body = opt_body(&body)?;
    let access = state.perms.channel(auth.user_id, c).await?;
    access.require(Permissions::READ_MESSAGE_HISTORY)?;
    crate::api::messages::message_meta(&state, auth.user_id, c, m).await?;
    let note = crate::util::non_empty(req.note);
    if let Some(n) = &note {
        Validator::new()
            .check("note", validate::content_text(n, BOOKMARK_NOTE_MAX))
            .finish()?;
    }
    sqlx::query(
        "INSERT INTO bookmarks (user_id, message_id, note) VALUES ($1,$2,$3)
         ON CONFLICT (user_id, message_id) DO UPDATE SET note = $3",
    )
    .bind(auth.user_id.0)
    .bind(m.0)
    .bind(note)
    .execute(&state.db)
    .await?;
    Ok(no_content())
}

async fn delete_bookmark(
    State(state): State<AppState>,
    auth: Auth,
    Path((_c, m)): Path<(ChannelId, MessageId)>,
) -> ApiResult<StatusCode> {
    sqlx::query("DELETE FROM bookmarks WHERE user_id = $1 AND message_id = $2")
        .bind(auth.user_id.0)
        .bind(m.0)
        .execute(&state.db)
        .await?;
    Ok(no_content())
}

// ─── mentions inbox ───────────────────────────────────────────────────────

#[derive(Deserialize)]
struct MentionsQuery {
    #[serde(default)]
    before: Option<MessageId>,
    #[serde(default)]
    limit: Option<u32>,
}

async fn mentions(
    State(state): State<AppState>,
    auth: Auth,
    Query(q): Query<MentionsQuery>,
) -> ApiResult<axum::Json<Vec<Message>>> {
    let me = auth.user_id;
    let limit = q.limit.unwrap_or(25).clamp(1, MENTIONS_MAX) as usize;
    let mut before = q.before.map(|b| b.0).unwrap_or(uuid::Uuid::max());
    let mut cache = HashMap::new();
    let mut ids: Vec<MessageId> = vec![];
    // Over-fetch and filter by visibility; a few rounds at most.
    for _ in 0..5 {
        let batch: Vec<(uuid::Uuid, uuid::Uuid)> = sqlx::query_as(
            "SELECT m.id, m.channel_id FROM messages m
             WHERE NOT m.deleted AND m.author_id <> $1 AND m.ephemeral_user_id IS NULL AND m.id < $2
               AND ($1 = ANY(m.mentions)
                    OR (m.mention_everyone AND EXISTS(SELECT 1 FROM members x WHERE x.guild_id = m.guild_id AND x.user_id = $1))
                    OR m.mention_roles && COALESCE((SELECT array_agg(role_id) FROM member_roles mr
                                                     WHERE mr.guild_id = m.guild_id AND mr.user_id = $1), '{}'))
             ORDER BY m.id DESC LIMIT $3",
        )
        .bind(me.0)
        .bind(before)
        .bind((limit * 2) as i64)
        .fetch_all(&state.db)
        .await?;
        let exhausted = batch.len() < limit * 2;
        for (m, c) in &batch {
            before = *m;
            if ids.len() < limit && can_read(&state, &mut cache, me, ChannelId(*c)).await {
                ids.push(MessageId(*m));
            }
        }
        if ids.len() >= limit || exhausted {
            break;
        }
    }
    Ok(axum::Json(load_messages_by_ids(&state, me, &ids).await?))
}

// ─── notification settings ────────────────────────────────────────────────

async fn set_notifications(
    State(state): State<AppState>,
    auth: Auth,
    Path(target): Path<uuid::Uuid>,
    Json(req): Json<SetNotificationSettings>,
) -> ApiResult<StatusCode> {
    let me = auth.user_id;
    let is_guild = state.perms.member(GuildId(target), me).await?.is_some();
    if !is_guild {
        state
            .perms
            .channel(me, ChannelId(target))
            .await
            .map_err(|_| ApiError::not_found("guild or channel"))?;
    }
    sqlx::query(
        "INSERT INTO notification_settings (user_id, target_id, settings) VALUES ($1,$2,$3)
         ON CONFLICT (user_id, target_id) DO UPDATE SET settings = $3",
    )
    .bind(me.0)
    .bind(target)
    .bind(serde_json::to_value(&req.settings).unwrap_or_default())
    .execute(&state.db)
    .await?;
    Ok(no_content())
}
