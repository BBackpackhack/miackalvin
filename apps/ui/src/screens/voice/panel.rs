//! The "Voice connected" box in the sidebar's user panel: connection state
//! and ping (from `engine.stats()`), where we are, quick camera / screen /
//! soundboard buttons and disconnect.

use super::controls::{media_buttons, toggle_soundboard};
use crate::components::*;
use crate::logic::format::file_size;
use crate::logic::voice_layout::{PingQuality, loss_percent};
use crate::state::use_app;
use crate::t;
use crate::voice::{MediaState, TrackKind};
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;

/// Signal-strength bars (inline SVG; colour comes from the quality class).
#[component]
fn SignalBars(quality: Signal<PingQuality>) -> impl IntoView {
    view! {
        <svg class=move || format!("signal-bars {}", quality.get().class()) width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
            <rect x="1" y="10" width="3" height="5" rx="1"></rect>
            <rect x="6.5" y="6" width="3" height="9" rx="1"></rect>
            <rect x="12" y="2" width="3" height="13" rx="1"></rect>
        </svg>
    }
}

#[component]
pub fn VoicePanel() -> impl IntoView {
    let ctx = use_app();
    let place = move || {
        ctx.store(
            Slices::VOICE | Slices::CHANNELS | Slices::GUILDS | Slices::USERS,
            |s| {
                s.my_voice_state().and_then(|v| v.channel_id).map(|c| {
                    let ch = s.channel(c);
                    let private = ch.is_some_and(|c| c.kind.is_private());
                    let guild = ch
                        .and_then(|c| c.guild_id)
                        .and_then(|g| s.guild(g))
                        .map(|g| g.guild.name.clone())
                        .unwrap_or_else(|| t!("voice.panel.dm").to_string());
                    let name = s.channel_name(c);
                    (c, if private { format!("@{name}") } else { name }, guild)
                })
            },
        )
    };
    let details = RwSignal::new(false);
    view! {
        {move || place().map(|(channel, name, guild)| {
            let b = media_buttons(ctx);
            let state = ctx.voice.media_state;
            let stats = ctx.voice.stats;
            let quality = Signal::derive(move || {
                let s = stats.get();
                if state.get() != MediaState::Connected {
                    return PingQuality::Unknown;
                }
                PingQuality::from_rtt(s.rtt_ms, loss_percent(s.packets_received, s.packets_lost))
            });
            // Listed in a channel without a media session in this tab
            // (reload / another tab): offer to disconnect or rejoin.
            let here = ctx.voice.joined_here;
            let label = move || match state.get() {
                _ if !here.get() => t!("voice.state.elsewhere"),
                MediaState::Connected => t!("voice.connected"),
                MediaState::Disconnected => t!("voice.state.reconnecting"),
                MediaState::Failed => t!("voice.state.failed"),
                MediaState::Idle | MediaState::Connecting | MediaState::Closed => t!("voice.state.connecting"),
            };
            let label_class = move || match state.get() {
                _ if !here.get() => "label pending",
                MediaState::Connected => "label",
                MediaState::Failed => "label failed",
                _ => "label pending",
            };
            let ping = move || stats.with(|s| s.rtt_ms).map(|r| format!("{} ms", r.round() as i64));
            view! {
                <div class="voice-panel" role="region" aria-label=t!("voice.panel")>
                    <div class="voice-status">
                        <button
                            class="vp-conn"
                            aria-expanded=move || if details.get() { "true" } else { "false" }
                            aria-label=t!("voice.panel.details")
                            on:click=move |_| details.update(|d| *d = !*d)
                        >
                            <SignalBars quality=quality/>
                            <span class=label_class>{label}</span>
                            <span class="vp-ping">{ping}</span>
                        </button>
                        <IconButton icon=IconName::PhoneOff label=t!("voice.disconnect") danger=true on_click=move |_| ctx.voice.leave(&ctx)/>
                    </div>
                    <button class="vp-where ellipsis" title=t!("voice.panel.open") on:click=move |_| ctx.open_channel(channel)>
                        {format!("{name} / {guild}")}
                    </button>
                    <Show when=move || details.get()>
                        <dl class="vp-details">
                            {move || {
                                let s = stats.get();
                                let loss = loss_percent(s.packets_received, s.packets_lost);
                                view! {
                                    <dt>{t!("voice.stats.ping")}</dt><dd>{s.rtt_ms.map(|r| format!("{} ms", r.round() as i64)).unwrap_or_else(|| "—".into())}</dd>
                                    <dt>{t!("voice.stats.loss")}</dt><dd>{format!("{loss:.1} %")}</dd>
                                    <dt>{t!("voice.stats.sent")}</dt><dd>{file_size(s.bytes_sent)}</dd>
                                    <dt>{t!("voice.stats.received")}</dt><dd>{file_size(s.bytes_received)}</dd>
                                    <dt>{t!("voice.stats.tracks")}</dt><dd>{s.remote_tracks}</dd>
                                }
                            }}
                        </dl>
                    </Show>
                    <Show when=move || here.get()>
                    <div class="vp-actions">
                        <button
                            class=move || if ctx.voice.camera_on.get() { "vp-action on" } else { "vp-action" }
                            aria-pressed=move || if ctx.voice.camera_on.get() { "true" } else { "false" }
                            disabled=move || !ctx.voice.caps.get().video || (!b.can_stream.get() && !ctx.voice.camera_on.get())
                            data-tooltip=move || if !ctx.voice.caps.get().video { t!("voice.native.no_video") } else if ctx.voice.camera_on.get() { t!("voice.camera.off") } else { t!("voice.camera.on") }
                            aria-label=move || if !ctx.voice.caps.get().video { t!("voice.native.no_video") } else if ctx.voice.camera_on.get() { t!("voice.camera.off") } else { t!("voice.camera.on") }
                            on:click=move |_| ctx.voice.toggle_camera(&ctx)
                        >
                            <Icon name=IconName::Video class="icon-sm"/>
                        </button>
                        <button
                            class=move || if ctx.voice.screen_on.get() { "vp-action on" } else { "vp-action" }
                            aria-pressed=move || if ctx.voice.screen_on.get() { "true" } else { "false" }
                            disabled=move || !ctx.voice.caps.get().screen_share || (!b.can_stream.get() && !ctx.voice.screen_on.get())
                            data-tooltip=move || if !ctx.voice.caps.get().screen_share { t!("voice.native.no_screen") } else if ctx.voice.screen_on.get() { t!("voice.screen.stop") } else { t!("voice.screen.start") }
                            aria-label=move || if !ctx.voice.caps.get().screen_share { t!("voice.native.no_screen") } else if ctx.voice.screen_on.get() { t!("voice.screen.stop") } else { t!("voice.screen.start") }
                            on:click=move |_| {
                                if ctx.voice.screen_on.get_untracked() || ctx.voice.pending.get_untracked() == Some(TrackKind::ScreenVideo) {
                                    ctx.voice.stop_screen(&ctx);
                                } else {
                                    ctx.voice.start_screen(&ctx, false);
                                }
                            }
                        >
                            <Icon name=IconName::Monitor class="icon-sm"/>
                        </button>
                        <button
                            class=move || if ctx.voice.soundboard.get().is_some() { "vp-action on" } else { "vp-action" }
                            disabled=move || !b.can_soundboard.get()
                            data-tooltip=t!("voice.sb.title")
                            aria-label=t!("voice.sb.title")
                            on:click=move |ev| toggle_soundboard(&ctx, &ev)
                        >
                            <Icon name=IconName::Sparkles class="icon-sm"/>
                        </button>
                    </div>
                    </Show>
                </div>
            }
        })}
    }
}
