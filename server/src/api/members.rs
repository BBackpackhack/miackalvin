//! Member list, member management (nickname / roles / timeout / kick), the
//! per-guild self profile, and the gateway member-list ops.

use super::{Json, Path, Query, no_content};
use crate::api::channels::{sync_visibility, users_visibility};
use crate::api::roles::require_manageable;
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::gateway::registry::GatewaySession;
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch};
use miackalvin_proto::gateway::{Event, Subscribe};
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::can_act_on;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use std::sync::Arc;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::GUILD_MEMBERS, get(list_members))
        .route(r::GUILD_MEMBER_ME, patch(update_self))
        .route(
            r::GUILD_MEMBER,
            get(get_member).patch(update_member).delete(kick_member),
        )
}

const MEMBERS_CHUNK: i64 = 1000;
const REQUEST_MEMBERS_MAX: usize = 100;

/// Parse an optional JSON body (empty body → `T::default()`), for DELETE /
/// PUT routes whose body is optional.
pub(crate) fn opt_body<T: serde::de::DeserializeOwned + Default>(body: &[u8]) -> ApiResult<T> {
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|e| ApiError::bad_request(format!("invalid body: {e}")))
}

/// Remove `user` from `guild` (leave / kick / ban): drops membership and thread
/// memberships, disconnects voice, and broadcasts MEMBER_REMOVE + GUILD_DELETE.
/// Returns false if they weren't a member.
pub async fn remove_member(state: &AppState, guild: GuildId, user: UserId) -> ApiResult<bool> {
    disconnect_voice_in(state, guild, user).await;
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "DELETE FROM thread_members WHERE user_id = $1 AND channel_id IN (SELECT id FROM channels WHERE guild_id = $2)",
    )
    .bind(user.0)
    .bind(guild.0)
    .execute(&mut *tx)
    .await?;
    let n = sqlx::query("DELETE FROM members WHERE guild_id = $1 AND user_id = $2")
        .bind(guild.0)
        .bind(user.0)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    state.perms.invalidate_member(guild, user);
    if n == 0 {
        return Ok(false);
    }
    state
        .dispatch(
            Target::Guild(guild),
            Event::MemberRemove {
                guild_id: guild,
                user_id: user,
            },
        )
        .await;
    state.registry.leave_guild(user, guild);
    state
        .dispatch(
            Target::User(user),
            Event::GuildDelete {
                guild_id: guild,
                unavailable: false,
            },
        )
        .await;
    Ok(true)
}

/// Disconnect `user` from voice if they're connected in `guild`.
pub(crate) async fn disconnect_voice_in(state: &AppState, guild: GuildId, user: UserId) {
    if state
        .voice
        .user_voice_state(user)
        .is_some_and(|v| v.guild_id == Some(guild) && v.channel_id.is_some())
        && let Err(e) = state
            .voice
            .moderate(state, guild, user, None, None, Some(None), None)
            .await
    {
        tracing::warn!(?e, "voice disconnect failed");
    }
}

async fn list_members(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Query(q): Query<MembersQuery>,
) -> ApiResult<axum::Json<Vec<Member>>> {
    state.perms.guild(auth.user_id, g).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 1000) as i64;
    let after = q.after.map(|u| u.0).unwrap_or(uuid::Uuid::nil());
    let pattern = q
        .query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("{}%", db::escape_like(&s.to_lowercase())));
    let sql = format!(
        "{} WHERE m.guild_id = $1 AND m.user_id > $2
           AND ($3::text IS NULL OR lower(u.username) LIKE $3 ESCAPE '\\'
                OR lower(COALESCE(m.nickname, '')) LIKE $3 ESCAPE '\\'
                OR lower(COALESCE(u.display_name, '')) LIKE $3 ESCAPE '\\')
         ORDER BY m.user_id LIMIT $4",
        db::member_select()
    );
    let rows = sqlx::query(&sql)
        .bind(g.0)
        .bind(after)
        .bind(pattern)
        .bind(limit)
        .fetch_all(&state.db)
        .await?;
    Ok(axum::Json(
        rows.iter()
            .map(db::member_from_row)
            .collect::<sqlx::Result<Vec<_>>>()?,
    ))
}

async fn get_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, user)): Path<(GuildId, UserId)>,
) -> ApiResult<axum::Json<Member>> {
    state.perms.guild(auth.user_id, g).await?;
    Ok(axum::Json(
        db::load_member(&state.db, g, user)
            .await?
            .ok_or_else(|| ApiError::not_found("member"))?,
    ))
}

