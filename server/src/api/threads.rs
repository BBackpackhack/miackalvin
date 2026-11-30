//! TODO: implemented by the owning workstream (see api/mod.rs).

use crate::state::AppState;
use axum::Router;

pub fn router() -> Router<AppState> {
    Router::new()
}
