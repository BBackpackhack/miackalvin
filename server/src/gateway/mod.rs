//! Realtime gateway: WebSocket connection handling ([`socket`]) and the
//! in-memory session/presence registry ([`registry`]) that [`crate::bus`]
//! dispatches through.

pub mod ready;
pub mod registry;
pub mod socket;

pub use socket::gateway_handler;
