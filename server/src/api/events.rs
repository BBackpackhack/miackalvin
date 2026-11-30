//! TODO(features): scheduled events routes.

use crate::state::AppState;
use axum::Router;
use miackalvin_proto::models::*;
use miackalvin_proto::*;

pub fn router() -> Router<AppState> {
    Router::new()
}

/// Upcoming / active events for GUILD_CREATE (with `me_interested` for `user`).
pub async fn load_upcoming(
    _db: &sqlx::PgPool,
    _guild: GuildId,
    _user: UserId,
) -> sqlx::Result<Vec<ScheduledEvent>> {
    Ok(vec![])
}

/// Background worker hook (called once at startup).
pub fn spawn(_state: AppState) {}
