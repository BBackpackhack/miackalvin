//! TODO(features): automod rule CRUD + enforcement.

use crate::error::ApiResult;
use crate::perms::ChannelAccess;
use crate::state::AppState;
use axum::Router;
use miackalvin_proto::*;

pub fn router() -> Router<AppState> {
    Router::new()
}

/// Called by message create/edit before persisting. Returns `AutomodBlocked`
/// to reject; may also apply side effects (alerts, timeouts).
pub async fn check_message(
    _state: &AppState,
    _access: &ChannelAccess,
    _author: UserId,
    _content: &str,
) -> ApiResult<()> {
    Ok(())
}
