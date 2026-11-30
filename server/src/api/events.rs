//! Scheduled events with RSVP ("interested"), plus a worker that moves events
//! through `scheduled → active → completed` as their times pass.
//!
//! Events located in a voice/stage channel are only visible to members who
//! can see that channel (list, GUILD_CREATE and gateway fan-out alike).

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
use axum::routing::{get, patch, put};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;
use sqlx::postgres::PgRow;
use std::collections::HashSet;
use std::time::Duration;

const MAX_ACTIVE_EVENTS: i64 = 100;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::GUILD_EVENTS, get(list_events).post(create_event))
        .route(r::GUILD_EVENT, patch(update_event).delete(delete_event))
        .route(
            r::GUILD_EVENT_INTEREST,
            put(add_interest).delete(remove_interest),
        )
}

const EVENT_SELECT: &str = "SELECT e.id, e.guild_id, e.creator_id, e.name, e.description, e.location, e.start_at,
    e.end_at, e.status, e.cover_key,
    (SELECT count(*) FROM event_interests i WHERE i.event_id = e.id) AS interested_count,
    EXISTS(SELECT 1 FROM event_interests i WHERE i.event_id = e.id AND i.user_id = $1) AS me_interested
    FROM scheduled_events e";

fn event_from_row(r: &PgRow) -> sqlx::Result<ScheduledEvent> {
    Ok(ScheduledEvent {
        id: EventId(r.try_get("id")?),
        guild_id: GuildId(r.try_get("guild_id")?),
        creator_id: UserId(r.try_get("creator_id")?),
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        location: serde_json::from_value(r.try_get("location")?).unwrap_or(
            EventLocation::External {
                location: String::new(),
            },
        ),
        start_at: r.try_get("start_at")?,
        end_at: r.try_get("end_at")?,
        status: db::parse_enum_or(&r.try_get::<String, _>("status")?, EventStatus::Scheduled),
        cover: db::asset(r.try_get("cover_key")?, false),
        interested_count: r.try_get::<i64, _>("interested_count")?.max(0) as u32,
        me_interested: r.try_get("me_interested")?,
    })
}

fn location_channel(l: &EventLocation) -> Option<ChannelId> {
    match l {
        EventLocation::Voice { channel_id } | EventLocation::Stage { channel_id } => {
            Some(*channel_id)
        }
        EventLocation::External { .. } => None,
    }
}

/// Which of `channels` `user` can view, computed from the DB with the shared
/// proto resolver (for callers that only have a pool, e.g. GUILD_CREATE).
async fn viewable_channels(
    db: &sqlx::PgPool,
    guild: GuildId,
    user: UserId,
    channels: &[ChannelId],
) -> sqlx::Result<HashSet<ChannelId>> {
    if channels.is_empty() {
        return Ok(HashSet::new());
    }
    let Some(owner) =
        sqlx::query_scalar::<_, uuid::Uuid>("SELECT owner_id FROM guilds WHERE id = $1")
            .bind(guild.0)
            .fetch_optional(db)
            .await?
    else {
        return Ok(HashSet::new());
    };
    let roles: Vec<RolePerms> = sqlx::query_as::<_, (uuid::Uuid, i32, i64)>(
        "SELECT id, position, permissions FROM roles WHERE guild_id = $1",
    )
    .bind(guild.0)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|(id, position, p)| RolePerms {
        id: RoleId(id),
        position,
        permissions: Permissions::from_bits_truncate(p as u64),
    })
    .collect();
    let Some((timeout, member_roles)) = sqlx::query_as::<_, (Option<chrono::DateTime<chrono::Utc>>, Vec<uuid::Uuid>)>(
        "SELECT m.timeout_until, COALESCE((SELECT array_agg(role_id) FROM member_roles r WHERE r.guild_id = m.guild_id AND r.user_id = m.user_id), '{}')
         FROM members m WHERE m.guild_id = $1 AND m.user_id = $2",
    )
    .bind(guild.0)
    .bind(user.0)
    .fetch_optional(db)
    .await?
    else {
        return Ok(HashSet::new());
    };
    let member_roles: Vec<RoleId> = member_roles.into_iter().map(RoleId).collect();
    let ids: Vec<uuid::Uuid> = channels.iter().map(|c| c.0).collect();
    let existing: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM channels WHERE guild_id = $1 AND id = ANY($2)")
            .bind(guild.0)
            .bind(&ids)
            .fetch_all(db)
            .await?;
    let ows: Vec<(uuid::Uuid, String, uuid::Uuid, i64, i64)> = sqlx::query_as(
        "SELECT channel_id, target_kind, target_id, allow, deny FROM permission_overwrites WHERE channel_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?;
    let ctx = PermissionContext {
        guild_id: guild,
        owner_id: UserId(owner),
        user_id: user,
        guild_roles: &roles,
        member_roles: &member_roles,
        timed_out: timeout.is_some_and(|t| t > chrono::Utc::now()),
    };
    let mut out = HashSet::new();
    for c in existing {
        let overwrites: Vec<PermissionOverwrite> = ows
            .iter()
            .filter(|o| o.0 == c)
            .map(|(_, kind, tid, allow, deny)| PermissionOverwrite {
                target: if kind == "member" {
                    OverwriteTarget::Member(UserId(*tid))
                } else {
                    OverwriteTarget::Role(RoleId(*tid))
                },
                allow: Permissions::from_bits_truncate(*allow as u64),
                deny: Permissions::from_bits_truncate(*deny as u64),
            })
            .collect();
        if compute_channel_permissions(&ctx, &overwrites).contains(Permissions::VIEW_CHANNEL) {
            out.insert(ChannelId(c));
        }
    }
    Ok(out)
}

