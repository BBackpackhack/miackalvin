//! Call control bar (mute, deafen, camera, screen share, soundboard,
//! leave) and the DM header's call buttons.

use super::in_channel;
use crate::components::*;
use crate::state::{AppCtx, use_app};
use crate::t;
use crate::voice::TrackKind;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::ChannelKind;
use miackalvin_proto::{ChannelId, Permissions};

/// A round control button with clear on / off / danger states.
#[component]
pub fn CallButton(
    icon: Signal<IconName>,
    label: Signal<&'static str>,
    /// Highlighted (feature on: camera live, sharing…).
    #[prop(optional, into)]
    on: Signal<bool>,
    /// Red "off" state (muted, deafened).
    #[prop(optional, into)]
    off: Signal<bool>,
    #[prop(optional, into)] busy: Signal<bool>,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] leave: bool,
    #[prop(into)] on_click: Callback<web_sys::MouseEvent>,
) -> impl IntoView {
    let class = move || {
        let mut c = String::from("call-btn");
        if on.get() {
            c.push_str(" on");
        }
        if off.get() {
            c.push_str(" off");
        }
        if busy.get() {
            c.push_str(" busy");
        }
        if leave {
            c.push_str(" leave");
        }
        c
    };
    view! {
        <button
            type="button"
            class=class
            aria-label=move || label.get()
            data-tooltip=move || label.get()
            aria-pressed=move || (!leave).then(|| if on.get() || off.get() { "true" } else { "false" })
            disabled=move || disabled.get()
            on:click=move |ev| on_click.run(ev)
        >
            {move || view! { <Icon name=icon.get()/> }}
        </button>
    }
}

fn anchor(ev: &web_sys::MouseEvent) -> (f64, f64) {
    ev.current_target()
        .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
        .map(|e| {
            let r = e.get_bounding_client_rect();
            (r.left(), r.top())
        })
        .unwrap_or((f64::from(ev.client_x()), f64::from(ev.client_y())))
}

/// Toggle the soundboard popover anchored at the clicked button.
pub fn toggle_soundboard(ctx: &AppCtx, ev: &web_sys::MouseEvent) {
    if ctx.voice.soundboard.get_untracked().is_some() {
        ctx.voice.soundboard.set(None);
    } else {
        ctx.voice.ensure_default_sounds(ctx);
        ctx.voice.soundboard.set(Some(anchor(ev)));
    }
}

/// Shared signals for the mute / deafen / camera / screen buttons.
#[derive(Clone, Copy)]
pub struct MediaButtons {
    pub mic_off: Signal<bool>,
    pub deaf: Signal<bool>,
    pub server_muted: Signal<bool>,
    pub can_stream: Signal<bool>,
    pub can_soundboard: Signal<bool>,
    pub suppressed: Signal<bool>,
}

pub fn media_buttons(ctx: AppCtx) -> MediaButtons {
    let vs = Memo::new(move |_| ctx.store(Slices::VOICE, |s| s.my_voice_state().cloned()));
    let channel = move || vs.with(|v| v.as_ref().and_then(|v| v.channel_id));
    MediaButtons {
        mic_off: Signal::derive(move || {
            ctx.voice.muted.get()
                || ctx.voice.deafened.get()
                || vs.with(|v| v.as_ref().is_some_and(|v| v.mute || v.suppress))
        }),
        deaf: Signal::derive(move || {
            ctx.voice.deafened.get() || vs.with(|v| v.as_ref().is_some_and(|v| v.deaf))
        }),
        server_muted: Signal::derive(move || vs.with(|v| v.as_ref().is_some_and(|v| v.mute))),
        can_stream: Signal::derive(move || {
            channel().is_some_and(|c| {
                ctx.store(Slices::CHANNELS | Slices::ROLES | Slices::GUILDS, |s| {
                    s.can(c, Permissions::STREAM)
                })
            }) && !vs.with(|v| v.as_ref().is_some_and(|v| v.suppress))
        }),
        can_soundboard: Signal::derive(move || {
            channel().is_some_and(|c| {
                ctx.store(Slices::CHANNELS | Slices::ROLES | Slices::GUILDS, |s| {
                    s.can(c, Permissions::USE_SOUNDBOARD)
                })
            })
        }),
        suppressed: Signal::derive(move || vs.with(|v| v.as_ref().is_some_and(|v| v.suppress))),
    }
}

