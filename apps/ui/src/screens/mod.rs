//! Screens. Add a new screen as a module here and mount it from
//! [`shell::Shell`] (main area), [`modals::OverlayHost`] (dialogs) or
//! [`settings`] (settings sections).

pub mod auth;
pub mod chat;
pub mod modals;
pub mod settings;
pub mod shell;
// ── admin workstream ──
pub mod admin;
pub mod channel_settings;
pub mod guild_settings;

pub use shell::channel_icon as sidebar_icon;