async fn filter_visible(
    db: &sqlx::PgPool,
    guild: GuildId,
    user: UserId,
    events: Vec<ScheduledEvent>,
) -> sqlx::Result<Vec<ScheduledEvent>> {
    let chans: Vec<ChannelId> = events
        .iter()
        .filter_map(|e| location_channel(&e.location))
        .collect();
    let visible = viewable_channels(db, guild, user, &chans).await?;
    Ok(events
        .into_iter()
        .filter(|e| location_channel(&e.location).is_none_or(|c| visible.contains(&c)))
        .collect())
}

/// Upcoming / active events for GUILD_CREATE (with `me_interested` for `user`).
pub async fn load_upcoming(
    db: &sqlx::PgPool,
    guild: GuildId,
    user: UserId,
) -> sqlx::Result<Vec<ScheduledEvent>> {
    let rows = sqlx::query(&format!(
        "{EVENT_SELECT} WHERE e.guild_id = $2 AND e.status IN ('scheduled', 'active') ORDER BY e.start_at, e.id"
    ))
    .bind(user.0)
    .bind(guild.0)
    .fetch_all(db)
    .await?;
    let events = rows
        .iter()
        .map(event_from_row)
        .collect::<sqlx::Result<Vec<_>>>()?;
    filter_visible(db, guild, user, events).await
}

async fn load_event(
    state: &AppState,
    guild: GuildId,
    id: EventId,
    viewer: UserId,
) -> ApiResult<ScheduledEvent> {
    let row = sqlx::query(&format!(
        "{EVENT_SELECT} WHERE e.guild_id = $2 AND e.id = $3"
    ))
    .bind(viewer.0)
    .bind(guild.0)
    .bind(id.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("event"))?;
    Ok(event_from_row(&row)?)
}

/// Load an event the user is allowed to see (404 otherwise).
async fn visible_event(
    state: &AppState,
    user: UserId,
    g: GuildId,
    id: EventId,
) -> ApiResult<ScheduledEvent> {
    let ev = load_event(state, g, id, user).await?;
    if let Some(c) = location_channel(&ev.location) {
        state
            .perms
            .channel(user, c)
            .await
            .map_err(|_| ApiError::not_found("event"))?;
    }
    Ok(ev)
}

fn audience(ev: &ScheduledEvent) -> Target {
    match location_channel(&ev.location) {
        Some(channel) => Target::GuildChannel {
            guild: ev.guild_id,
            channel,
            perm: Permissions::VIEW_CHANNEL,
        },
        None => Target::Guild(ev.guild_id),
    }
}

