//! Overlays rendered at the shell root.

mod guild;
mod palette;
pub mod profile;

use crate::components::*;
use crate::screens::settings::SettingsView;
use crate::state::{ModalKind, use_app};
use crate::t;
use leptos::prelude::*;

#[component]
pub fn OverlayHost() -> impl IntoView {
    let ctx = use_app();
    let close = Callback::new(move |_| ctx.ui.modal.set(None));
    view! {
        {move || ctx.ui.modal.get().map(|m| match m {
            ModalKind::CreateGuild => view! { <guild::CreateGuildModal on_close=close/> }.into_any(),
            ModalKind::JoinGuild(code) => view! { <guild::JoinGuildModal code=code on_close=close/> }.into_any(),
            ModalKind::Invite { guild, channel } => view! { <guild::InviteModal guild=guild channel=channel on_close=close/> }.into_any(),
            ModalKind::LeaveGuild(g) => view! { <guild::LeaveGuildModal guild=g on_close=close/> }.into_any(),
            ModalKind::Profile { user, guild } => view! { <profile::ProfileModal user=user guild=guild on_close=close/> }.into_any(),
            ModalKind::Shortcuts => view! { <ShortcutsModal on_close=close/> }.into_any(),
            // ── admin workstream ──
            ModalKind::GuildSettings { guild, section } => view! { <crate::screens::guild_settings::GuildSettingsView guild=guild section=section/> }.into_any(),
            ModalKind::ChannelSettings { channel, section } => view! { <crate::screens::channel_settings::ChannelSettingsModal channel=channel section=section on_close=close/> }.into_any(),
            ModalKind::CreateChannel { guild, parent, category } => view! { <crate::screens::channel_settings::CreateChannelModal guild=guild parent=parent category=category on_close=close/> }.into_any(),
            ModalKind::InstanceAdmin => view! { <crate::screens::admin::InstanceAdminView/> }.into_any(),
        })}
        <Show when=move || ctx.ui.settings.get().is_some()>
            <SettingsView/>
        </Show>
        <Show when=move || ctx.ui.palette.get()>
            <palette::CommandPalette/>
        </Show>
        {move || ctx.ui.popout.get().map(|p| view! { <profile::UserPopout popout=p/> })}
        {move || ctx.ui.lightbox.get().map(|url| view! { <Lightbox url=url/> })}
        // voice: participant menus, soundboard popover, incoming DM calls
        <crate::screens::voice::VoiceOverlayHost/>
        // e2ee: verification dialog
        <crate::screens::e2ee::E2eeOverlays/>
    }
}

#[component]
fn Lightbox(url: String) -> impl IntoView {
    let ctx = use_app();
    let open = url.clone();
    view! {
        <div class="lightbox" role="dialog" aria-modal="true" aria-label="Image viewer" on:click=move |_| ctx.ui.lightbox.set(None)>
            <div class="lightbox-bar" on:click=|ev| ev.stop_propagation()>
                <IconButton icon=IconName::External label="Open original" on_click=move |_| crate::platform::open_external(&{
                    let o = crate::platform::origin();
                    if open.starts_with('/') { format!("{o}{open}") } else { open.clone() }
                })/>
                <IconButton icon=IconName::X label=t!("common.close") on_click=move |_| ctx.ui.lightbox.set(None)/>
            </div>
            <img src=url alt="" on:click=|ev| ev.stop_propagation()/>
        </div>
    }
}

#[component]
fn ShortcutsModal(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let mac = crate::platform::is_mac();
    let m = if mac { "⌘" } else { "Ctrl" };
    let rows: Vec<(&str, Vec<&str>)> = vec![
        ("Quick switcher", vec![m, "K"]),
        ("Keyboard shortcuts", vec![m, "/"]),
        ("Settings", vec![m, ","]),
        ("Previous / next channel", vec!["Alt", "↑ / ↓"]),
        (
            "Previous / next unread channel",
            vec!["Alt", "Shift", "↑ / ↓"],
        ),
        ("Mark channel read / close", vec!["Esc"]),
        ("Edit last message", vec!["↑"]),
        ("New line", vec!["Shift", "Enter"]),
        ("Toggle mute", vec![m, "Shift", "M"]),
        ("Toggle deafen", vec![m, "Shift", "D"]),
    ];
    view! {
        <Modal on_close=on_close title=t!("shortcuts.title").to_string() size=ModalSize::Md>
            <div class="modal-body">
                <div class="shortcut-list">
                    {rows.into_iter().map(|(label, keys)| view! {
                        <span>{label}</span>
                        <span class="keys">{keys.into_iter().map(|k| view! { <kbd>{k}</kbd> }).collect_view()}</span>
                    }).collect_view()}
                </div>
            </div>
        </Modal>
    }
}
