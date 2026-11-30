//! Screens. Add a new screen as a module here and mount it from
//! [`shell::Shell`] (main area), [`modals::OverlayHost`] (dialogs) or
//! [`settings`] (settings sections).

pub mod auth;
pub mod chat;
// community & navigation features (search, threads, forums, events, …)
pub mod community;
pub mod modals;
pub mod settings;
pub mod shell;

pub use shell::channel_icon as sidebar_icon;
