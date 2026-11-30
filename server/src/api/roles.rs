//! Roles: CRUD, ordering and assignment, with hierarchy enforcement via
//! `permissions::can_manage_role`.

use super::{Json, Path, no_content};
use crate::api::channels::{online_visibility, sync_visibility, users_visibility};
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
use miackalvin_proto::permissions::can_manage_role;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            r::GUILD_ROLES,
            get(list_roles).post(create_role).patch(reorder_roles),
        )
        .route(r::GUILD_ROLE, patch(update_role).delete(delete_role))
        .route(
            r::GUILD_MEMBER_ROLE,
            put(add_member_role).delete(remove_member_role),
        )
}

/// Owner / admin, or holds every bit in `perms`.
pub(crate) fn can_grant(access: &GuildAccess, perms: Permissions) -> ApiResult<()> {
    if access.is_owner()
        || access.perms.contains(Permissions::ADMINISTRATOR)
        || access.perms.contains(perms)
    {
        Ok(())
    } else {
        Err(ApiError::missing(perms - access.perms))
    }
}

/// Hierarchy check for acting on a role at `position` carrying `perms`.
pub(crate) fn require_manageable(
    access: &GuildAccess,
    position: i32,
    perms: Permissions,
) -> ApiResult<()> {
    if can_manage_role(&access.ctx(), position, perms) {
        Ok(())
    } else if !access.perms.contains(Permissions::MANAGE_ROLES) && !access.is_owner() {
        Err(ApiError::missing(Permissions::MANAGE_ROLES))
    } else if position >= access.highest_position() {
        Err(ApiError::forbidden(
            "that role is at or above your highest role",
        ))
    } else {
        Err(ApiError::missing(perms - access.perms))
    }
}

fn validate_role(v: &mut Validator, name: Option<&str>, unicode_emoji: Option<&str>) {
    if let Some(n) = name {
        v.check("name", validate::display_text(n, 1, limits::ROLE_NAME_MAX));
        if n.trim() == "@everyone" {
            v.fail("name", "reserved name");
        }
    }
    if let Some(e) = unicode_emoji {
        v.check("unicode_emoji", validate::display_text(e, 1, 16));
    }
}