/// Send EVENT_CREATE / EVENT_UPDATE to everyone who can see the event, each
/// recipient with their own `me_interested` (clients replace their copy of the
/// event wholesale, so a shared payload would wipe their RSVP state). One
/// interest lookup covers the whole audience; recipients are split into the
/// interested and the not-interested and get one dispatch each.
async fn broadcast(state: &AppState, ev: ScheduledEvent, created: bool) {
    let users = match state.audience_users(&audience(&ev)).await {
        Ok(u) => u,
        Err(e) => {
            tracing::warn!(?e, event = %ev.id, "failed to resolve event audience");
            return;
        }
    };
    if users.is_empty() {
        return;
    }
    let ids: Vec<uuid::Uuid> = users.iter().map(|u| u.0).collect();
    let interested: HashSet<uuid::Uuid> = match sqlx::query_scalar(
        "SELECT user_id FROM event_interests WHERE event_id = $1 AND user_id = ANY($2)",
    )
    .bind(ev.id.0)
    .bind(&ids)
    .fetch_all(&state.db)
    .await
    {
        Ok(v) => v.into_iter().collect(),
        Err(e) => {
            tracing::warn!(?e, event = %ev.id, "failed to load event interests");
            return;
        }
    };
    let (yes, no): (Vec<UserId>, Vec<UserId>) =
        users.into_iter().partition(|u| interested.contains(&u.0));
    for (group, me_interested) in [(yes, true), (no, false)] {
        if group.is_empty() {
            continue;
        }
        let ev = ScheduledEvent {
            me_interested,
            ..ev.clone()
        };
        let event = if created {
            Event::EventCreate(ev)
        } else {
            Event::EventUpdate(ev)
        };
        state.dispatch(Target::Users(group), event).await;
    }
}