/// The bar under the call grid.
#[component]
pub fn CallControls(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let b = media_buttons(ctx);
    let stage = ctx.peek(|s| {
        s.channel(channel)
            .is_some_and(|c| c.kind == ChannelKind::Stage)
    });
    let guild = ctx.peek(|s| s.channel(channel).and_then(|c| c.guild_id));
    let hand_raised = move || {
        ctx.store(Slices::VOICE, |s| {
            s.my_voice_state()
                .is_some_and(|v| v.request_to_speak_at.is_some())
        })
    };
    let moderator = move || {
        ctx.store(Slices::CHANNELS | Slices::ROLES, |s| {
            s.can(channel, Permissions::MUTE_MEMBERS)
        })
    };
    let screen_menu = RwSignal::new(None::<(f64, f64)>);
    let screen_click = move |ev: web_sys::MouseEvent| {
        if ctx.voice.screen_on.get_untracked()
            || ctx.voice.pending.get_untracked() == Some(TrackKind::ScreenVideo)
        {
            ctx.voice.stop_screen(&ctx);
        } else {
            screen_menu.set(Some(anchor(&ev)));
        }
    };
    let camera_busy = Signal::derive(move || ctx.voice.pending.get() == Some(TrackKind::Video));
    let screen_busy =
        Signal::derive(move || ctx.voice.pending.get() == Some(TrackKind::ScreenVideo));
    view! {
        <div class="call-controls" role="toolbar" aria-label=t!("voice.controls")>
            <div class="call-controls-group">
                <Show when=move || !(stage && b.suppressed.get())>
                    <CallButton
                        icon=Signal::derive(move || if b.mic_off.get() { IconName::MicOff } else { IconName::Mic })
                        label=Signal::derive(move || if b.server_muted.get() { t!("voice.server_muted") } else if b.mic_off.get() { t!("user.unmute") } else { t!("user.mute") })
                        off=b.mic_off
                        on_click=move |_| ctx.voice.toggle_mute(&ctx)
                    />
                </Show>
                <CallButton
                    icon=Signal::derive(move || if b.deaf.get() { IconName::HeadphonesOff } else { IconName::Headphones })
                    label=Signal::derive(move || if b.deaf.get() { t!("user.undeafen") } else { t!("user.deafen") })
                    off=b.deaf
                    on_click=move |_| ctx.voice.toggle_deaf(&ctx)
                />
                {(!stage).then(|| view! {
                    <CallButton
                        icon=Signal::derive(|| IconName::Video)
                        label=Signal::derive(move || if !ctx.voice.caps.get().video { t!("voice.native.no_video") } else if ctx.voice.camera_on.get() { t!("voice.camera.off") } else if b.can_stream.get() { t!("voice.camera.on") } else { t!("voice.no_stream_permission") })
                        on=ctx.voice.camera_on
                        busy=camera_busy
                        disabled=Signal::derive(move || !ctx.voice.caps.get().video || (!b.can_stream.get() && !ctx.voice.camera_on.get()))
                        on_click=move |_| ctx.voice.toggle_camera(&ctx)
                    />
                    <CallButton
                        icon=Signal::derive(|| IconName::Monitor)
                        label=Signal::derive(move || if !ctx.voice.caps.get().screen_share { t!("voice.native.no_screen") } else if ctx.voice.screen_on.get() { t!("voice.screen.stop") } else if b.can_stream.get() { t!("voice.screen.start") } else { t!("voice.no_stream_permission") })
                        on=ctx.voice.screen_on
                        busy=screen_busy
                        disabled=Signal::derive(move || !ctx.voice.caps.get().screen_share || (!b.can_stream.get() && !ctx.voice.screen_on.get()))
                        on_click=screen_click
                    />
                })}
                {stage.then(|| guild.map(|g| view! {
                    <Show when=move || b.suppressed.get()>
                        <CallButton
                            icon=Signal::derive(|| IconName::Wave)
                            label=Signal::derive(move || if hand_raised() { t!("voice.stage.lower_hand") } else { t!("voice.stage.raise_hand") })
                            on=Signal::derive(hand_raised)
                            on_click=move |_| ctx.voice.raise_hand(&ctx, g, !hand_raised())
                        />
                        <Show when=moderator>
                            <CallButton
                                icon=Signal::derive(|| IconName::Mic)
                                label=Signal::derive(|| t!("voice.stage.become_speaker"))
                                on_click=move |_| ctx.voice.set_suppress(&ctx, g, None, false)
                            />
                        </Show>
                    </Show>
                    <Show when=move || !b.suppressed.get()>
                        <CallButton
                            icon=Signal::derive(|| IconName::Users)
                            label=Signal::derive(|| t!("voice.stage.to_audience"))
                            on_click=move |_| ctx.voice.set_suppress(&ctx, g, None, true)
                        />
                    </Show>
                }))}
                <CallButton
                    icon=Signal::derive(|| IconName::Sparkles)
                    label=Signal::derive(move || if b.can_soundboard.get() { t!("voice.sb.title") } else { t!("voice.sb.no_permission") })
                    on=Signal::derive(move || ctx.voice.soundboard.get().is_some())
                    disabled=Signal::derive(move || !b.can_soundboard.get())
                    on_click=move |ev: web_sys::MouseEvent| toggle_soundboard(&ctx, &ev)
                />
            </div>
            <CallButton
                icon=Signal::derive(|| IconName::PhoneOff)
                label=Signal::derive(|| t!("voice.leave"))
                leave=true
                on_click=move |_| ctx.voice.leave(&ctx)
            />
            {move || screen_menu.get().map(|(x, y)| view! {
                <Popover x=x y=y - 112.0 width=240.0 height_hint=100.0 on_close=move |_| screen_menu.set(None) class="screen-menu">
                    <div class="menu" role="menu">
                        <button class="menu-item" role="menuitem" on:click=move |_| { screen_menu.set(None); ctx.voice.start_screen(&ctx, false); }>
                            <Icon name=IconName::Monitor class="icon-sm"/><span>{t!("voice.screen.share")}</span>
                        </button>
                        <button class="menu-item" role="menuitem" on:click=move |_| { screen_menu.set(None); ctx.voice.start_screen(&ctx, true); }>
                            <Icon name=IconName::Volume class="icon-sm"/><span>{t!("voice.screen.share_audio")}</span>
                        </button>
                    </div>
                </Popover>
            })}
        </div>
    }
}

/// "Start voice call" / "Start video call" in a DM header.
#[component]
pub fn DmCallButtons(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let here = move || in_channel(&ctx, channel);
    view! {
        <Show when=move || !here()>
            <IconButton icon=IconName::Phone label=t!("voice.dm.start") tooltip_pos="bottom" on_click=move |_| ctx.voice.join(&ctx, None, channel)/>
            <Show when=move || ctx.voice.caps.get().video>
                <IconButton icon=IconName::Video label=t!("voice.dm.start_video") tooltip_pos="bottom" on_click=move |_| ctx.voice.join_with_video(&ctx, None, channel)/>
            </Show>
        </Show>
    }
}
