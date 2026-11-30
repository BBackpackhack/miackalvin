//! Channel management: settings, permission overwrites, typing, read state,
//! announcement following / crossposting and group-DM membership.
//!
//! Also hosts the *visibility* helpers used by every permission-affecting
//! change (overwrites, roles, member roles, ownership): snapshot what online
//! members can see before the change, then [`sync_visibility`] afterwards so
//! members who lost `VIEW_CHANNEL` get `CHANNEL_DELETE` and gainers get
//! `CHANNEL_CREATE`.

use super::{Json, Path, no_content};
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
use miackalvin_proto::permissions::OverwriteTarget;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use std::collections::{HashMap, HashSet};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            r::CHANNEL,
            get(get_channel)
                .patch(update_channel)
                .delete(delete_channel),
        )
        .route(
            r::CHANNEL_OVERWRITE,
            put(put_overwrite).delete(delete_overwrite),
        )
        .route(r::CHANNEL_TYPING, post(typing))
        .route(r::CHANNEL_ACK, post(ack))
        .route(r::CHANNEL_FOLLOWERS, post(follow))
        .route(r::CROSSPOST, post(crosspost))
        .route(
            r::CHANNEL_RECIPIENT,
            put(add_recipient).delete(remove_recipient),
        )
}

// ─── shared helpers ───────────────────────────────────────────────────────

pub(crate) const MAX_FORUM_TAGS: usize = 20;
pub(crate) const FORUM_TAG_NAME_MAX: usize = 20;
const THREAD_KINDS_SQL: &str = "('public_thread','private_thread')";

/// Channels whose names are normalised (`General Chat` → `general-chat`).
pub(crate) fn is_text_named(kind: ChannelKind) -> bool {
    matches!(
        kind,
        ChannelKind::Text | ChannelKind::Announcement | ChannelKind::Forum
    )
}

/// Validate (and for text-like kinds normalise) a guild channel name.
pub(crate) fn channel_name(kind: ChannelKind, name: &str) -> Result<String, &'static str> {
    if is_text_named(kind) {
        let n = validate::normalize_channel_name(name);
        if n.is_empty() {
            Err("name must contain at least one letter or number")
        } else {
            Ok(n)
        }
    } else {
        validate::display_text(name, 1, limits::CHANNEL_NAME_MAX)?;
        Ok(name.trim().to_string())
    }
}

/// Maximum `user_limit` for a voice-capable channel kind.
pub(crate) fn max_user_limit(kind: ChannelKind) -> u32 {
    if kind == ChannelKind::Stage {
        10_000
    } else {
        99
    }
}

/// Build forum tags from a request, keeping ids of existing tags.
pub(crate) fn build_tags(
    new: &[NewForumTag],
    existing: &[ForumTag],
) -> Result<Vec<ForumTag>, &'static str> {
    if new.len() > MAX_FORUM_TAGS {
        return Err("at most 20 tags");
    }
    let mut out: Vec<ForumTag> = Vec::with_capacity(new.len());
    for t in new {
        validate::display_text(&t.name, 1, FORUM_TAG_NAME_MAX)
            .map_err(|_| "tag names must be 1-20 characters")?;
        let name = t.name.trim().to_string();
        let id = match t.id {
            Some(id) if existing.iter().any(|e| e.id == id) => id,
            _ => ForumTagId::new(),
        };
        if out
            .iter()
            .any(|o| o.id == id || o.name.to_lowercase() == name.to_lowercase())
        {
            return Err("duplicate tag");
        }
        out.push(ForumTag {
            id,
            name,
            emoji: t.emoji.clone(),
            moderated: t.moderated,
        });
    }
    Ok(out)
}

/// Per-user set of visible (non-thread) channels in a guild.
pub type Visibility = HashMap<UserId, HashSet<ChannelId>>;

/// Which non-thread channels each of `users` can view (optionally only `only`),
/// computed from the cached permission snapshot.
pub async fn visibility(
    state: &AppState,
    guild: GuildId,
    users: &[UserId],
    only: Option<ChannelId>,
) -> ApiResult<Visibility> {
    let snap = state.perms.snapshot(guild).await?;
    let mut out = Visibility::new();
    for &u in users {
        let mut set = HashSet::new();
        if let Some(m) = state.perms.member(guild, u).await? {
            for c in snap.channels.values() {
                if c.kind.is_thread() || only.is_some_and(|o| o != c.id) {
                    continue;
                }
                if PermService::compute(&snap, &m, u, c.id)
                    .is_some_and(|p| p.contains(Permissions::VIEW_CHANNEL))
                {
                    set.insert(c.id);
                }
            }
        }
        out.insert(u, set);
    }
    Ok(out)
}

/// Visibility of every online member of `guild` — take this *before* a
/// permission-affecting change and pass it to [`sync_visibility`] afterwards.
pub async fn online_visibility(
    state: &AppState,
    guild: GuildId,
    only: Option<ChannelId>,
) -> Visibility {
    let users = state.registry.online_in_guild(guild);
    users_visibility(state, guild, &users, only).await
}