async fn list_events(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<ScheduledEvent>>> {
    state.perms.guild(auth.user_id, g).await?;
    Ok(axum::Json(load_upcoming(&state.db, g, auth.user_id).await?))
}

fn require_create(a: &GuildAccess) -> ApiResult<()> {
    if a.perms
        .intersects(Permissions::CREATE_EVENTS | Permissions::MANAGE_EVENTS)
    {
        Ok(())
    } else {
        Err(ApiError::missing(Permissions::CREATE_EVENTS))
    }
}

fn require_manage(a: &GuildAccess, creator: UserId) -> ApiResult<()> {
    if a.perms.contains(Permissions::MANAGE_EVENTS)
        || (a.perms.contains(Permissions::CREATE_EVENTS) && creator == a.user_id)
    {
        Ok(())
    } else {
        Err(ApiError::missing(Permissions::MANAGE_EVENTS))
    }
}

/// Location must be a voice/stage channel of this guild the actor can see.
async fn validate_location(
    state: &AppState,
    user: UserId,
    g: GuildId,
    loc: &EventLocation,
    v: &mut Validator,
) -> ApiResult<()> {
    match loc {
        EventLocation::External { location } => {
            v.check("location", validate::display_text(location, 1, 100));
        }
        EventLocation::Voice { channel_id } | EventLocation::Stage { channel_id } => {
            let want = if matches!(loc, EventLocation::Voice { .. }) {
                ChannelKind::Voice
            } else {
                ChannelKind::Stage
            };
            match state.perms.channel(user, *channel_id).await {
                Ok(a) if a.guild_id == Some(g) && a.kind == want => {}
                _ => {
                    v.fail("location", "unknown channel");
                }
            }
        }
    }
    Ok(())
}

fn validate_times(
    start: Timestamp,
    end: Option<Timestamp>,
    external: bool,
    check_future: bool,
    v: &mut Validator,
) {
    let now = chrono::Utc::now();
    if check_future && start < now - chrono::Duration::minutes(1) {
        v.fail("start_at", "must be in the future");
    }
    if start > now + chrono::Duration::days(5 * 365) {
        v.fail("start_at", "too far in the future");
    }
    match end {
        Some(e) if e <= start => {
            v.fail("end_at", "must be after start_at");
        }
        None if external => {
            v.fail("end_at", "external events need an end time");
        }
        _ => {}
    }
}

async fn create_event(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<CreateEventRequest>,
) -> ApiResult<axum::Json<ScheduledEvent>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    require_create(&access)?;
    state
        .ratelimit
        .enforce(&format!("event:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let mut v = Validator::new();
    v.check("name", validate::display_text(&req.name, 1, 100));
    v.check(
        "description",
        validate::content_text(&req.description, 1000),
    );
    validate_location(&state, auth.user_id, g, &req.location, &mut v).await?;
    let external = matches!(req.location, EventLocation::External { .. });
    validate_times(req.start_at, req.end_at, external, true, &mut v);
    v.finish()?;
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scheduled_events WHERE guild_id = $1 AND status IN ('scheduled','active')",
    )
    .bind(g.0)
    .fetch_one(&state.db)
    .await?;
    if live >= MAX_ACTIVE_EVENTS {
        return Err(ApiError::bad_request("too many scheduled events"));
    }
    let cover = match &req.cover {
        Some(c) => Some(
            crate::media::resolve_image_ref(&state, auth.user_id, c, &[UploadKind::EventCover])
                .await?
                .0,
        ),
        None => None,
    };
    let id = EventId::new();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO scheduled_events (id, guild_id, creator_id, name, description, location, start_at, end_at, cover_key)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(id.0)
    .bind(g.0)
    .bind(auth.user_id.0)
    .bind(req.name.trim())
    .bind(&req.description)
    .bind(serde_json::to_value(&req.location).unwrap_or_default())
    .bind(req.start_at)
    .bind(req.end_at)
    .bind(&cover)
    .execute(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::EventCreate,
        Some(id.to_string()),
        serde_json::json!({ "name": { "new": req.name.trim() } }),
        None,
    )
    .await?;
    tx.commit().await?;
    let ev = load_event(&state, g, id, auth.user_id).await?;
    broadcast(&state, ev.clone(), true).await;
    Ok(axum::Json(ev))
}

fn transition_ok(from: EventStatus, to: EventStatus) -> bool {
    use EventStatus::*;
    from == to
        || matches!(
            (from, to),
            (Scheduled, Active) | (Scheduled, Cancelled) | (Active, Completed)
        )
}

async fn update_event(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, EventId)>,
    Json(req): Json<UpdateEventRequest>,
) -> ApiResult<axum::Json<ScheduledEvent>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    let mut ev = visible_event(&state, auth.user_id, g, id).await?;
    require_manage(&access, ev.creator_id)?;
    let mut v = Validator::new();
    let mut changes = serde_json::Map::new();
    if let Some(n) = &req.name {
        v.check("name", validate::display_text(n, 1, 100));
        changes.insert(
            "name".into(),
            serde_json::json!({ "old": ev.name, "new": n.trim() }),
        );
        ev.name = n.trim().to_string();
    }
    if let Some(d) = &req.description {
        v.check("description", validate::content_text(d, 1000));
        ev.description = d.clone();
    }
    if let Some(l) = &req.location {
        validate_location(&state, auth.user_id, g, l, &mut v).await?;
        ev.location = l.clone();
        changes.insert("location".into(), serde_json::json!({ "new": l }));
    }
    let finished = matches!(ev.status, EventStatus::Completed | EventStatus::Cancelled);
    if finished && (req.start_at.is_some() || req.location.is_some() || !req.end_at.is_keep()) {
        v.fail("status", "event has already ended");
    }
    if let Some(s) = req.start_at {
        if ev.status != EventStatus::Scheduled {
            v.fail("start_at", "event has already started");
        }
        ev.start_at = s;
    }
    match req.end_at {
        Patch::Keep => {}
        Patch::Clear => ev.end_at = None,
        Patch::Set(e) => ev.end_at = Some(e),
    }
    if let Some(s) = req.status {
        if !transition_ok(ev.status, s) {
            v.fail("status", "invalid status transition");
        }
        changes.insert(
            "status".into(),
            serde_json::json!({ "old": ev.status, "new": s }),
        );
        ev.status = s;
    }
    let external = matches!(ev.location, EventLocation::External { .. });
    validate_times(
        ev.start_at,
        ev.end_at,
        external,
        req.start_at.is_some(),
        &mut v,
    );
    v.finish()?;
    let cover = match &req.cover {
        Patch::Keep => ev.cover.as_ref().map(|a| a.key.clone()),
        Patch::Clear => None,
        Patch::Set(c) => Some(
            crate::media::resolve_image_ref(&state, auth.user_id, c, &[UploadKind::EventCover])
                .await?
                .0,
        ),
    };
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE scheduled_events SET name = $2, description = $3, location = $4, start_at = $5, end_at = $6,
         status = $7, cover_key = $8 WHERE id = $1",
    )
    .bind(id.0)
    .bind(&ev.name)
    .bind(&ev.description)
    .bind(serde_json::to_value(&ev.location).unwrap_or_default())
    .bind(ev.start_at)
    .bind(ev.end_at)
    .bind(db::enum_str(&ev.status))
    .bind(&cover)
    .execute(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::EventUpdate,
        Some(id.to_string()),
        serde_json::Value::Object(changes),
        None,
    )
    .await?;
    tx.commit().await?;
    let ev = load_event(&state, g, id, auth.user_id).await?;
    broadcast(&state, ev.clone(), false).await;
    Ok(axum::Json(ev))
}

