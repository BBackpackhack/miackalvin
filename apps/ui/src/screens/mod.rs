//! Screens. Add a new screen as a module here and mount it from
//! [`shell::Shell`] (main area), [`modals::OverlayHost`] (dialogs) or
//! [`settings`] (settings sections).

pub mod auth;
pub mod chat;
pub mod e2ee;
// community & navigation features (search, threads, forums, events, …)
pub mod community;
pub mod modals;
// composer workstream: emoji / sticker / GIF pickers.
pub mod pickers;
pub mod settings;
pub mod shell;
// voice: call view, voice panel, soundboard, stage, participant menus
pub mod voice;
// ── admin workstream ──
pub mod admin;
pub mod channel_settings;
pub mod guild_settings;
// desktop auto-updates: update pill + Settings → Updates
pub mod update;

pub use shell::channel_icon as sidebar_icon;
// desktop sign-in through the system browser
pub mod desktop_login;
