//! Who's connected to a voice channel, shown under its sidebar row:
//! speaking ring, server/self mute, deafen, camera and LIVE indicators.
//! Click opens the profile popout, right-click the voice menu.

use crate::components::*;
use crate::logic::format::hue_of;
use crate::screens::shell::media;
use crate::state::{Popout, use_app};
use crate::t;
use crate::voice::ParticipantMenu;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::{ChannelId, UserId};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Row {
    id: UserId,
    name: String,
    avatar: Option<String>,
    server_muted: bool,
    muted: bool,
    server_deaf: bool,
    deaf: bool,
    video: bool,
    live: bool,
    suppressed: bool,
    hand: bool,
}

#[component]
pub fn SidebarParticipants(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let guild = ctx.peek(|s| s.channel(channel).and_then(|c| c.guild_id));
    let rows = Memo::new(move |_| {
        ctx.store(Slices::VOICE | Slices::MEMBERS | Slices::USERS, |s| {
            s.voice_participants(channel)
                .into_iter()
                .map(|v| {
                    let u = s.user(v.user_id);
                    Row {
                        id: v.user_id,
                        name: s.display_name(guild, v.user_id),
                        avatar: u.and_then(|u| u.avatar.as_ref().map(|a| a.key.clone())),
                        server_muted: v.mute,
                        muted: v.self_mute,
                        server_deaf: v.deaf,
                        deaf: v.self_deaf,
                        video: v.video,
                        live: v.streaming,
                        suppressed: v.suppress,
                        hand: v.request_to_speak_at.is_some(),
                    }
                })
                .collect::<Vec<_>>()
        })
    });
    let me = move || ctx.store(Slices::ME, |s| s.my_user_id());
    view! {
        <Show when=move || !rows.with(|r| r.is_empty())>
            <div class="voice-participants" role="list" aria-label=t!("voice.participants")>
                <For each=move || rows.get() key=|r| r.clone() let:r>
                    {
                        let uid = r.id;
                        let speaking = Signal::derive(move || {
                            if me() == Some(uid) {
                                ctx.voice.local_speaking.get()
                            } else {
                                ctx.voice.speaking.with(|s| s.contains(&uid))
                            }
                        });
                        let open_popout = move |ev: web_sys::MouseEvent| {
                            ctx.ui.popout.set(Some(Popout {
                                user: uid,
                                guild,
                                x: f64::from(ev.client_x()) + 12.0,
                                y: f64::from(ev.client_y()) - 40.0,
                            }));
                        };
                        let open_menu = move |ev: web_sys::MouseEvent| {
                            ev.prevent_default();
                            ctx.voice.menu.set(Some(ParticipantMenu {
                                user: uid,
                                channel,
                                x: f64::from(ev.client_x()),
                                y: f64::from(ev.client_y()),
                            }));
                        };
                        let locally_muted = move || ctx.voice.prefs.with(|p| p.is_locally_muted(uid));
                        view! {
                            <button
                                class=move || if speaking.get() { "voice-participant speaking" } else { "voice-participant" }
                                role="listitem"
                                on:click=open_popout
                                on:contextmenu=open_menu
                            >
                                <Avatar name=r.name.clone() src=r.avatar.clone().and_then(|k| media(&k)) size=22 hue=hue_of(&uid.0) speaking=speaking/>
                                <span class=if r.suppressed { "grow ellipsis audience" } else { "grow ellipsis" }>{r.name.clone()}</span>
                                {r.hand.then(|| view! { <span class="vp-icon" aria-label=t!("voice.stage.hand_raised") data-tooltip=t!("voice.stage.hand_raised")><Icon name=IconName::Wave class="icon-xs"/></span> })}
                                {r.live.then(|| view! { <span class="live-badge small">{t!("voice.live")}</span> })}
                                {r.video.then(|| view! { <span class="vp-icon" aria-label=t!("voice.camera")><Icon name=IconName::Video class="icon-xs"/></span> })}
                                {move || locally_muted().then(|| view! { <span class="vp-icon danger" aria-label=t!("voice.menu.local_mute") data-tooltip=t!("voice.menu.local_mute")><Icon name=IconName::Volume class="icon-xs"/></span> })}
                                {r.server_muted.then(|| view! { <span class="vp-icon danger" aria-label=t!("voice.server_muted") data-tooltip=t!("voice.server_muted")><Icon name=IconName::MicOff class="icon-xs"/></span> })}
                                {(r.muted && !r.server_muted).then(|| view! { <span class="vp-icon" aria-label=t!("voice.muted")><Icon name=IconName::MicOff class="icon-xs"/></span> })}
                                {r.server_deaf.then(|| view! { <span class="vp-icon danger" aria-label=t!("voice.server_deafened") data-tooltip=t!("voice.server_deafened")><Icon name=IconName::HeadphonesOff class="icon-xs"/></span> })}
                                {(r.deaf && !r.server_deaf).then(|| view! { <span class="vp-icon" aria-label=t!("voice.deafened")><Icon name=IconName::HeadphonesOff class="icon-xs"/></span> })}
                            </button>
                        }
                    }
                </For>
            </div>
        </Show>
    }
}

/// Hover action on a voice channel row: open its text chat without joining
/// (the row itself joins). Rendered inside the row's `<button>`, hence a
/// `span[role=button]`.
#[component]
pub fn VoiceRowActions(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let open_chat = move |ev: web_sys::MouseEvent| {
        ev.stop_propagation();
        ctx.voice.chat_open.set(true);
        ctx.open_channel(channel);
    };
    view! {
        <span class="icon-btn icon-btn-sm" role="button" tabindex="-1" aria-label=t!("voice.row.chat") data-tooltip=t!("voice.row.chat") on:click=open_chat>
            <Icon name=IconName::Message class="icon-sm"/>
        </span>
    }
}

/// `3/10` occupancy for channels with a user limit, and a "you're here" dot.
#[component]
pub fn VoiceRowBadge(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let text = move || {
        let n = ctx.store(Slices::VOICE, |s| s.voice_participants(channel).len());
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel)
                .and_then(|c| c.user_limit)
                .filter(|l| *l > 0)
                .map(|l| format!("{n}/{l}"))
        })
    };
    let here = move || super::in_channel(&ctx, channel);
    view! {
        {move || text().map(|t| view! { <span class="voice-limit" aria-label=t!("voice.row.limit")>{t}</span> })}
        <Show when=here>
            <span class="voice-here" aria-label=t!("voice.connected") data-tooltip=t!("voice.connected")><Icon name=IconName::Volume class="icon-xs"/></span>
        </Show>
    }
}