async fn list_roles(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Role>>> {
    state.perms.guild(auth.user_id, g).await?;
    Ok(axum::Json(db::load_roles(&state.db, g).await?))
}

async fn create_role(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<CreateRoleRequest>,
) -> ApiResult<axum::Json<Role>> {
    let access = state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_ROLES)
        .await?;
    state
        .ratelimit
        .enforce(&format!("role:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let mut v = Validator::new();
    validate_role(&mut v, Some(&req.name), req.unicode_emoji.as_deref());
    v.finish()?;
    let perms = req.permissions.unwrap_or_else(Permissions::empty);
    can_grant(&access, perms)?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM roles WHERE guild_id = $1")
        .bind(g.0)
        .fetch_one(&state.db)
        .await?;
    if count as usize >= limits::MAX_ROLES_PER_GUILD {
        return Err(ApiError::forbidden("this guild has too many roles"));
    }
    let icon = match &req.icon {
        Some(reference) => Some(
            crate::media::resolve_image_ref(
                &state,
                auth.user_id,
                reference,
                &[UploadKind::RoleIcon],
            )
            .await?
            .0,
        ),
        None => None,
    };
    let id = RoleId::new();
    let mut tx = state.db.begin().await?;
    // New roles go to the bottom of the hierarchy (just above @everyone).
    let shifted: Vec<uuid::Uuid> = sqlx::query_scalar(
        "UPDATE roles SET position = position + 1 WHERE guild_id = $1 AND id <> $1 AND position >= 1 RETURNING id",
    )
    .bind(g.0)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO roles (id, guild_id, name, color, icon_key, unicode_emoji, position, permissions, hoist, mentionable, self_assignable)
         VALUES ($1,$2,$3,$4,$5,$6,1,$7,$8,$9,$10)",
    )
    .bind(id.0)
    .bind(g.0)
    .bind(req.name.trim())
    .bind(req.color.map(|c| serde_json::to_value(c).unwrap_or_default()))
    .bind(icon)
    .bind(req.unicode_emoji.as_deref().map(str::trim))
    .bind(perms.bits() as i64)
    .bind(req.hoist)
    .bind(req.mentionable)
    .bind(req.self_assignable)
    .execute(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::RoleCreate,
        Some(id.to_string()),
        serde_json::json!({ "name": { "old": null, "new": req.name.trim() }, "permissions": { "old": null, "new": perms } }),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(g);
    let roles = db::load_roles(&state.db, g).await?;
    let role = roles
        .iter()
        .find(|r| r.id == id)
        .cloned()
        .ok_or_else(ApiError::internal)?;
    state
        .dispatch(Target::Guild(g), Event::RoleCreate(role.clone()))
        .await;
    for r in roles.into_iter().filter(|r| shifted.contains(&r.id.0)) {
        state.dispatch(Target::Guild(g), Event::RoleUpdate(r)).await;
    }
    Ok(axum::Json(role))
}

async fn reorder_roles(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(updates): Json<Vec<PositionUpdate<RoleId>>>,
) -> ApiResult<axum::Json<Vec<Role>>> {
    let access = state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_ROLES)
        .await?;
    if updates.len() > limits::MAX_ROLES_PER_GUILD {
        return Err(ApiError::bad_request("too many updates"));
    }
    let roles = db::load_roles(&state.db, g).await?;
    let top = access.highest_position();
    let owner = access.is_owner();
    for u in &updates {
        let role = roles
            .iter()
            .find(|r| r.id == u.id)
            .ok_or_else(|| ApiError::not_found("role"))?;
        if u.id.is_everyone_of(g) {
            return Err(ApiError::field("id", "@everyone cannot be moved"));
        }
        if u.position < 1 {
            return Err(ApiError::field("position", "must be at least 1"));
        }
        if !owner && (role.position >= top || u.position >= top) {
            return Err(ApiError::forbidden(
                "you can only move roles below your highest role",
            ));
        }
    }
    // Current order bottom → top (excluding @everyone), then splice moved roles in.
    let mut order: Vec<RoleId> = roles
        .iter()
        .filter(|r| !r.id.is_everyone_of(g))
        .map(|r| r.id)
        .collect();
    let mut moves: Vec<&PositionUpdate<RoleId>> = updates.iter().collect();
    moves.sort_by_key(|u| u.position);
    moves.dedup_by_key(|u| u.id);
    order.retain(|id| !moves.iter().any(|u| u.id == *id));
    for u in &moves {
        let idx = (u.position as usize - 1).min(order.len());
        order.insert(idx, u.id);
    }
    let new_pos = |id: RoleId| -> i32 {
        order
            .iter()
            .position(|r| *r == id)
            .map(|i| i as i32 + 1)
            .unwrap_or(0)
    };
    if !owner {
        // Nothing at or above the actor may change position.
        for r in roles.iter().filter(|r| !r.id.is_everyone_of(g)) {
            if r.position >= top && new_pos(r.id) != r.position {
                return Err(ApiError::forbidden(
                    "you can only move roles below your highest role",
                ));
            }
        }
    }
    let mut changed = vec![];
    let mut tx = state.db.begin().await?;
    for r in roles.iter().filter(|r| !r.id.is_everyone_of(g)) {
        let p = new_pos(r.id);
        if p != r.position {
            sqlx::query("UPDATE roles SET position = $2 WHERE id = $1")
                .bind(r.id.0)
                .bind(p)
                .execute(&mut *tx)
                .await?;
            changed.push(r.id);
        }
    }
    if !changed.is_empty() {
        db::audit(
            &mut *tx,
            g,
            Some(auth.user_id),
            AuditAction::RoleUpdate,
            None,
            serde_json::json!({ "positions": updates.iter().map(|u| serde_json::json!({ "id": u.id, "position": u.position })).collect::<Vec<_>>() }),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    state.perms.invalidate_guild(g);
    let roles = db::load_roles(&state.db, g).await?;
    for r in roles.iter().filter(|r| changed.contains(&r.id)) {
        state
            .dispatch(Target::Guild(g), Event::RoleUpdate(r.clone()))
            .await;
    }
    Ok(axum::Json(roles))
}

async fn update_role(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, rid)): Path<(GuildId, RoleId)>,
    Json(req): Json<UpdateRoleRequest>,
) -> ApiResult<axum::Json<Role>> {
    let access = state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_ROLES)
        .await?;
    let role = db::load_role(&state.db, g, rid)
        .await?
        .ok_or_else(|| ApiError::not_found("role"))?;
    require_manageable(&access, role.position, Permissions::empty())?;
    state
        .ratelimit
        .enforce(&format!("role:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let everyone = rid.is_everyone_of(g);
    let mut v = Validator::new();
    if everyone
        && (req.name.is_some()
            || !req.color.is_keep()
            || req.hoist.is_some()
            || req.mentionable.is_some()
            || !req.icon.is_keep()
            || !req.unicode_emoji.is_keep()
            || req.self_assignable.is_some())
    {
        v.fail(
            "permissions",
            "only the permissions of @everyone can be changed",
        );
    }
    let emoji = match &req.unicode_emoji {
        Patch::Set(e) => Some(e.as_str()),
        _ => None,
    };
    validate_role(&mut v, req.name.as_deref(), emoji);
    v.finish()?;
    if let Some(p) = req.permissions {
        // Can't grant or revoke bits you don't hold yourself.
        can_grant(&access, p ^ role.permissions)?;
    }
    let icon = match &req.icon {
        Patch::Set(reference) => Some(Some(
            crate::media::resolve_image_ref(
                &state,
                auth.user_id,
                reference,
                &[UploadKind::RoleIcon],
            )
            .await?
            .0,
        )),
        Patch::Clear => Some(None),
        Patch::Keep => None,
    };
    let perms_changed = req.permissions.is_some_and(|p| p != role.permissions);
    let before = if perms_changed {
        online_visibility(&state, g, None).await
    } else {
        Default::default()
    };
    let id = rid.0;
    let mut tx = state.db.begin().await?;
    macro_rules! set {
        ($col:literal, $val:expr) => {
            sqlx::query(concat!("UPDATE roles SET ", $col, " = $2 WHERE id = $1"))
                .bind(id)
                .bind($val)
                .execute(&mut *tx)
                .await?
        };
    }
    if let Some(n) = &req.name {
        set!("name", n.trim());
    }
    match &req.color {
        Patch::Set(c) => {
            set!("color", Some(serde_json::to_value(c).unwrap_or_default()));
        }
        Patch::Clear => {
            set!("color", None::<serde_json::Value>);
        }
        Patch::Keep => {}
    }
    if let Some(p) = req.permissions {
        set!("permissions", p.bits() as i64);
    }
    if let Some(h) = req.hoist {
        set!("hoist", h);
    }
    if let Some(m) = req.mentionable {
        set!("mentionable", m);
    }
    if let Some(i) = icon {
        set!("icon_key", i);
    }
    match &req.unicode_emoji {
        Patch::Set(e) => {
            set!("unicode_emoji", Some(e.trim()));
        }
        Patch::Clear => {
            set!("unicode_emoji", None::<String>);
        }
        Patch::Keep => {}
    }
    if let Some(s) = req.self_assignable {
        set!("self_assignable", s);
    }
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::RoleUpdate,
        Some(rid.to_string()),
        db::audit_changes(&role, &req),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(g);
    let updated = db::load_role(&state.db, g, rid)
        .await?
        .ok_or_else(ApiError::internal)?;
    state
        .dispatch(Target::Guild(g), Event::RoleUpdate(updated.clone()))
        .await;
    if perms_changed {
        sync_visibility(&state, g, before, None, None).await;
    }
    Ok(axum::Json(updated))
}

async fn delete_role(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, rid)): Path<(GuildId, RoleId)>,
) -> ApiResult<StatusCode> {
    let access = state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_ROLES)
        .await?;
    if rid.is_everyone_of(g) {
        return Err(ApiError::bad_request("@everyone cannot be deleted"));
    }
    let role = db::load_role(&state.db, g, rid)
        .await?
        .ok_or_else(|| ApiError::not_found("role"))?;
    if role.managed {
        return Err(ApiError::forbidden(
            "managed roles are removed with their integration",
        ));
    }
    require_manageable(&access, role.position, Permissions::empty())?;
    let holders: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT user_id FROM member_roles WHERE guild_id = $1 AND role_id = $2")
            .bind(g.0)
            .bind(rid.0)
            .fetch_all(&state.db)
            .await?;
    let before = online_visibility(&state, g, None).await;
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "DELETE FROM permission_overwrites WHERE target_kind = 'role' AND target_id = $1
           AND channel_id IN (SELECT id FROM channels WHERE guild_id = $2)",
    )
    .bind(rid.0)
    .bind(g.0)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM roles WHERE id = $1 AND guild_id = $2")
        .bind(rid.0)
        .bind(g.0)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::RoleDelete,
        Some(rid.to_string()),
        serde_json::json!({ "name": { "old": role.name, "new": null } }),
        None,
    )
    .await?;
    tx.commit().await?;
    for u in holders {
        state.perms.invalidate_member(g, UserId(u));
    }
    state.perms.invalidate_guild(g);
    state
        .dispatch(
            Target::Guild(g),
            Event::RoleDelete {
                guild_id: g,
                role_id: rid,
            },
        )
        .await;
    sync_visibility(&state, g, before, None, None).await;
    Ok(no_content())
}

