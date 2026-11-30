//! Accessibility, Voice & Video, Notifications, Keybinds and Language.

use crate::app::persist_appearance;
use crate::components::*;
use crate::state::use_app;
use crate::t;
use crate::theme::builtin;
use leptos::prelude::*;

#[component]
pub fn AccessibilitySettings() -> impl IntoView {
    let ctx = use_app();
    let a = ctx.appearance;
    let hc = move || a.with(|ap| ap.theme_id.as_deref() == Some("high-contrast"));
    view! {
        <h1>{t!("settings.accessibility")}</h1>
        <div class="settings-section card">
            <SwitchRow
                title=t!("appearance.reduced_motion")
                description=t!("appearance.reduced_motion.body")
                checked=Signal::derive(move || a.with(|ap| ap.reduced_motion))
                on_toggle=move |v| { a.update(|ap| ap.reduced_motion = v); persist_appearance(ctx); }
            />
            <SwitchRow
                title="High contrast"
                description="Switch to the High Contrast theme with solid borders and maximum legibility."
                checked=Signal::derive(hc)
                on_toggle=move |v| {
                    let id = if v { "high-contrast" } else { "midnight" };
                    if let Some(b) = builtin::by_id(id) {
                        a.update(|ap| { ap.theme = b.theme(); ap.theme_id = Some(id.into()); });
                        persist_appearance(ctx);
                    }
                }
            />
            <SwitchRow
                title="Dyslexia-friendly font"
                description="Use a more legible body font (falls back to the system font if not installed)."
                checked=Signal::derive(move || a.with(|ap| ap.theme.tokens.get("font-body").is_some_and(|f| f == "Atkinson Hyperlegible" || f == "OpenDyslexic")))
                on_toggle=move |v| {
                    a.update(|ap| {
                        ap.theme.tokens.insert("font-body".into(), if v { "Atkinson Hyperlegible".into() } else { "Inter".into() });
                        ap.theme_id = None;
                    });
                    persist_appearance(ctx);
                }
            />
        </div>
        <div class="settings-section">
            <h3>{t!("appearance.font_scale")}</h3>
            <Slider
                value=Signal::derive(move || a.with(|ap| ap.font_scale))
                min=crate::theme::FONT_SCALE_MIN
                max=crate::theme::FONT_SCALE_MAX
                step=0.05
                label=t!("appearance.font_scale")
                format=|v| format!("{}%", (v * 100.0).round())
                on_input=move |v: f32| { a.update(|ap| ap.font_scale = v); persist_appearance(ctx); }
            />
        </div>
    }
}

#[component]
pub fn VoiceSettings() -> impl IntoView {
    let ctx = use_app();
    let devices = vec![("default".to_string(), "Default".to_string())];
    let engine = move || {
        if ctx.voice.has_media.get() {
            "Connected"
        } else {
            "Not loaded (signalling only)"
        }
    };
    let input_volume = RwSignal::new(1.0f32);
    let output_volume = RwSignal::new(1.0f32);
    let sensitivity = RwSignal::new(0.4f32);
    view! {
        <h1>{t!("settings.voice")}</h1>
        <div class="settings-section card">
            <div class="row" style="gap:16px;flex-wrap:wrap">
                <div class="grow"><Select label="Input device" value="default" options=devices.clone() on_change=|_| {}/></div>
                <div class="grow"><Select label="Output device" value="default" options=devices.clone() on_change=|_| {}/></div>
            </div>
            <div class="field" style="margin-top:12px">
                <span class="field-label">"Input volume"</span>
                <Slider value=input_volume min=0.0 max=2.0 step=0.05 label="Input volume" format=|v| format!("{}%", (v * 100.0).round()) on_input=move |v| input_volume.set(v)/>
            </div>
            <div class="field">
                <span class="field-label">"Output volume"</span>
                <Slider value=output_volume min=0.0 max=2.0 step=0.05 label="Output volume" format=|v| format!("{}%", (v * 100.0).round()) on_input=move |v| output_volume.set(v)/>
            </div>
            <div class="field">
                <span class="field-label">"Input sensitivity"</span>
                <Slider value=sensitivity min=0.0 max=1.0 step=0.01 label="Input sensitivity" format=|v| format!("{}%", (v * 100.0).round()) on_input=move |v| sensitivity.set(v)/>
            </div>
            <SwitchRow title="Noise suppression" description="Filter background noise from your microphone." checked=true on_toggle=|_| {}/>
            <SwitchRow title="Echo cancellation" checked=true on_toggle=|_| {}/>
        </div>
        <div class="settings-section">
            <h3>"Engine"</h3>
            <p>{engine}</p>
            <p class="faint" style="font-size:.85rem">"Device selection, levels and processing are wired up when the media engine is installed."</p>
        </div>
    }
}