/// Like [`online_visibility`] for specific users (e.g. the member whose roles change).
pub async fn users_visibility(
    state: &AppState,
    guild: GuildId,
    users: &[UserId],
    only: Option<ChannelId>,
) -> Visibility {
    match visibility(state, guild, users, only).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(?e, %guild, "failed to compute channel visibility");
            Visibility::new()
        }
    }
}

/// After a committed (and invalidated) permission change, tell each user in
/// `before` about channels that appeared (CHANNEL_CREATE) or disappeared
/// (CHANNEL_DELETE). If `updated` is given, users who could see it both before
/// and after receive CHANNEL_UPDATE for it.
pub async fn sync_visibility(
    state: &AppState,
    guild: GuildId,
    before: Visibility,
    only: Option<ChannelId>,
    updated: Option<&Channel>,
) {
    let users: Vec<UserId> = before.keys().copied().collect();
    if users.is_empty() {
        return;
    }
    let after = users_visibility(state, guild, &users, only).await;
    let empty = HashSet::new();
    let mut loaded: HashMap<ChannelId, Option<Channel>> = HashMap::new();
    let mut kept = vec![];
    for u in users {
        let b = before.get(&u).unwrap_or(&empty);
        let a = after.get(&u).unwrap_or(&empty);
        for c in a.difference(b) {
            if !loaded.contains_key(c) {
                let ch = db::load_channel(&state.db, *c).await.ok().flatten();
                loaded.insert(*c, ch);
            }
            if let Some(Some(ch)) = loaded.get(c) {
                state
                    .dispatch(Target::User(u), Event::ChannelCreate(ch.clone()))
                    .await;
            }
        }
        for c in b.difference(a) {
            state
                .dispatch(
                    Target::User(u),
                    Event::ChannelDelete {
                        channel_id: *c,
                        guild_id: Some(guild),
                    },
                )
                .await;
        }
        if let Some(ch) = updated
            && b.contains(&ch.id)
            && a.contains(&ch.id)
        {
            kept.push(u);
        }
    }
    if let Some(ch) = updated
        && !kept.is_empty()
    {
        state
            .dispatch(Target::Users(kept), Event::ChannelUpdate(ch.clone()))
            .await;
    }
}

/// Online members who can currently view a (non-thread) guild channel. Use
/// before deleting it, when the bus can no longer resolve the audience.
pub async fn channel_audience(state: &AppState, guild: GuildId, channel: ChannelId) -> Vec<UserId> {
    online_visibility(state, guild, Some(channel))
        .await
        .into_iter()
        .filter(|(_, s)| s.contains(&channel))
        .map(|(u, _)| u)
        .collect()
}

/// Disconnect everyone in a voice channel.
async fn disconnect_voice_channel(state: &AppState, guild: GuildId, channel: ChannelId) {
    for vs in state.voice.guild_voice_states(guild) {
        if vs.channel_id == Some(channel)
            && let Err(e) = state
                .voice
                .moderate(state, guild, vs.user_id, None, None, Some(None), None)
                .await
        {
            tracing::warn!(?e, "voice disconnect failed");
        }
    }
}

// ─── CRUD ─────────────────────────────────────────────────────────────────

async fn get_channel(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
) -> ApiResult<axum::Json<Channel>> {
    state.perms.channel(auth.user_id, c).await?;
    Ok(axum::Json(db::require_channel_row(&state.db, c).await?))
}

