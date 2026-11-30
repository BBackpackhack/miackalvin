//! Bottom-left user panel: voice connection, avatar/status, mute, deafen,
//! settings.

use super::media;
use crate::components::*;
use crate::logic::format::hue_of;
use crate::state::{SettingsSection, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::Status;

#[component]
pub fn UserPanel() -> impl IntoView {
    let ctx = use_app();
    let me = move || {
        ctx.store(Slices::ME | Slices::USERS, |s| {
            s.me().map(|m| m.profile.user.clone())
        })
    };
    let status = move || {
        let id = ctx.store(Slices::ME, |s| s.my_user_id());
        id.map(|u| ctx.store(Slices::PRESENCES, |s| s.status(u)))
            .unwrap_or(Status::Online)
    };
    let voice = move || {
        ctx.store(Slices::VOICE | Slices::CHANNELS | Slices::GUILDS, |s| {
            s.my_voice_state().and_then(|v| v.channel_id).map(|c| {
                let ch = s.channel(c);
                let guild = ch
                    .and_then(|c| c.guild_id)
                    .and_then(|g| s.guild(g))
                    .map(|g| g.guild.name.clone())
                    .unwrap_or_default();
                (c, ch.map(|c| c.name.clone()).unwrap_or_default(), guild)
            })
        })
    };
    let status_menu = move |ev: web_sys::MouseEvent| {
        let set = move |st: Status| {
            move || {
                if let Some(c) = ctx.client() {
                    c.set_presence(st, None);
                }
            }
        };
        let mut entries = vec![
            MenuEntry::item(
                t!("user.status.online"),
                IconName::CheckCircle,
                set(Status::Online),
            ),
            MenuEntry::item(t!("user.status.idle"), IconName::Moon, set(Status::Idle)),
            MenuEntry::item(t!("user.status.dnd"), IconName::Bell, set(Status::Dnd)),
            MenuEntry::item(
                t!("user.status.invisible"),
                IconName::Eye,
                set(Status::Invisible),
            ),
            MenuEntry::Separator,
            MenuEntry::item(t!("user.profile"), IconName::User, move || {
                if let Some(u) = ctx.me() {
                    ctx.ui.modal.set(Some(crate::state::ModalKind::Profile {
                        user: u,
                        guild: None,
                    }));
                }
            }),
        ];
        // ── admin workstream: instance admin panel entry ──
        if crate::screens::admin::is_instance_admin(&ctx) {
            entries.push(MenuEntry::item(
                t!("admin.panel"),
                IconName::Server,
                move || {
                    ctx.ui
                        .modal
                        .set(Some(crate::state::ModalKind::InstanceAdmin))
                },
            ));
        }
        let y = ev.client_y() as f64 - 36.0 * entries.len() as f64 - 20.0;
        ctx.ui.context_menu.set(Some(ContextMenuState {
            x: ev.client_x() as f64,
            y: y.max(8.0),
            entries,
        }));
    };
    let muted = ctx.voice.muted;
    let deafened = ctx.voice.deafened;
    view! {
        <section class="user-panel" aria-label="User controls">
            {move || voice().map(|(_, name, guild)| view! {
                <div class="voice-status" role="status">
                    <Icon name=IconName::Volume class="icon-sm" />
                    <div class="grow" style="min-width:0">
                        <div class="label">{t!("voice.connected")}</div>
                        <div class="where ellipsis">{format!("{name} / {guild}")}</div>
                    </div>
                    <IconButton icon=IconName::PhoneOff label=t!("voice.disconnect") danger=true on_click=move |_| ctx.voice.leave(&ctx)/>
                </div>
                {(!ctx.voice.has_media.get()).then(|| view! {
                    <p class="faint" style="font-size:.72rem;padding:0 6px 8px">{t!("voice.engine_missing")}</p>
                })}
            })}
            <div class="user-panel-main">
                {move || me().map(|u| {
                    let avatar = u.avatar.as_ref().and_then(|a| media(&a.key));
                    let shown = u.shown_name().to_string();
                    let username = u.username.clone();
                    view! {
                        <button class="user-chip" aria-label=t!("user.set_status") on:click=status_menu>
                            <Avatar name=shown.clone() src=avatar size=34 status=Some(status()) hue=hue_of(&u.id.0)/>
                            <div class="names">
                                <div class="display ellipsis">{shown}</div>
                                <div class="handle ellipsis">{move || crate::components::status_label(status())}" · @"{username.clone()}</div>
                            </div>
                        </button>
                    }
                })}
                {move || {
                    let m = muted.get() || deafened.get();
                    view! {
                        <IconButton
                            icon=if m { IconName::MicOff } else { IconName::Mic }
                            label=if m { t!("user.unmute") } else { t!("user.mute") }
                            class=if m { "danger-on" } else { "" }
                            on_click=move |_| ctx.voice.toggle_mute(&ctx)
                        />
                    }
                }}
                {move || {
                    let d = deafened.get();
                    view! {
                        <IconButton
                            icon=if d { IconName::HeadphonesOff } else { IconName::Headphones }
                            label=if d { t!("user.undeafen") } else { t!("user.deafen") }
                            class=if d { "danger-on" } else { "" }
                            on_click=move |_| ctx.voice.toggle_deaf(&ctx)
                        />
                    }
                }}
                <IconButton
                    icon=IconName::Settings
                    label=t!("user.settings")
                    on_click=move |_| ctx.ui.settings.set(Some(SettingsSection::Account))
                />
            </div>
        </section>
    }
}
