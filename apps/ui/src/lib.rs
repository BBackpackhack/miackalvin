//! # miackalvin-ui
//!
//! Leptos 0.8 client-side-rendered UI, built to wasm with `trunk` and served
//! by the instance (also embedded in the Tauri desktop shell).
//!
//! Module map:
//! * [`app`] — root component: boot, sessions, appearance, global shortcuts
//! * [`state`] — reactive app state bridging the client-core store to signals
//! * [`components`] — the design system (buttons, inputs, modal, toasts…)
//! * [`screens`] — auth, shell (rail/sidebar/chat/members/home), modals, settings
//! * [`theme`] — theming engine, built-in themes, colour maths
//! * [`render`] — message content rendering (swap point for `miackalvin-markdown`)
//! * [`effects`] — profile effect renderers
//! * [`voice`] — voice facade the media engine plugs into
//! * [`logic`] — pure, unit-tested helpers (grouping, dates, fuzzy, mentions…)
//! * [`i18n`] — string tables and the `t!` macro
//! * [`platform`] — DOM / desktop-shell helpers
//! * [`webauthn`] — passkey ceremonies (`navigator.credentials`)

pub mod app;
pub mod components;
pub mod effects;
pub mod i18n;
pub mod logic;
pub mod platform;
pub mod render;
pub mod screens;
pub mod state;
pub mod theme;
pub mod voice;
pub mod webauthn;

/// Mount the app into `<body>` (wasm entry point).
pub fn start() {
    #[cfg(target_arch = "wasm32")]
    {
        std::panic::set_hook(Box::new(|info| {
            web_sys::console::error_1(&format!("Miackalvin panicked: {info}").into());
        }));
        if let Some(splash) = platform::document().and_then(|d| d.get_element_by_id("boot")) {
            splash.remove();
        }
    }
    leptos::mount::mount_to_body(app::App);
}
