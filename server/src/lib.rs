//! Miackalvin server library. `main.rs` is a thin wrapper so integration tests
//! can spin up a full server in-process via [`app::build`].

pub mod api;
pub mod app;
pub mod auth;
pub mod bus;
pub mod config;
pub mod db;
pub mod error;
pub mod gateway;
pub mod media;
pub mod perms;
pub mod ratelimit;
pub mod state;
pub mod util;
pub mod voice;

pub use error::{ApiError, ApiResult};
pub use state::AppState;