async fn update_channel(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
    Json(req): Json<UpdateChannelRequest>,
) -> ApiResult<axum::Json<Channel>> {
    let access = state.perms.channel(auth.user_id, c).await?;
    state.ratelimit.enforce(
        &format!("channel-update:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let current = db::require_channel_row(&state.db, c).await?;
    let ch = match current.kind {
        ChannelKind::Dm => {
            return Err(ApiError::forbidden(
                "direct messages have no editable settings",
            ));
        }
        ChannelKind::GroupDm => update_group_dm(&state, &auth, &access, current, req).await?,
        k if k.is_thread() => update_thread(&state, &auth, &access, current, req).await?,
        _ => update_guild_channel(&state, &auth, &access, current, req).await?,
    };
    Ok(axum::Json(ch))
}

macro_rules! set_col {
    ($tx:expr, $col:literal, $id:expr, $val:expr) => {
        sqlx::query(concat!("UPDATE channels SET ", $col, " = $2 WHERE id = $1"))
            .bind($id)
            .bind($val)
            .execute(&mut *$tx)
            .await?
    };
}

async fn update_guild_channel(
    state: &AppState,
    auth: &Auth,
    access: &ChannelAccess,
    cur: Channel,
    req: UpdateChannelRequest,
) -> ApiResult<Channel> {
    access.require(Permissions::MANAGE_CHANNELS)?;
    let guild = access.guild_id.ok_or_else(ApiError::internal)?;
    let kind = cur.kind;
    let mut v = Validator::new();
    let name = match &req.name {
        Some(n) => match channel_name(kind, n) {
            Ok(n) => Some(n),
            Err(e) => {
                v.fail("name", e);
                None
            }
        },
        None => None,
    };
    if let Patch::Set(t) = &req.topic {
        if kind == ChannelKind::Category {
            v.fail("topic", "categories have no topic");
        }
        v.check(
            "topic",
            validate::content_text(t, limits::CHANNEL_TOPIC_MAX),
        );
    }
    if req
        .slowmode_secs
        .is_some_and(|s| s > limits::SLOWMODE_MAX_SECS)
    {
        v.fail("slowmode_secs", "at most 21600 seconds");
    }
    if let Some(b) = req.bitrate {
        if !kind.is_voice() {
            v.fail("bitrate", "only voice channels have a bitrate");
        } else if !(8_000..=384_000).contains(&b) {
            v.fail("bitrate", "must be 8000-384000");
        }
    }
    if let Patch::Set(l) = &req.user_limit {
        if !kind.is_voice() {
            v.fail("user_limit", "only voice channels have a user limit");
        } else if *l > max_user_limit(kind) {
            v.fail("user_limit", "too large");
        }
    }
    if req.archived.is_some() || req.locked.is_some() || req.applied_tags.is_some() {
        v.fail("archived", "only threads can be archived, locked or tagged");
    }
    if !req.icon.is_keep() {
        v.fail("icon", "only group DMs have an icon");
    }
    let tags = match &req.available_tags {
        Some(_) if kind != ChannelKind::Forum => {
            v.fail("available_tags", "only forum channels have tags");
            None
        }
        Some(t) => match build_tags(t, &cur.available_tags) {
            Ok(t) => Some(t),
            Err(e) => {
                v.fail("available_tags", e);
                None
            }
        },
        None => None,
    };
    let parent = match &req.parent_id {
        Patch::Set(p) => {
            if kind == ChannelKind::Category {
                v.fail("parent_id", "categories cannot be nested");
            } else if db::channel_kind_in_guild(&state.db, guild, *p).await?
                != Some(ChannelKind::Category)
            {
                v.fail("parent_id", "must be a category in this guild");
            }
            Some(Some(p.0))
        }
        Patch::Clear => Some(None),
        Patch::Keep => None,
    };
    v.finish()?;

    let id = cur.id.0;
    let mut tx = state.db.begin().await?;
    if let Some(n) = &name {
        set_col!(tx, "name", id, n);
    }
    match &req.topic {
        Patch::Set(t) => {
            set_col!(tx, "topic", id, Some(t.as_str()));
        }
        Patch::Clear => {
            set_col!(tx, "topic", id, None::<String>);
        }
        Patch::Keep => {}
    }
    if let Some(p) = parent {
        set_col!(tx, "parent_id", id, p);
    }
    if let Some(p) = req.position {
        set_col!(tx, "position", id, p);
    }
    if let Some(n) = req.nsfw {
        set_col!(tx, "nsfw", id, n);
    }
    if let Some(s) = req.slowmode_secs {
        set_col!(tx, "slowmode_secs", id, s as i32);
    }
    if let Some(b) = req.bitrate {
        set_col!(tx, "bitrate", id, b as i32);
    }
    match &req.user_limit {
        Patch::Set(l) => {
            set_col!(tx, "user_limit", id, Some(*l as i32));
        }
        Patch::Clear => {
            set_col!(tx, "user_limit", id, None::<i32>);
        }
        Patch::Keep => {}
    }
    if let Some(t) = &tags {
        set_col!(
            tx,
            "available_tags",
            id,
            serde_json::to_value(t).unwrap_or_default()
        );
    }
    db::audit(
        &mut *tx,
        guild,
        Some(auth.user_id),
        AuditAction::ChannelUpdate,
        Some(cur.id.to_string()),
        db::audit_changes(&cur, &req),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(guild);
    let ch = db::require_channel_row(&state.db, cur.id).await?;
    state
        .dispatch(
            Target::GuildChannel {
                guild,
                channel: ch.id,
                perm: Permissions::VIEW_CHANNEL,
            },
            Event::ChannelUpdate(ch.clone()),
        )
        .await;
    Ok(ch)
}

async fn update_thread(
    state: &AppState,
    auth: &Auth,
    access: &ChannelAccess,
    cur: Channel,
    req: UpdateChannelRequest,
) -> ApiResult<Channel> {
    let guild = access.guild_id.ok_or_else(ApiError::internal)?;
    let manage = access.has(Permissions::MANAGE_THREADS);
    let owner = access.owner_id == Some(auth.user_id);
    let meta = cur.thread.clone().ok_or_else(ApiError::internal)?;
    if !(manage || owner) {
        return Err(ApiError::missing(Permissions::MANAGE_THREADS));
    }
    if meta.locked && !manage {
        return Err(ApiError::forbidden("this thread is locked"));
    }
    if (req.locked.is_some() || req.slowmode_secs.is_some()) && !manage {
        return Err(ApiError::missing(Permissions::MANAGE_THREADS));
    }
    let mut v = Validator::new();
    if let Some(n) = &req.name {
        v.check(
            "name",
            validate::display_text(n, 1, limits::CHANNEL_NAME_MAX),
        );
    }
    if req
        .slowmode_secs
        .is_some_and(|s| s > limits::SLOWMODE_MAX_SECS)
    {
        v.fail("slowmode_secs", "at most 21600 seconds");
    }
    if !req.topic.is_keep()
        || !req.parent_id.is_keep()
        || req.position.is_some()
        || req.nsfw.is_some()
        || req.bitrate.is_some()
        || !req.user_limit.is_keep()
        || req.available_tags.is_some()
        || !req.icon.is_keep()
    {
        v.fail(
            "thread",
            "only name, archived, locked, applied_tags and slowmode_secs apply to threads",
        );
    }
    let tags = match &req.applied_tags {
        Some(tags) => {
            let parent = match cur.parent_id {
                Some(p) => db::load_channel(&state.db, p).await?,
                None => None,
            };
            match parent {
                Some(p) if p.kind == ChannelKind::Forum => {
                    match crate::api::threads::validate_applied_tags(
                        &p.available_tags,
                        tags,
                        manage,
                    ) {
                        Ok(t) => Some(t),
                        Err(e) => {
                            v.fail("applied_tags", e);
                            None
                        }
                    }
                }
                _ => {
                    v.fail("applied_tags", "only forum posts have tags");
                    None
                }
            }
        }
        None => None,
    };
    v.finish()?;

    let id = cur.id.0;
    let mut tx = state.db.begin().await?;
    if let Some(n) = &req.name {
        set_col!(tx, "name", id, n.trim());
    }
    if let Some(a) = req.archived {
        sqlx::query(
            "UPDATE channels SET archived = $2, archived_at = CASE WHEN $2 THEN now() ELSE NULL END WHERE id = $1",
        )
        .bind(id)
        .bind(a)
        .execute(&mut *tx)
        .await?;
    }
    if let Some(l) = req.locked {
        set_col!(tx, "locked", id, l);
    }
    if let Some(s) = req.slowmode_secs {
        set_col!(tx, "slowmode_secs", id, s as i32);
    }
    if let Some(t) = &tags {
        set_col!(
            tx,
            "applied_tags",
            id,
            t.iter().map(|t| t.0).collect::<Vec<_>>()
        );
    }
    db::audit(
        &mut *tx,
        guild,
        Some(auth.user_id),
        AuditAction::ThreadUpdate,
        Some(cur.id.to_string()),
        db::audit_changes(&cur, &req),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(guild);
    let ch = db::require_channel_row(&state.db, cur.id).await?;
    let target = crate::api::threads::thread_target(state, guild, &ch).await;
    state
        .dispatch(target, Event::ThreadUpdate(ch.clone()))
        .await;
    Ok(ch)
}

async fn update_group_dm(
    state: &AppState,
    auth: &Auth,
    access: &ChannelAccess,
    cur: Channel,
    req: UpdateChannelRequest,
) -> ApiResult<Channel> {
    if access.owner_id != Some(auth.user_id) {
        return Err(ApiError::forbidden("only the group owner can edit it"));
    }
    let mut v = Validator::new();
    if let Some(n) = &req.name {
        v.check(
            "name",
            validate::display_text(n, 1, limits::CHANNEL_NAME_MAX),
        );
    }
    if !req.topic.is_keep()
        || !req.parent_id.is_keep()
        || req.position.is_some()
        || req.nsfw.is_some()
        || req.slowmode_secs.is_some()
        || req.bitrate.is_some()
        || !req.user_limit.is_keep()
        || req.available_tags.is_some()
        || req.archived.is_some()
        || req.locked.is_some()
        || req.applied_tags.is_some()
    {
        v.fail(
            "name",
            "only the name and icon of a group DM can be changed",
        );
    }
    v.finish()?;
    let icon = match &req.icon {
        Patch::Set(reference) => Some(Some(
            crate::media::resolve_image_ref(
                state,
                auth.user_id,
                reference,
                &[UploadKind::GuildIcon, UploadKind::Avatar],
            )
            .await?
            .0,
        )),
        Patch::Clear => Some(None),
        Patch::Keep => None,
    };
    let id = cur.id.0;
    let mut tx = state.db.begin().await?;
    if let Some(n) = &req.name {
        set_col!(tx, "name", id, n.trim());
    }
    if let Some(i) = icon {
        set_col!(tx, "icon_key", id, i);
    }
    tx.commit().await?;
    let ch = db::require_channel_row(&state.db, cur.id).await?;
    let recipients = db::channel_recipient_ids(&state.db, cur.id).await?;
    state
        .dispatch(Target::Users(recipients), Event::ChannelUpdate(ch.clone()))
        .await;
    Ok(ch)
}

async fn delete_channel(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    match access.kind {
        ChannelKind::Dm => {
            sqlx::query(
                "UPDATE channel_recipients SET closed = TRUE WHERE channel_id = $1 AND user_id = $2",
            )
            .bind(c.0)
            .bind(auth.user_id.0)
            .execute(&state.db)
            .await?;
            state
                .dispatch(
                    Target::User(auth.user_id),
                    Event::ChannelDelete {
                        channel_id: c,
                        guild_id: None,
                    },
                )
                .await;
        }
        ChannelKind::GroupDm => leave_group_dm(&state, c, auth.user_id).await?,
        k if k.is_thread() => crate::api::threads::delete_thread(&state, &auth, &access).await?,
        _ => delete_guild_channel(&state, &auth, &access).await?,
    }
    Ok(no_content())
}

async fn delete_guild_channel(
    state: &AppState,
    auth: &Auth,
    access: &ChannelAccess,
) -> ApiResult<()> {
    access.require(Permissions::MANAGE_CHANNELS)?;
    let guild = access.guild_id.ok_or_else(ApiError::internal)?;
    let c = access.channel_id;
    let cur = db::require_channel_row(&state.db, c).await?;
    let audience = channel_audience(state, guild, c).await;
    if cur.kind.is_voice() {
        disconnect_voice_channel(state, guild, c).await;
    }
    let children: Vec<uuid::Uuid> = if cur.kind == ChannelKind::Category {
        sqlx::query_scalar(&format!(
            "SELECT id FROM channels WHERE parent_id = $1 AND kind NOT IN {THREAD_KINDS_SQL}"
        ))
        .bind(c.0)
        .fetch_all(&state.db)
        .await?
    } else {
        vec![]
    };
    let guild_refs: bool = sqlx::query_scalar(
        "SELECT COALESCE(afk_channel_id = $2 OR system_channel_id = $2 OR rules_channel_id = $2, FALSE)
         FROM guilds WHERE id = $1",
    )
    .bind(guild.0)
    .bind(c.0)
    .fetch_one(&state.db)
    .await?;
    let mut tx = state.db.begin().await?;
    sqlx::query(&format!(
        "DELETE FROM channels WHERE parent_id = $1 AND kind IN {THREAD_KINDS_SQL}"
    ))
    .bind(c.0)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM channels WHERE id = $1")
        .bind(c.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        guild,
        Some(auth.user_id),
        AuditAction::ChannelDelete,
        Some(c.to_string()),
        serde_json::json!({ "name": { "old": cur.name, "new": null }, "kind": { "old": cur.kind, "new": null } }),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(guild);
    state
        .dispatch(
            Target::Users(audience),
            Event::ChannelDelete {
                channel_id: c,
                guild_id: Some(guild),
            },
        )
        .await;
    for child in children {
        if let Some(ch) = db::load_channel(&state.db, ChannelId(child)).await? {
            state
                .dispatch(
                    Target::GuildChannel {
                        guild,
                        channel: ch.id,
                        perm: Permissions::VIEW_CHANNEL,
                    },
                    Event::ChannelUpdate(ch),
                )
                .await;
        }
    }
    if guild_refs && let Some(g) = db::load_guild(&state.db, guild).await? {
        state
            .dispatch(Target::Guild(guild), Event::GuildUpdate(g))
            .await;
    }
    Ok(())
}

// ─── permission overwrites ────────────────────────────────────────────────

async fn overwrite_access(
    state: &AppState,
    auth: &Auth,
    c: ChannelId,
    kind: &str,
    target: uuid::Uuid,
) -> ApiResult<(ChannelAccess, GuildId, OverwriteTarget)> {
    let access = state.perms.channel(auth.user_id, c).await?;
    let guild = access
        .guild_id
        .ok_or_else(|| ApiError::bad_request("private channels have no permission overwrites"))?;
    if access.kind.is_thread() {
        return Err(ApiError::bad_request(
            "threads inherit their parent's permissions",
        ));
    }
    access.require(Permissions::MANAGE_ROLES)?;
    let ot = match kind {
        "role" => {
            db::load_role(&state.db, guild, RoleId(target))
                .await?
                .ok_or_else(|| ApiError::not_found("role"))?;
            OverwriteTarget::Role(RoleId(target))
        }
        "member" => {
            state
                .perms
                .member(guild, UserId(target))
                .await?
                .ok_or_else(|| ApiError::not_found("member"))?;
            OverwriteTarget::Member(UserId(target))
        }
        _ => return Err(ApiError::not_found("overwrite target")),
    };
    Ok((access, guild, ot))
}

fn overwrite_key(t: OverwriteTarget) -> (&'static str, uuid::Uuid) {
    match t {
        OverwriteTarget::Role(r) => ("role", r.0),
        OverwriteTarget::Member(u) => ("member", u.0),
    }
}

async fn put_overwrite(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, kind, target)): Path<(ChannelId, String, uuid::Uuid)>,
    Json(req): Json<SetOverwriteRequest>,
) -> ApiResult<StatusCode> {
    let (access, guild, ot) = overwrite_access(&state, &auth, c, &kind, target).await?;
    let gaccess = state.perms.guild(auth.user_id, guild).await?;
    let allow = req.allow - Permissions::GUILD_ONLY;
    let deny = (req.deny - Permissions::GUILD_ONLY) - allow;
    if !gaccess.is_owner() && !gaccess.perms.contains(Permissions::ADMINISTRATOR) {
        let bits = allow | deny;
        if !access.perms.contains(bits) {
            return Err(ApiError::missing(bits - access.perms));
        }
    }
    let before = online_visibility(&state, guild, Some(c)).await;
    let (tk, tid) = overwrite_key(ot);
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO permission_overwrites (channel_id, target_kind, target_id, allow, deny) VALUES ($1,$2,$3,$4,$5)
         ON CONFLICT (channel_id, target_kind, target_id) DO UPDATE SET allow = $4, deny = $5",
    )
    .bind(c.0)
    .bind(tk)
    .bind(tid)
    .bind(allow.bits() as i64)
    .bind(deny.bits() as i64)
    .execute(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        guild,
        Some(auth.user_id),
        AuditAction::OverwriteUpdate,
        Some(c.to_string()),
        serde_json::json!({ "target": ot, "allow": allow, "deny": deny }),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(guild);
    let ch = db::require_channel_row(&state.db, c).await?;
    sync_visibility(&state, guild, before, Some(c), Some(&ch)).await;
    Ok(no_content())
}

async fn delete_overwrite(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, kind, target)): Path<(ChannelId, String, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    let guild = access
        .guild_id
        .ok_or_else(|| ApiError::bad_request("private channels have no permission overwrites"))?;
    access.require(Permissions::MANAGE_ROLES)?;
    let tk = match kind.as_str() {
        "role" | "member" => kind.as_str(),
        _ => return Err(ApiError::not_found("overwrite target")),
    };
    // Removing an overwrite can grant or revoke access; require the actor to hold
    // whatever bits the overwrite carried (unless owner/admin).
    let existing: Option<(i64, i64)> = sqlx::query_as(
        "SELECT allow, deny FROM permission_overwrites WHERE channel_id = $1 AND target_kind = $2 AND target_id = $3",
    )
    .bind(c.0)
    .bind(tk)
    .bind(target)
    .fetch_optional(&state.db)
    .await?;
    let Some((allow, deny)) = existing else {
        return Ok(no_content());
    };
    let gaccess = state.perms.guild(auth.user_id, guild).await?;
    if !gaccess.is_owner() && !gaccess.perms.contains(Permissions::ADMINISTRATOR) {
        let bits = Permissions::from_bits_truncate(allow as u64)
            | Permissions::from_bits_truncate(deny as u64);
        if !access.perms.contains(bits) {
            return Err(ApiError::missing(bits - access.perms));
        }
    }
    let before = online_visibility(&state, guild, Some(c)).await;
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "DELETE FROM permission_overwrites WHERE channel_id = $1 AND target_kind = $2 AND target_id = $3",
    )
    .bind(c.0)
    .bind(tk)
    .bind(target)
    .execute(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        guild,
        Some(auth.user_id),
        AuditAction::OverwriteUpdate,
        Some(c.to_string()),
        serde_json::json!({ "target": { "type": tk, "id": target }, "deleted": true }),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(guild);
    let ch = db::require_channel_row(&state.db, c).await?;
    sync_visibility(&state, guild, before, Some(c), Some(&ch)).await;
    Ok(no_content())
}

// ─── typing / read state ──────────────────────────────────────────────────

async fn typing(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if !access.kind.is_text() {
        return Err(ApiError::bad_request("this channel has no text chat"));
    }
    access.require(if access.kind.is_thread() {
        Permissions::SEND_MESSAGES_IN_THREADS
    } else {
        Permissions::SEND_MESSAGES
    })?;
    state
        .ratelimit
        .enforce(&format!("typing:{}", auth.user_id), quotas::TYPING)?;
    let target = match crate::api::messages::channel_target(&state, c, access.guild_id).await {
        Target::Users(mut v) => {
            v.retain(|u| *u != auth.user_id);
            Target::Users(v)
        }
        t => t,
    };
    state
        .dispatch(
            target,
            Event::TypingStart {
                channel_id: c,
                user_id: auth.user_id,
                at: crate::util::now(),
            },
        )
        .await;
    Ok(no_content())
}

async fn ack(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
    Json(req): Json<AckRequest>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE id = $1 AND channel_id = $2)",
    )
    .bind(req.message_id.0)
    .bind(c.0)
    .fetch_one(&state.db)
    .await?;
    if !exists {
        return Err(ApiError::not_found("message"));
    }
    // Unread mentions after the acked message (supports "mark unread").
    let mentions: i64 = if access.guild_id.is_none() {
        sqlx::query_scalar(
            "SELECT count(*) FROM messages WHERE channel_id = $1 AND id > $2 AND NOT deleted AND author_id <> $3
               AND ephemeral_user_id IS NULL",
        )
        .bind(c.0)
        .bind(req.message_id.0)
        .bind(auth.user_id.0)
        .fetch_one(&state.db)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT count(*) FROM messages m WHERE m.channel_id = $1 AND m.id > $2 AND NOT m.deleted AND m.author_id <> $3
               AND m.ephemeral_user_id IS NULL
               AND ($3 = ANY(m.mentions) OR m.mention_everyone OR m.mention_roles && COALESCE(
                   (SELECT array_agg(role_id) FROM member_roles WHERE guild_id = m.guild_id AND user_id = $3), '{}'))",
        )
        .bind(c.0)
        .bind(req.message_id.0)
        .bind(auth.user_id.0)
        .fetch_one(&state.db)
        .await?
    };
    sqlx::query(
        "INSERT INTO read_states (user_id, channel_id, last_read_message_id, mention_count) VALUES ($1,$2,$3,$4)
         ON CONFLICT (user_id, channel_id) DO UPDATE SET last_read_message_id = $3, mention_count = $4",
    )
    .bind(auth.user_id.0)
    .bind(c.0)
    .bind(req.message_id.0)
    .bind(mentions as i32)
    .execute(&state.db)
    .await?;
    state
        .dispatch(
            Target::User(auth.user_id),
            Event::ReadStateUpdate(ReadState {
                channel_id: c,
                last_read_message_id: Some(req.message_id),
                mention_count: mentions.max(0) as u32,
            }),
        )
        .await;
    Ok(no_content())
}