async fn update_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, target)): Path<(GuildId, UserId)>,
    Json(req): Json<UpdateMemberRequest>,
) -> ApiResult<axum::Json<Member>> {
    let actor = state.perms.guild(auth.user_id, g).await?;
    let tgt = state
        .perms
        .guild(target, g)
        .await
        .map_err(|_| ApiError::not_found("member"))?;
    let is_self = target == auth.user_id;
    let outranks = can_act_on(&actor.ctx(), &tgt.ctx());
    state.ratelimit.enforce(
        &format!("member-update:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let current = db::load_member(&state.db, g, target)
        .await?
        .ok_or_else(|| ApiError::not_found("member"))?;

    // nickname
    if !req.nickname.is_keep() {
        if is_self {
            if !actor
                .perms
                .intersects(Permissions::CHANGE_NICKNAME | Permissions::MANAGE_NICKNAMES)
            {
                return Err(ApiError::missing(Permissions::CHANGE_NICKNAME));
            }
        } else {
            actor.require(Permissions::MANAGE_NICKNAMES)?;
            if !outranks {
                return Err(ApiError::forbidden(
                    "you can't change the nickname of someone with an equal or higher role",
                ));
            }
        }
    }
    let mut v = Validator::new();
    if let Patch::Set(n) = &req.nickname {
        v.check(
            "nickname",
            validate::display_text(n, 1, limits::NICKNAME_MAX),
        );
    }
    // roles
    let mut added = vec![];
    let mut removed = vec![];
    if let Some(roles) = &req.roles {
        actor.require(Permissions::MANAGE_ROLES)?;
        let mut wanted: Vec<RoleId> = roles
            .iter()
            .copied()
            .filter(|r| !r.is_everyone_of(g))
            .collect();
        wanted.sort();
        wanted.dedup();
        let guild_roles = db::load_roles(&state.db, g).await?;
        added = wanted
            .iter()
            .copied()
            .filter(|r| !current.roles.contains(r))
            .collect();
        removed = current
            .roles
            .iter()
            .copied()
            .filter(|r| !wanted.contains(r))
            .collect();
        for rid in added.iter().chain(removed.iter()) {
            let role = guild_roles
                .iter()
                .find(|r| r.id == *rid)
                .ok_or_else(|| ApiError::field("roles", "unknown role"))?;
            if role.managed {
                return Err(ApiError::forbidden("managed roles cannot be assigned"));
            }
            require_manageable(&actor, role.position, role.permissions)?;
        }
    }
    // timeout
    if !req.timeout_until.is_keep() {
        actor.require(Permissions::MODERATE_MEMBERS)?;
        if is_self {
            return Err(ApiError::bad_request("you can't time yourself out"));
        }
        if !outranks {
            return Err(ApiError::forbidden(
                "you can't time out someone with an equal or higher role",
            ));
        }
        if tgt.perms.contains(Permissions::ADMINISTRATOR) {
            return Err(ApiError::forbidden("administrators can't be timed out"));
        }
        if let Patch::Set(t) = &req.timeout_until {
            let now = crate::util::now();
            if *t <= now {
                v.fail("timeout_until", "must be in the future");
            } else if *t > now + chrono::Duration::seconds(limits::TIMEOUT_MAX_SECS as i64) {
                v.fail("timeout_until", "at most 28 days");
            }
        }
    }
    v.finish()?;

    let roles_changed = !added.is_empty() || !removed.is_empty();
    let before = if roles_changed {
        users_visibility(&state, g, &[target], None).await
    } else {
        Default::default()
    };
    let reason = crate::util::non_empty(req.reason.clone());
    let mut tx = state.db.begin().await?;
    match &req.nickname {
        Patch::Set(n) => {
            sqlx::query("UPDATE members SET nickname = $3 WHERE guild_id = $1 AND user_id = $2")
                .bind(g.0)
                .bind(target.0)
                .bind(n.trim())
                .execute(&mut *tx)
                .await?;
        }
        Patch::Clear => {
            sqlx::query("UPDATE members SET nickname = NULL WHERE guild_id = $1 AND user_id = $2")
                .bind(g.0)
                .bind(target.0)
                .execute(&mut *tx)
                .await?;
        }
        Patch::Keep => {}
    }
    if !req.nickname.is_keep() && !is_self {
        db::audit(
            &mut *tx,
            g,
            Some(auth.user_id),
            AuditAction::MemberUpdate,
            Some(target.to_string()),
            serde_json::json!({ "nickname": { "old": current.nickname, "new": req.nickname } }),
            reason.clone(),
        )
        .await?;
    }
    if roles_changed {
        sqlx::query(
            "DELETE FROM member_roles WHERE guild_id = $1 AND user_id = $2 AND role_id = ANY($3)",
        )
        .bind(g.0)
        .bind(target.0)
        .bind(removed.iter().map(|r| r.0).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO member_roles (guild_id, user_id, role_id) SELECT $1, $2, unnest($3::uuid[]) ON CONFLICT DO NOTHING",
        )
        .bind(g.0)
        .bind(target.0)
        .bind(added.iter().map(|r| r.0).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
        db::audit(
            &mut *tx,
            g,
            Some(auth.user_id),
            AuditAction::MemberRoleUpdate,
            Some(target.to_string()),
            serde_json::json!({ "$add": added, "$remove": removed }),
            reason.clone(),
        )
        .await?;
    }
    if let Some(t) = req.timeout_until.as_option() {
        sqlx::query("UPDATE members SET timeout_until = $3 WHERE guild_id = $1 AND user_id = $2")
            .bind(g.0)
            .bind(target.0)
            .bind(t.copied())
            .execute(&mut *tx)
            .await?;
        db::audit(
            &mut *tx,
            g,
            Some(auth.user_id),
            AuditAction::MemberTimeout,
            Some(target.to_string()),
            serde_json::json!({ "timeout_until": { "old": current.timeout_until, "new": t } }),
            reason,
        )
        .await?;
    }
    tx.commit().await?;
    state.perms.invalidate_member(g, target);
    if matches!(req.timeout_until, Patch::Set(_)) {
        disconnect_voice_in(&state, g, target).await;
    }
    let member = db::load_member(&state.db, g, target)
        .await?
        .ok_or_else(|| ApiError::not_found("member"))?;
    state
        .dispatch(Target::Guild(g), Event::MemberUpdate(member.clone()))
        .await;
    if roles_changed {
        sync_visibility(&state, g, before, None, None).await;
    }
    Ok(axum::Json(member))
}

async fn kick_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, target)): Path<(GuildId, UserId)>,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    let req: ReasonBody = opt_body(&body)?;
    let actor = state
        .perms
        .require_guild(auth.user_id, g, Permissions::KICK_MEMBERS)
        .await?;
    if target == auth.user_id {
        return Err(ApiError::bad_request(
            "use DELETE /users/@me/guilds/{guild_id} to leave",
        ));
    }
    let tgt = state
        .perms
        .guild(target, g)
        .await
        .map_err(|_| ApiError::not_found("member"))?;
    if !can_act_on(&actor.ctx(), &tgt.ctx()) {
        return Err(ApiError::forbidden(
            "you can't kick someone with an equal or higher role",
        ));
    }
    state
        .ratelimit
        .enforce(&format!("kick:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    if remove_member(&state, g, target).await? {
        db::audit(
            &state.db,
            g,
            Some(auth.user_id),
            AuditAction::MemberKick,
            Some(target.to_string()),
            serde_json::json!({}),
            crate::util::non_empty(req.reason),
        )
        .await?;
    }
    Ok(no_content())
}

async fn update_self(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<UpdateSelfMemberRequest>,
) -> ApiResult<axum::Json<Member>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    state.ratelimit.enforce(
        &format!("member-self:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    if !req.nickname.is_keep()
        && !access
            .perms
            .intersects(Permissions::CHANGE_NICKNAME | Permissions::MANAGE_NICKNAMES)
    {
        return Err(ApiError::missing(Permissions::CHANGE_NICKNAME));
    }
    let mut v = Validator::new();
    if let Patch::Set(n) = &req.nickname {
        v.check(
            "nickname",
            validate::display_text(n, 1, limits::NICKNAME_MAX),
        );
    }
    if let Patch::Set(b) = &req.bio {
        v.check("bio", validate::content_text(b, limits::BIO_MAX));
    }
    v.finish()?;
    let avatar = match &req.avatar {
        Patch::Set(reference) => Some(Some(
            crate::media::resolve_image_ref(&state, auth.user_id, reference, &[UploadKind::Avatar])
                .await?,
        )),
        Patch::Clear => Some(None),
        Patch::Keep => None,
    };
    let banner = match &req.banner {
        Patch::Set(reference) => Some(Some(
            crate::media::resolve_image_ref(&state, auth.user_id, reference, &[UploadKind::Banner])
                .await?
                .0,
        )),
        Patch::Clear => Some(None),
        Patch::Keep => None,
    };
    let (gid, uid) = (g.0, auth.user_id.0);
    let mut tx = state.db.begin().await?;
    macro_rules! set {
        ($col:literal, $val:expr) => {
            sqlx::query(concat!(
                "UPDATE members SET ",
                $col,
                " = $3 WHERE guild_id = $1 AND user_id = $2"
            ))
            .bind(gid)
            .bind(uid)
            .bind($val)
            .execute(&mut *tx)
            .await?
        };
    }
    match &req.nickname {
        Patch::Set(n) => {
            set!("nickname", Some(n.trim()));
        }
        Patch::Clear => {
            set!("nickname", None::<String>);
        }
        Patch::Keep => {}
    }
    if let Some(a) = avatar {
        let animated = a.as_ref().is_some_and(|a| a.1);
        set!("avatar_key", a.map(|a| a.0));
        set!("avatar_animated", animated);
    }
    if let Some(b) = banner {
        set!("banner_key", b);
    }
    match &req.bio {
        Patch::Set(b) => {
            set!("bio", Some(b.as_str()));
        }
        Patch::Clear => {
            set!("bio", None::<String>);
        }
        Patch::Keep => {}
    }
    tx.commit().await?;
    let member = db::load_member(&state.db, g, auth.user_id)
        .await?
        .ok_or_else(|| ApiError::not_found("member"))?;
    state
        .dispatch(Target::Guild(g), Event::MemberUpdate(member.clone()))
        .await;
    Ok(axum::Json(member))
}

fn presences_of(state: &AppState, members: &[Member]) -> Vec<Presence> {
    members
        .iter()
        .map(|m| state.registry.presence(m.user.id))
        .filter(|p| p.status != Status::Offline)
        .collect()
}

/// Gateway `Subscribe` op: send MEMBERS_CHUNK for the guild when `members`.
pub async fn handle_subscribe(
    state: &AppState,
    sess: &Arc<GatewaySession>,
    user: UserId,
    sub: Subscribe,
) -> anyhow::Result<()> {
    if !sub.members {
        return Ok(());
    }
    let g = sub.guild_id;
    let is_member = state
        .perms
        .member(g, user)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .is_some();
    if !is_member {
        return Ok(());
    }
    let sql = format!(
        "{} WHERE m.guild_id = $1 AND m.user_id > $2 ORDER BY m.user_id LIMIT $3",
        db::member_select()
    );
    let mut after = uuid::Uuid::nil();
    loop {
        let rows = sqlx::query(&sql)
            .bind(g.0)
            .bind(after)
            .bind(MEMBERS_CHUNK)
            .fetch_all(&state.db)
            .await?;
        let members = rows
            .iter()
            .map(db::member_from_row)
            .collect::<sqlx::Result<Vec<_>>>()?;
        let done = (members.len() as i64) < MEMBERS_CHUNK;
        if let Some(last) = members.last() {
            after = last.user.id.0;
        }
        let presences = presences_of(state, &members);
        state
            .dispatch(
                Target::GatewaySession(sess.id.clone()),
                Event::MembersChunk {
                    guild_id: g,
                    members,
                    presences,
                },
            )
            .await;
        if done {
            break;
        }
    }
    Ok(())
}

/// Gateway `RequestMembers` op.
pub async fn handle_request_members(
    state: &AppState,
    sess: &Arc<GatewaySession>,
    user: UserId,
    guild: GuildId,
    users: Vec<UserId>,
) -> anyhow::Result<()> {
    let is_member = state
        .perms
        .member(guild, user)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .is_some();
    if !is_member {
        return Ok(());
    }
    let mut ids = users;
    ids.sort();
    ids.dedup();
    ids.truncate(REQUEST_MEMBERS_MAX);
    let members = db::load_members_by_ids(&state.db, guild, &ids).await?;
    let presences = presences_of(state, &members);
    state
        .dispatch(
            Target::GatewaySession(sess.id.clone()),
            Event::MembersChunk {
                guild_id: guild,
                members,
                presences,
            },
        )
        .await;
    Ok(())
}