async fn member_role_checks(
    state: &AppState,
    auth: &Auth,
    g: GuildId,
    user: UserId,
    rid: RoleId,
) -> ApiResult<Role> {
    let access = state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_ROLES)
        .await?;
    if rid.is_everyone_of(g) {
        return Err(ApiError::bad_request("everyone has @everyone"));
    }
    let role = db::load_role(&state.db, g, rid)
        .await?
        .ok_or_else(|| ApiError::not_found("role"))?;
    if role.managed {
        return Err(ApiError::forbidden("managed roles cannot be assigned"));
    }
    require_manageable(&access, role.position, role.permissions)?;
    state
        .perms
        .member(g, user)
        .await?
        .ok_or_else(|| ApiError::not_found("member"))?;
    Ok(role)
}

/// Add or remove one role and broadcast (shared with member PATCH semantics).
async fn change_member_role(
    state: &AppState,
    auth: &Auth,
    g: GuildId,
    user: UserId,
    rid: RoleId,
    add: bool,
) -> ApiResult<()> {
    member_role_checks(state, auth, g, user, rid).await?;
    let before = users_visibility(state, g, &[user], None).await;
    let mut tx = state.db.begin().await?;
    let n = if add {
        sqlx::query(
            "INSERT INTO member_roles (guild_id, user_id, role_id) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
        )
        .bind(g.0)
        .bind(user.0)
        .bind(rid.0)
        .execute(&mut *tx)
        .await?
        .rows_affected()
    } else {
        sqlx::query(
            "DELETE FROM member_roles WHERE guild_id = $1 AND user_id = $2 AND role_id = $3",
        )
        .bind(g.0)
        .bind(user.0)
        .bind(rid.0)
        .execute(&mut *tx)
        .await?
        .rows_affected()
    };
    if n == 0 {
        return Ok(());
    }
    let key = if add { "$add" } else { "$remove" };
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::MemberRoleUpdate,
        Some(user.to_string()),
        serde_json::json!({ key: [rid] }),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_member(g, user);
    if let Some(m) = db::load_member(&state.db, g, user).await? {
        state
            .dispatch(Target::Guild(g), Event::MemberUpdate(m))
            .await;
    }
    sync_visibility(state, g, before, None, None).await;
    Ok(())
}

async fn add_member_role(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, user, rid)): Path<(GuildId, UserId, RoleId)>,
) -> ApiResult<StatusCode> {
    change_member_role(&state, &auth, g, user, rid, true).await?;
    Ok(no_content())
}

async fn remove_member_role(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, user, rid)): Path<(GuildId, UserId, RoleId)>,
) -> ApiResult<StatusCode> {
    change_member_role(&state, &auth, g, user, rid, false).await?;
    Ok(no_content())
}