// ─── announcement following ───────────────────────────────────────────────

async fn follow(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
    Json(req): Json<FollowChannelRequest>,
) -> ApiResult<StatusCode> {
    let src = state.perms.channel(auth.user_id, c).await?;
    if src.kind != ChannelKind::Announcement {
        return Err(ApiError::bad_request(
            "only announcement channels can be followed",
        ));
    }
    let tgt = state
        .perms
        .channel(auth.user_id, req.target_channel_id)
        .await
        .map_err(|_| ApiError::field("target_channel_id", "unknown channel"))?;
    tgt.require(Permissions::MANAGE_WEBHOOKS)?;
    let Some(tg) = tgt.guild_id else {
        return Err(ApiError::field(
            "target_channel_id",
            "must be a guild text channel",
        ));
    };
    if tgt.kind != ChannelKind::Text || tgt.e2ee || tgt.channel_id == c {
        return Err(ApiError::field(
            "target_channel_id",
            "must be an unencrypted text channel",
        ));
    }
    state
        .ratelimit
        .enforce(&format!("follow:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    sqlx::query(
        "INSERT INTO channel_follows (source_channel_id, target_channel_id, created_by) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
    )
    .bind(c.0)
    .bind(tgt.channel_id.0)
    .bind(auth.user_id.0)
    .execute(&state.db)
    .await?;
    db::audit(
        &state.db,
        tg,
        Some(auth.user_id),
        AuditAction::WebhookCreate,
        Some(tgt.channel_id.to_string()),
        serde_json::json!({ "followed_channel_id": { "old": null, "new": c } }),
        None,
    )
    .await?;
    let ch = db::require_channel_row(&state.db, tgt.channel_id).await?;
    state
        .dispatch(
            Target::GuildChannel {
                guild: tg,
                channel: ch.id,
                perm: Permissions::VIEW_CHANNEL,
            },
            Event::ChannelUpdate(ch),
        )
        .await;
    Ok(no_content())
}

async fn crosspost(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if access.kind != ChannelKind::Announcement {
        return Err(ApiError::bad_request(
            "only messages in announcement channels can be published",
        ));
    }
    access.require(Permissions::READ_MESSAGE_HISTORY)?;
    let meta = crate::api::messages::message_meta(&state, auth.user_id, c, m).await?;
    let is_author = meta.author_id == auth.user_id && meta.webhook_id.is_none();
    if is_author {
        access.require(Permissions::SEND_MESSAGES)?;
    } else {
        access.require(Permissions::MANAGE_MESSAGES)?;
    }
    if !matches!(meta.kind, MessageKind::Default | MessageKind::Reply) {
        return Err(ApiError::bad_request("system messages cannot be published"));
    }
    state.ratelimit.enforce(
        &format!("crosspost:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let flag = MessageFlags::CROSSPOSTED.bits() as i32;
    let n = sqlx::query(
        "UPDATE messages SET flags = flags | $2 WHERE id = $1 AND (flags & $2) = 0 AND NOT deleted",
    )
    .bind(m.0)
    .bind(flag)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(ApiError::conflict(
            "this message has already been published",
        ));
    }
    let msg = crate::api::messages::load_message(&state, auth.user_id, c, m).await?;
    let followers: Vec<(uuid::Uuid, Option<uuid::Uuid>)> = sqlx::query_as(
        "SELECT f.target_channel_id, ch.guild_id FROM channel_follows f JOIN channels ch ON ch.id = f.target_channel_id
         WHERE f.source_channel_id = $1",
    )
    .bind(c.0)
    .fetch_all(&state.db)
    .await?;
    let source = serde_json::json!({
        "channel_id": c, "message_id": m, "guild_id": access.guild_id,
        "author": msg.author, "attachments": msg.attachments,
    });
    for (target, tg) in followers {
        let res = crate::api::messages::insert_message(
            &state,
            crate::api::messages::NewMessage {
                channel_id: ChannelId(target),
                guild_id: tg.map(GuildId),
                author_id: meta.author_id,
                kind: MessageKind::Crosspost,
                content: msg.content.clone(),
                embeds: msg.embeds.clone(),
                forwarded_from: Some(source.clone()),
                flags: MessageFlags::SUPPRESS_NOTIFY,
                ..Default::default()
            },
        )
        .await;
        if let Err(e) = res {
            tracing::warn!(?e, %target, "crosspost delivery failed");
        }
    }
    let target = crate::api::messages::channel_target(&state, c, access.guild_id).await;
    state
        .dispatch(target, Event::MessageUpdate(Box::new(msg)))
        .await;
    Ok(no_content())
}

// ─── group DM membership ──────────────────────────────────────────────────

async fn add_recipient(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, target)): Path<(ChannelId, UserId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if access.kind != ChannelKind::GroupDm {
        return Err(ApiError::bad_request("only group DMs have recipients"));
    }
    if access.owner_id != Some(auth.user_id) {
        return Err(ApiError::forbidden("only the group owner can add members"));
    }
    crate::api::social::check_can_group(&state, auth.user_id, target).await?;
    let present: Option<bool> = sqlx::query_scalar(
        "SELECT closed FROM channel_recipients WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(c.0)
    .bind(target.0)
    .fetch_optional(&state.db)
    .await?;
    if present == Some(false) {
        return Ok(no_content());
    }
    if present.is_none() {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM channel_recipients WHERE channel_id = $1")
                .bind(c.0)
                .fetch_one(&state.db)
                .await?;
        if count as usize >= limits::MAX_GROUP_DM_MEMBERS {
            return Err(ApiError::forbidden("this group is full"));
        }
    }
    sqlx::query(
        "INSERT INTO channel_recipients (channel_id, user_id) VALUES ($1,$2)
         ON CONFLICT (channel_id, user_id) DO UPDATE SET closed = FALSE",
    )
    .bind(c.0)
    .bind(target.0)
    .execute(&state.db)
    .await?;
    let ch = db::require_channel_row(&state.db, c).await?;
    let mut others = db::channel_recipient_ids(&state.db, c).await?;
    others.retain(|u| *u != target);
    state
        .dispatch(Target::User(target), Event::ChannelCreate(ch.clone()))
        .await;
    state
        .dispatch(Target::Users(others), Event::ChannelUpdate(ch))
        .await;
    Ok(no_content())
}

async fn remove_recipient(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, target)): Path<(ChannelId, UserId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    if access.kind != ChannelKind::GroupDm {
        return Err(ApiError::bad_request("only group DMs have recipients"));
    }
    if target == auth.user_id {
        leave_group_dm(&state, c, target).await?;
        return Ok(no_content());
    }
    if access.owner_id != Some(auth.user_id) {
        return Err(ApiError::forbidden(
            "only the group owner can remove members",
        ));
    }
    let n = sqlx::query("DELETE FROM channel_recipients WHERE channel_id = $1 AND user_id = $2")
        .bind(c.0)
        .bind(target.0)
        .execute(&state.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("recipient"));
    }
    state
        .dispatch(
            Target::User(target),
            Event::ChannelDelete {
                channel_id: c,
                guild_id: None,
            },
        )
        .await;
    let ch = db::require_channel_row(&state.db, c).await?;
    let remaining = db::channel_recipient_ids(&state.db, c).await?;
    state
        .dispatch(Target::Users(remaining), Event::ChannelUpdate(ch))
        .await;
    Ok(no_content())
}