#[component]
pub fn NotificationSettings() -> impl IntoView {
    let desktop = RwSignal::new(false);
    let sounds = RwSignal::new(true);
    let badge = RwSignal::new(true);
    view! {
        <h1>{t!("settings.notifications")}</h1>
        <div class="settings-section card">
            <SwitchRow title="Desktop notifications" description="Show a notification for mentions and DMs while Miackalvin is in the background." checked=desktop on_toggle=move |v| desktop.set(v)/>
            <SwitchRow title="Unread badge" description="Show the mention count in the window title and tray." checked=badge on_toggle=move |v| badge.set(v)/>
            <SwitchRow title="Sounds" description="Play a sound for new messages and voice events." checked=sounds on_toggle=move |v| sounds.set(v)/>
        </div>
        <p class="faint">"Per-server and per-channel notification levels can be set from the server and channel menus."</p>
    }
}

#[component]
pub fn KeybindSettings() -> impl IntoView {
    let ctx = use_app();
    let desktop = crate::platform::is_desktop();
    let ptt = RwSignal::new(
        crate::platform::kv()
            .get("ptt_shortcut")
            .unwrap_or_default(),
    );
    let m = if crate::platform::is_mac() {
        "⌘"
    } else {
        "Ctrl"
    };
    let rows: Vec<(&str, String)> = vec![
        ("Quick switcher", format!("{m} K")),
        ("Keyboard shortcuts", format!("{m} /")),
        ("Previous / next channel", "Alt ↑ / ↓".into()),
        ("Unread channels", "Alt Shift ↑ / ↓".into()),
        ("Toggle mute", format!("{m} Shift M")),
        ("Toggle deafen", format!("{m} Shift D")),
        ("Close / mark read", "Esc".into()),
    ];
    view! {
        <h1>{t!("settings.keybinds")}</h1>
        <div class="settings-section card">
            <div class="shortcut-list">
                {rows.into_iter().map(|(a, k)| view! { <span>{a}</span><kbd>{k}</kbd> }).collect_view()}
            </div>
        </div>
        <div class="settings-section">
            <h3>"Push to talk"</h3>
            <p>{if desktop { "A global shortcut that works even when Miackalvin isn't focused." } else { "Global push-to-talk is available in the desktop app." }}</p>
            <form class="row" on:submit=move |ev| {
                ev.prevent_default();
                let v = ptt.get_untracked();
                let accel = (!v.trim().is_empty()).then(|| v.trim().to_string());
                crate::platform::kv().set("ptt_shortcut", accel.as_deref().unwrap_or(""));
                crate::platform::set_ptt_shortcut(accel);
                ctx.toaster.success("Push-to-talk shortcut saved");
            }>
                <Input value=ptt placeholder="CommandOrControl+Shift+Space" disabled=!desktop class="grow"/>
                <Button submit=true disabled=!desktop>{t!("common.save")}</Button>
            </form>
        </div>
    }
}

#[component]
pub fn LanguageSettings() -> impl IntoView {
    let ctx = use_app();
    let current = RwSignal::new(crate::i18n::locale().to_string());
    let opts: Vec<(String, String)> = crate::i18n::LOCALES
        .iter()
        .map(|(c, n, _)| (c.to_string(), n.to_string()))
        .collect();
    view! {
        <h1>{t!("settings.language")}</h1>
        <div class="settings-section">
            <Select
                label=t!("settings.language")
                value=current
                options=opts
                on_change=move |v: String| {
                    crate::i18n::set_locale(&v);
                    current.set(v.clone());
                    ctx.spawn("Couldn't save language", move |c| async move {
                        c.update_settings(|s| s.locale = Some(v)).await.map(|_| ())
                    });
                }
            />
            <p class="faint">"More languages are on the way — translations live in apps/ui/src/i18n."</p>
        </div>
    }
}