async fn delete_event(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, EventId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.guild(auth.user_id, g).await?;
    let ev = visible_event(&state, auth.user_id, g, id).await?;
    require_manage(&access, ev.creator_id)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM scheduled_events WHERE id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::EventDelete,
        Some(id.to_string()),
        serde_json::json!({ "name": { "old": ev.name } }),
        None,
    )
    .await?;
    tx.commit().await?;
    state
        .dispatch(
            audience(&ev),
            Event::EventDelete {
                guild_id: g,
                event_id: id,
            },
        )
        .await;
    Ok(no_content())
}

async fn set_interest(
    state: &AppState,
    auth: &Auth,
    g: GuildId,
    id: EventId,
    interested: bool,
) -> ApiResult<StatusCode> {
    state.perms.guild(auth.user_id, g).await?;
    let ev = visible_event(state, auth.user_id, g, id).await?;
    if interested && !matches!(ev.status, EventStatus::Scheduled | EventStatus::Active) {
        return Err(ApiError::bad_request("event has ended"));
    }
    state.ratelimit.enforce(
        &format!("event-rsvp:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let changed = if interested {
        sqlx::query(
            "INSERT INTO event_interests (event_id, user_id) VALUES ($1,$2) ON CONFLICT DO NOTHING",
        )
    } else {
        sqlx::query("DELETE FROM event_interests WHERE event_id = $1 AND user_id = $2")
    }
    .bind(id.0)
    .bind(auth.user_id.0)
    .execute(&state.db)
    .await?
    .rows_affected()
        > 0;
    if changed {
        // New interested count for everyone; the actor's own sessions see
        // their new RSVP state.
        let ev = load_event(state, g, id, auth.user_id).await?;
        broadcast(state, ev, false).await;
    }
    Ok(no_content())
}

async fn add_interest(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, EventId)>,
) -> ApiResult<StatusCode> {
    set_interest(&state, &auth, g, id, true).await
}

async fn remove_interest(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, EventId)>,
) -> ApiResult<StatusCode> {
    set_interest(&state, &auth, g, id, false).await
}

/// Advance event statuses whose times have passed; returns how many changed.
pub async fn run_transitions(state: &AppState) -> anyhow::Result<usize> {
    let started: Vec<(uuid::Uuid, uuid::Uuid)> = sqlx::query_as(
        "UPDATE scheduled_events SET status = 'active'
         WHERE status = 'scheduled' AND start_at <= now() AND (end_at IS NULL OR end_at > now())
         RETURNING id, guild_id",
    )
    .fetch_all(&state.db)
    .await?;
    // Events without an end time close a day after they started.
    let ended: Vec<(uuid::Uuid, uuid::Uuid)> = sqlx::query_as(
        "UPDATE scheduled_events SET status = 'completed'
         WHERE status IN ('scheduled', 'active')
           AND ((end_at IS NOT NULL AND end_at <= now()) OR (end_at IS NULL AND start_at <= now() - interval '24 hours'))
         RETURNING id, guild_id",
    )
    .fetch_all(&state.db)
    .await?;
    let n = started.len() + ended.len();
    for (id, g) in started.into_iter().chain(ended) {
        if let Ok(ev) = load_event(state, GuildId(g), EventId(id), UserId::NIL).await {
            broadcast(state, ev, false).await;
        }
    }
    Ok(n)
}

/// Background worker hook (called once at startup).
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tick.tick().await;
            if let Err(e) = run_transitions(&state).await {
                tracing::warn!(?e, "event status worker failed");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions() {
        use EventStatus::*;
        assert!(transition_ok(Scheduled, Active));
        assert!(transition_ok(Scheduled, Cancelled));
        assert!(transition_ok(Active, Completed));
        assert!(transition_ok(Active, Active));
        assert!(!transition_ok(Completed, Active));
        assert!(!transition_ok(Cancelled, Scheduled));
        assert!(!transition_ok(Active, Scheduled));
    }
}