/// `user` leaves a group DM. Ownership passes to another recipient; an empty
/// group is deleted.
async fn leave_group_dm(state: &AppState, c: ChannelId, user: UserId) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM channel_recipients WHERE channel_id = $1 AND user_id = $2")
        .bind(c.0)
        .bind(user.0)
        .execute(&mut *tx)
        .await?;
    let remaining: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM channel_recipients WHERE channel_id = $1 ORDER BY user_id",
    )
    .bind(c.0)
    .fetch_all(&mut *tx)
    .await?;
    if remaining.is_empty() {
        sqlx::query("DELETE FROM channels WHERE id = $1")
            .bind(c.0)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query(
            "UPDATE channels SET owner_id = $2 WHERE id = $1 AND (owner_id = $3 OR owner_id IS NULL)",
        )
        .bind(c.0)
        .bind(remaining[0])
        .bind(user.0)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    state
        .dispatch(
            Target::User(user),
            Event::ChannelDelete {
                channel_id: c,
                guild_id: None,
            },
        )
        .await;
    if !remaining.is_empty()
        && let Some(ch) = db::load_channel(&state.db, c).await?
    {
        state
            .dispatch(
                Target::Users(remaining.into_iter().map(UserId).collect()),
                Event::ChannelUpdate(ch),
            )
            .await;
    }
    Ok(())
}
