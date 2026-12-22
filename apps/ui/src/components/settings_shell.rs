//! Phone layout shared by every full-screen settings view (user settings,
//! server settings, channel settings, instance admin): on narrow screens the
//! section list is a menu of its own, and each section opens as a page with
//! a back button. Desktop is unchanged (the bars are hidden by CSS).
//!
//! A view adds `class:show-menu`, puts [`SettingsMenuBar`] at the top of
//! `.settings-nav`, [`SettingsPageBar`] before `.settings-content`, and
//! `on:click=nav_click(show_menu)` on its `<nav>`.

use super::{IconButton, IconName};
use crate::t;
use leptos::prelude::*;

/// Whether the phone layout should open on the menu.
pub fn start_on_menu(explicit_section: bool) -> RwSignal<bool> {
    RwSignal::new(crate::platform::is_narrow() && !explicit_section)
}

/// Tapping a section in the nav opens its page (phones). Buttons marked
/// `data-keep-menu` (e.g. "Delete channel", which opens a dialog) don't.
pub fn nav_click(show_menu: RwSignal<bool>) -> impl Fn(web_sys::MouseEvent) + Copy {
    move |ev: web_sys::MouseEvent| {
        let hit = ev
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
            .and_then(|e| e.closest("button").ok().flatten());
        if let Some(b) = hit
            && !b.has_attribute("data-keep-menu")
        {
            show_menu.set(false);
            // Each page starts at the top.
            if let Some(c) = b
                .closest(".settings")
                .ok()
                .flatten()
                .and_then(|s| s.query_selector(".settings-content").ok().flatten())
            {
                c.set_scroll_top(0);
            }
        }
    }
}

/// Root class for a settings view.
pub fn settings_class(base: &'static str, show_menu: RwSignal<bool>) -> impl Fn() -> String {
    move || {
        if show_menu.get() {
            format!("{base} show-menu")
        } else {
            base.to_string()
        }
    }
}

/// Title + close, at the top of the menu (phones only).
#[component]
pub fn SettingsMenuBar(
    #[prop(into)] title: Signal<String>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    view! {
        <div class="settings-mobile-bar">
            <h2 class="grow">{move || title.get()}</h2>
            <IconButton icon=IconName::X label=t!("settings.close") no_tooltip=true on_click=move |_| on_close.run(())/>
        </div>
    }
}

/// Back + section title + close, above a section's page (phones only).
#[component]
pub fn SettingsPageBar(
    show_menu: RwSignal<bool>,
    #[prop(into)] title: Signal<String>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    view! {
        <div class="settings-mobile-bar settings-page-bar">
            <IconButton icon=IconName::ChevronLeft label=t!("common.back") no_tooltip=true on_click=move |_| show_menu.set(true)/>
            <h2 class="grow">{move || title.get()}</h2>
            <IconButton icon=IconName::X label=t!("settings.close") no_tooltip=true on_click=move |_| on_close.run(())/>
        </div>
    }
}
