//! TODO: implemented by the owning workstream (see api/mod.rs).

use crate::state::AppState;
use axum::Router;

pub fn router() -> Router<AppState> {
    Router::new()
}

/// `/media/{*key}` serving.
pub fn media_router() -> Router<AppState> {
    Router::new()
}

/// Background worker hook (called once at startup).
pub fn spawn(_state: AppState) {}
