//! Full-screen user settings.

mod account;
mod appearance;
mod other;
mod passkeys;
mod privacy;
mod profile;
// voice: Voice & Video settings
mod voice;

use crate::app::sign_out;
use crate::components::*;
use crate::state::{SettingsSection, use_app};
use crate::t;
use leptos::prelude::*;

const USER_SECTIONS: &[(SettingsSection, &str, IconName)] = &[
    (SettingsSection::Account, "settings.account", IconName::User),
    (
        SettingsSection::Profile,
        "settings.profile",
        IconName::Pencil,
    ),
    (
        SettingsSection::Privacy,
        "settings.privacy",
        IconName::Shield,
    ),
    // ── admin workstream: bot developer portal ──
    (
        SettingsSection::Applications,
        "admin.apps",
        IconName::Server,
    ),
];

const APP_SECTIONS: &[(SettingsSection, &str, IconName)] = &[
    (
        SettingsSection::Appearance,
        "settings.appearance",
        IconName::Palette,
    ),
    (
        SettingsSection::Accessibility,
        "settings.accessibility",
        IconName::Accessibility,
    ),
    (SettingsSection::Voice, "settings.voice", IconName::Mic),
    (
        SettingsSection::Notifications,
        "settings.notifications",
        IconName::Bell,
    ),
    (
        SettingsSection::Keybinds,
        "settings.keybinds",
        IconName::Keyboard,
    ),
    (
        SettingsSection::Language,
        "settings.language",
        IconName::Globe,
    ),
    // desktop app only (filtered below)
    (
        SettingsSection::Updates,
        "settings.updates",
        IconName::Download,
    ),
];

#[component]
pub fn SettingsView() -> impl IntoView {
    let ctx = use_app();
    let section = move || ctx.ui.settings.get().unwrap_or(SettingsSection::Account);
    // Phones: a menu first, then each section as its own page with a back
    // button. Opened at a specific section (e.g. from a banner): go straight there.
    let show_menu = crate::components::settings_shell::start_on_menu(
        ctx.ui.settings.get_untracked() != Some(SettingsSection::Account),
    );
    let nav_button = move |(s, key, icon): (SettingsSection, &'static str, IconName)| {
        view! {
            <button
                aria-current=move || (section() == s && !show_menu.get()).then_some("page")
                on:click=move |_| ctx.ui.settings.set(Some(s))
            >
                <Icon name=icon class="icon-sm"/>
                {crate::i18n::tr(key)}
            </button>
        }
    };
    let section_title = move || {
        let s = section();
        USER_SECTIONS
            .iter()
            .chain(APP_SECTIONS.iter())
            .find(|(x, _, _)| *x == s)
            .map(|(_, k, _)| crate::i18n::tr(k))
            .unwrap_or_default()
    };
    let node = NodeRef::<leptos::html::Div>::new();
    view! {
        <div
            class=crate::components::settings_shell::settings_class("settings user-settings", show_menu)
            role="dialog"
            aria-modal="true"
            aria-label=t!("settings.title")
            node_ref=node
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if let Some(el) = node.get() {
                    crate::components::modal::trap_tab(&el.into(), &ev);
                }
            }
        >
            <div class="settings-nav">
                <SettingsMenuBar title=t!("settings.title").to_string() on_close=move |_| ctx.ui.settings.set(None)/>
                <nav aria-label=t!("settings.title") on:click=crate::components::settings_shell::nav_click(show_menu)>
                    <h4>{t!("settings.user")}</h4>
                    {USER_SECTIONS.iter().copied().map(nav_button).collect_view()}
                    <h4>{t!("settings.app")}</h4>
                    {APP_SECTIONS
                        .iter()
                        .copied()
                        .filter(|(s, _, _)| *s != SettingsSection::Updates || crate::platform::is_desktop())
                        .map(nav_button)
                        .collect_view()}
                    <div class="divider"></div>
                    <button class="danger" data-keep-menu="" on:click=move |_| { ctx.ui.settings.set(None); sign_out(ctx); }>
                        <Icon name=IconName::LogOut class="icon-sm"/>{t!("settings.logout")}
                    </button>
                    <p class="faint" style="font-size:.72rem;padding:12px 10px">
                        {format!("Miackalvin {} · protocol v{}", env!("CARGO_PKG_VERSION"), miackalvin_proto::PROTOCOL_VERSION)}
                    </p>
                </nav>
            </div>
            <SettingsPageBar show_menu=show_menu title=Signal::derive(move || section_title().to_string()) on_close=move |_| ctx.ui.settings.set(None)/>
            <div class="settings-content">
                {move || match section() {
                    SettingsSection::Account => view! { <account::AccountSettings/> }.into_any(),
                    SettingsSection::Profile => view! { <profile::ProfileSettings/> }.into_any(),
                    SettingsSection::Privacy => view! { <privacy::PrivacySettings/> }.into_any(),
                    SettingsSection::Appearance => view! { <appearance::AppearanceSettings/> }.into_any(),
                    SettingsSection::Accessibility => view! { <other::AccessibilitySettings/> }.into_any(),
                    SettingsSection::Voice => view! { <voice::VoiceSettings/> }.into_any(),
                    SettingsSection::Notifications => view! { <other::NotificationSettings/> }.into_any(),
                    SettingsSection::Keybinds => view! { <other::KeybindSettings/> }.into_any(),
                    SettingsSection::Language => view! { <other::LanguageSettings/> }.into_any(),
                    // ── admin workstream ──
                    SettingsSection::Applications => view! { <crate::screens::admin::apps::ApplicationsSettings/> }.into_any(),
                    SettingsSection::Updates => view! { <crate::screens::update::UpdateSettings/> }.into_any(),
                }}
            </div>
            <div class="settings-close">
                <IconButton icon=IconName::X label=t!("settings.close") no_tooltip=true on_click=move |_| ctx.ui.settings.set(None)/>
                <span class="kbd-hint">"ESC"</span>
            </div>
        </div>
    }
}
