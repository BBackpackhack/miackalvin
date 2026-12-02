//! # miackalvin-client-core
//!
//! Platform-agnostic Miackalvin client logic, shared by the Leptos web UI,
//! the Tauri desktop shell and headless tools/tests. Compiles natively
//! (reqwest + tokio-tungstenite + tokio) and for `wasm32-unknown-unknown`
//! (fetch / XHR / WebSocket via `web-sys`, timers via `gloo-timers`).
//!
//! Building blocks:
//! * [`http::Http`] — typed REST client with one method per route.
//! * [`gateway`] — reconnecting, resuming gateway connection.
//! * [`store::Store`] / [`store::SharedStore`] — normalised state with
//!   per-slice versions and change subscriptions.
//! * [`Client`] — one signed-in session tying the above together.
//! * [`accounts::Accounts`] — multi-instance account list + token storage.
//! * [`e2ee::E2ee`] — encryption seam; [`e2ee::E2eeManager`] is the MLS implementation.

pub mod accounts;
mod client;
pub mod e2ee;
pub mod error;
pub mod gateway;
pub mod http;
pub mod mentions;
pub mod pkce;
pub mod platform;
pub mod storage;
pub mod store;
#[cfg(target_arch = "wasm32")]
pub mod tauri;

pub use client::{Client, ClientConfig, Draft, HookGuard, PAGE_SIZE, new_nonce};
pub use error::{ClientError, Result};
pub use gateway::{ConnectionState, GatewayHandle, GatewayStats};
pub use http::{Credentials, Http, UploadData, UploadFile, normalize_base_url};
pub use miackalvin_proto as proto;
pub use store::{Changes, SharedStore, Slices, Store};
