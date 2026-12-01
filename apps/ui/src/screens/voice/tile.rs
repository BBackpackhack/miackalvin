//! One call tile: camera video, avatar with speaking ring, or a Go Live
//! stream (placeholder with "Watch stream" until subscribed).

use crate::components::*;
use crate::logic::format::hue_of;
use crate::logic::voice_layout::TileKey;
use crate::screens::shell::media;
use crate::state::use_app;
use crate::t;
use crate::voice::{CallLayout, ParticipantMenu, TrackKind, dom};
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::ChannelId;
use miackalvin_proto::models::VideoQuality;

#[derive(Clone, Debug, PartialEq, Default)]
struct TileInfo {
    name: String,
    avatar: Option<String>,
    server_muted: bool,
    muted: bool,
    deaf: bool,
    video: bool,
    streaming: bool,
    suppressed: bool,
}

/// Size class of a tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TileSize {
    #[default]
    Grid,
    /// Small tile in the focus-mode strip.
    Strip,
    /// The large spotlight tile.
    Focus,
}

#[component]
pub fn Tile(key: TileKey, channel: ChannelId, #[prop(optional)] size: TileSize) -> impl IntoView {
    let ctx = use_app();
    let user = key.user();
    let stream = key.is_stream();
    let is_me = ctx.peek(|s| s.my_user_id()) == Some(user);
    let guild = ctx.peek(|s| s.channel(channel).and_then(|c| c.guild_id));
    let kind = if stream {
        TrackKind::ScreenVideo
    } else {
        TrackKind::Video
    };
    let info = Memo::new(move |_| {
        ctx.store(Slices::VOICE | Slices::MEMBERS | Slices::USERS, |s| {
            let v = s.voice_state(user);
            let u = s.user(user);
            TileInfo {
                name: s.display_name(guild, user),
                avatar: u.and_then(|u| u.avatar.as_ref().map(|a| a.key.clone())),
                server_muted: v.is_some_and(|v| v.mute),
                muted: v.is_some_and(|v| v.self_mute || v.mute),
                deaf: v.is_some_and(|v| v.self_deaf || v.deaf),
                video: v.is_some_and(|v| v.video),
                streaming: v.is_some_and(|v| v.streaming),
                suppressed: v.is_some_and(|v| v.suppress),
            }
        })
    });
    let watching = move || ctx.voice.watching.with(|w| w.contains(&user));
    let has_video = Memo::new(move |_| {
        if is_me {
            return if stream {
                ctx.voice.screen_on.get()
            } else {
                ctx.voice.camera_on.get()
            };
        }
        let track = ctx.voice.remote_tracks.with(|t| t.contains(&(user, kind)));
        let flag = info.with(|i| if stream { i.streaming } else { i.video });
        ctx.voice.caps.get().video && track && flag && (!stream || watching())
    });
    let speaking = move || {
        !stream
            && if is_me {
                ctx.voice.local_speaking.get()
            } else {
                ctx.voice.speaking.with(|s| s.contains(&user))
            }
    };

    // Attach the media stream to the <video> whenever it (dis)appears.
    let video = NodeRef::<leptos::html::Video>::new();
    Effect::new(move |_| {
        let show = has_video.get();
        // re-attach when tracks are renegotiated
        ctx.voice.remote_tracks.track();
        let Some(el) = video.get() else { return };
        let ms = if show {
            ctx.voice.engine().and_then(|e| {
                if is_me {
                    e.local_stream(kind)
                } else {
                    e.remote_stream(user, kind)
                }
            })
        } else {
            None
        };
        dom::attach_stream(&el, ms.as_ref());
    });

    // Remote cameras: request the simulcast layer that fits the tile.
    let root = NodeRef::<leptos::html::Div>::new();
    if !is_me && !stream {
        let observer = StoredValue::new_local(None::<dom::SizeObserver>);
        Effect::new(move |_| {
            if let Some(el) = root.get()
                && observer.with_value(|o| o.is_none())
            {
                let o = dom::observe_size(&el, move |_, h| {
                    if h > 0.0 {
                        ctx.voice.tile_resized(user, h);
                    }
                });
                observer.set_value(o);
            }
        });
    }

    let pinned = move || ctx.voice.pinned.get() == Some(key);
    let toggle_pin = move || {
        if ctx.voice.pinned.get_untracked() == Some(key) {
            ctx.voice.pinned.set(None);
            ctx.voice.layout.set(CallLayout::Grid);
        } else {
            ctx.voice.pinned.set(Some(key));
            ctx.voice.layout.set(CallLayout::Focus);
        }
    };
    let open_menu = move |ev: web_sys::MouseEvent| {
        ev.prevent_default();
        ctx.voice.menu.set(Some(ParticipantMenu {
            user,
            channel,
            x: f64::from(ev.client_x()),
            y: f64::from(ev.client_y()),
        }));
    };
    let fullscreen = move |_| {
        if let Some(el) = root.get_untracked() {
            dom::toggle_fullscreen(&el);
        }
    };
    let pip = move |_| {
        if let Some(v) = video.get_untracked() {
            dom::toggle_pip(&v);
        }
    };
    let quality_value = move || {
        ctx.voice
            .quality
            .with(|m| match m.get(&user) {
                None => "auto",
                Some(VideoQuality::Low) => "low",
                Some(VideoQuality::Medium) => "medium",
                Some(VideoQuality::High) => "high",
            })
            .to_string()
    };
    let set_quality = move |v: String| {
        let q = match v.as_str() {
            "low" => Some(VideoQuality::Low),
            "medium" => Some(VideoQuality::Medium),
            "high" => Some(VideoQuality::High),
            _ => None,
        };
        ctx.voice.set_quality(user, q);
    };
    let avatar_size = match size {
        TileSize::Strip => 40,
        TileSize::Grid => 80,
        TileSize::Focus => 120,
    };
    let class = move || {
        let mut c = String::from("tile");
        if stream {
            c.push_str(" tile-stream");
        }
        if has_video.get() {
            c.push_str(" has-video");
        }
        if speaking() {
            c.push_str(" speaking");
        }
        match size {
            TileSize::Strip => c.push_str(" tile-strip"),
            TileSize::Focus => c.push_str(" tile-focus"),
            TileSize::Grid => {}
        }
        if pinned() {
            c.push_str(" pinned");
        }
        c
    };
    let label = move || {
        let n = info.with(|i| i.name.clone());
        if stream {
            t!("voice.tile.stream_of", name = n)
        } else {
            n
        }
    };
    view! {
        <div
            class=class
            node_ref=root
            role="group"
            aria-label=label
            tabindex="0"
            on:dblclick=move |_| toggle_pin()
            on:contextmenu=open_menu
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if ev.key() == "Enter" {
                    toggle_pin();
                }
            }
        >
            <video
                node_ref=video
                class=move || if is_me && !stream { "tile-video mirror" } else { "tile-video" }
                autoplay=true
                playsinline=true
                prop:muted=true
                aria-hidden="true"
            ></video>
            <Show when=move || !has_video.get() && !stream>
                <div class="tile-avatar">
                    {move || {
                        let i = info.get();
                        view! {
                            <Avatar name=i.name.clone() src=i.avatar.and_then(|k| media(&k)) size=avatar_size hue=hue_of(&user.0) speaking=Signal::derive(speaking)/>
                        }
                    }}
                    // Native (audio-only) engine: their camera is on but can't be shown.
                    {(!is_me).then(|| view! {
                        <Show when=move || info.with(|i| i.video) && !ctx.voice.caps.get().video>
                            <p class="tile-live-text tile-video-hint">{t!("voice.native.video_hidden")}</p>
                        </Show>
                    })}
                </div>
            </Show>
            <Show when=move || stream && !has_video.get()>
                <div class="tile-live-placeholder">
                    {move || {
                        let i = info.get();
                        view! { <Avatar name=i.name.clone() src=i.avatar.and_then(|k| media(&k)) size=avatar_size.min(64) hue=hue_of(&user.0)/> }
                    }}
                    {if is_me {
                        view! { <p class="tile-live-text">{t!("voice.live.you")}</p> }.into_any()
                    } else {
                        view! {
                            <p class="tile-live-text">{move || t!("voice.live.is_live", name = info.with(|i| i.name.clone()))}</p>
                            <Show
                                when=move || ctx.voice.caps.get().video
                                fallback=|| view! { <p class="tile-live-text tile-video-hint">{t!("voice.native.stream_hidden")}</p> }
                            >
                                <Button size=Size::Sm icon=IconName::Eye on_click=move |_| ctx.voice.watch(user, true)>{t!("voice.live.watch")}</Button>
                            </Show>
                        }.into_any()
                    }}
                </div>
            </Show>
            {stream.then(|| view! {
                <span class="live-badge" aria-label=t!("voice.live")>
                    {t!("voice.live")}
                    {move || {
                        let n = ctx.voice.stream_viewers.with(|m| m.get(&user).copied().unwrap_or(0));
                        (n > 0).then(|| view! {
                            <span class="live-viewers" aria-label=t!("voice.live.viewers", count = n)>
                                <Icon name=IconName::Eye class="icon-xs"/>{n}
                            </span>
                        })
                    }}
                </span>
            })}
            <div class="tile-name">
                {move || info.with(|i| i.server_muted).then(|| view! { <span class="tile-flag danger" aria-label=t!("voice.server_muted")><Icon name=IconName::MicOff class="icon-xs"/></span> })}
                {move || info.with(|i| i.muted && !i.server_muted && !stream).then(|| view! { <span class="tile-flag" aria-label=t!("voice.muted")><Icon name=IconName::MicOff class="icon-xs"/></span> })}
                {move || info.with(|i| i.deaf && !stream).then(|| view! { <span class="tile-flag" aria-label=t!("voice.deafened")><Icon name=IconName::HeadphonesOff class="icon-xs"/></span> })}
                <span class="ellipsis">{label}</span>
            </div>
            <div class="tile-actions" on:dblclick=|ev| ev.stop_propagation()>
                {(!is_me).then(|| view! {
                    <Show when=move || has_video.get()>
                        <select
                            class="tile-quality"
                            aria-label=t!("voice.quality")
                            title=t!("voice.quality")
                            on:change=move |ev| set_quality(event_target_value(&ev))
                            on:click=|ev| ev.stop_propagation()
                        >
                            {[("auto", t!("voice.quality.auto")), ("low", t!("voice.quality.low")), ("medium", t!("voice.quality.medium")), ("high", t!("voice.quality.high"))]
                                .into_iter()
                                .map(|(v, l)| view! { <option value=v selected=move || quality_value() == v>{l}</option> })
                                .collect_view()}
                        </select>
                    </Show>
                })}
                {(stream && !is_me).then(|| view! {
                    <Show when=watching>
                        <IconButton icon=IconName::X label=t!("voice.live.stop_watching") small=true on_click=move |_| ctx.voice.watch(user, false)/>
                    </Show>
                })}
                <IconButton
                    icon=IconName::Pin
                    label=if size == TileSize::Focus { t!("voice.tile.unpin") } else { t!("voice.tile.pin") }
                    small=true
                    active=Signal::derive(pinned)
                    on_click=move |_| toggle_pin()
                />
                <Show when=move || has_video.get() && dom::pip_supported()>
                    <IconButton icon=IconName::External label=t!("voice.tile.pip") small=true on_click=pip/>
                </Show>
                <IconButton icon=IconName::Monitor label=t!("voice.tile.fullscreen") small=true on_click=fullscreen/>
                <IconButton icon=IconName::More label=t!("voice.tile.more") small=true on_click=move |ev: web_sys::MouseEvent| {
                    ev.stop_propagation();
                    ctx.voice.menu.set(Some(ParticipantMenu { user, channel, x: f64::from(ev.client_x()), y: f64::from(ev.client_y()) }));
                }/>
            </div>
            {move || info.with(|i| i.suppressed && !stream).then(|| view! { <span class="tile-audience">{t!("voice.stage.audience_tag")}</span> })}
        </div>
    }
}
