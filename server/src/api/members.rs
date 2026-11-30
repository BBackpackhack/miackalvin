//! TODO(core): member list / member management routes.

use crate::gateway::registry::GatewaySession;
use crate::state::AppState;
use axum::Router;
use miackalvin_proto::gateway::Subscribe;
use miackalvin_proto::*;
use std::sync::Arc;

pub fn router() -> Router<AppState> {
    Router::new()
}

/// Gateway `Subscribe` op: send MEMBERS_CHUNK for the guild when `members`.
pub async fn handle_subscribe(
    _state: &AppState,
    _sess: &Arc<GatewaySession>,
    _user: UserId,
    _sub: Subscribe,
) -> anyhow::Result<()> {
    Ok(())
}

/// Gateway `RequestMembers` op.
pub async fn handle_request_members(
    _state: &AppState,
    _sess: &Arc<GatewaySession>,
    _user: UserId,
    _guild: GuildId,
    _users: Vec<UserId>,
) -> anyhow::Result<()> {
    Ok(())
}
