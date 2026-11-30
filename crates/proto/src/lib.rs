//! # miackalvin-proto
//!
//! The single source of truth for everything that crosses the wire between a
//! Miackalvin client and server: identifiers, data models, REST request and
//! response bodies, the realtime gateway protocol, the permission system and
//! input validation limits.
//!
//! This crate is deliberately free of I/O so it compiles for native targets and
//! `wasm32-unknown-unknown` alike, and both sides of the connection share the
//! exact same logic (notably [`permissions::compute_channel_permissions`]).

pub mod bytes;
pub mod error;
pub mod gateway;
pub mod ids;
pub mod ids_time;
pub mod limits;
pub mod models;
pub mod permissions;
pub mod rest;
pub mod routes;
pub mod theme;
pub mod validate;

pub use error::{ApiErrorBody, ErrorCode};
pub use ids::*;
pub use permissions::Permissions;

/// Version of the gateway + REST protocol. Bump on breaking changes.
pub const PROTOCOL_VERSION: u32 = 1;

/// Product name shown in UIs and user agents.
pub const PRODUCT_NAME: &str = "Miackalvin";
