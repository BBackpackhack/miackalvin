//! Call views: [`CallView`] (voice / stage channels) and [`DmCallView`]
//! (DM chat with the call docked on top), the responsive tile grid and the
//! lobby shown before joining.

use super::controls::CallControls;
use super::stage::StageView;
use super::tile::{Tile, TileSize};
use super::{in_channel, participants};
use crate::components::*;
use crate::logic::format::hue_of;
use crate::logic::voice_layout::{
    TILE_ASPECT, TILE_GAP, TileInfo, TileKey, best_grid, focus_tile, order_tiles,
};
use crate::screens::chat::ChatView;
use crate::screens::shell::media;
use crate::state::{ModalKind, use_app};
use crate::t;
use crate::voice::{CallLayout, TrackKind, dom};
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::ChannelKind;
use miackalvin_proto::{ChannelId, Permissions};

#[derive(Clone, Debug, PartialEq, Default)]
struct HeaderInfo {
    name: String,
    topic: Option<String>,
    stage: bool,
    in_guild: bool,
}

/// Main area for a voice or stage channel.
#[component]
pub fn CallView(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let stage = ctx.peek(|s| {
        s.channel(channel)
            .is_some_and(|c| c.kind == ChannelKind::Stage)
    });
    let here = Memo::new(move |_| in_channel(&ctx, channel));
    let root = NodeRef::<leptos::html::Section>::new();
    let chat_open = ctx.voice.chat_open;
    view! {
        <section
            class=if stage { "call call-stage-channel" } else { "call" }
            aria-label=t!("voice.call")
            node_ref=root
            on:pointerdown=move |_| ctx.voice.engine().iter().for_each(|e| e.resume_audio())
        >
            <CallHeader channel=channel root=root here=here/>
            <div class="call-body">
                <div class="call-main">
                    {move || match (here.get(), stage) {
                        (true, true) => view! { <StageView channel=channel/> }.into_any(),
                        (true, false) => view! { <CallGrid channel=channel/> }.into_any(),
                        (false, _) => view! { <CallLobby channel=channel/> }.into_any(),
                    }}
                    <Show when=move || here.get()>
                        <CallControls channel=channel/>
                    </Show>
                </div>
                <Show when=move || chat_open.get()>
                    <aside class="call-chat" aria-label=t!("voice.chat")>
                        <ChatView channel=channel/>
                    </aside>
                </Show>
            </div>
        </section>
    }
}

#[component]
fn CallHeader(
    channel: ChannelId,
    root: NodeRef<leptos::html::Section>,
    here: Memo<bool>,
) -> impl IntoView {
    let ctx = use_app();
    let info = move || {
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel)
                .map(|c| HeaderInfo {
                    name: c.name.clone(),
                    topic: c.topic.clone(),
                    stage: c.kind == ChannelKind::Stage,
                    in_guild: c.guild_id.is_some(),
                })
                .unwrap_or_default()
        })
    };
    let focus = Signal::derive(move || ctx.voice.layout.get() == CallLayout::Focus);
    view! {
        <header class="main-header call-header">
            <IconButton icon=IconName::Menu label="Open navigation" class="mobile-only" on_click=move |_| ctx.ui.nav_open.set(true)/>
            {move || {
                let i = info();
                view! {
                    <div class="channel-title">
                        <Icon name=if i.stage { IconName::Stage } else { IconName::Volume }/>
                        <h1>{i.name.clone()}</h1>
                    </div>
                    <div class="topic" title=i.topic.clone()>{i.topic.clone().unwrap_or_default()}</div>
                }
            }}
            <div class="spacer"></div>
            <Show when=move || here.get() && !info().stage>
                <IconButton
                    icon=IconName::Sliders
                    label=t!("voice.layout.toggle")
                    tooltip_pos="bottom"
                    active=focus
                    on_click=move |_| ctx.voice.layout.update(|l| *l = if *l == CallLayout::Grid { CallLayout::Focus } else { CallLayout::Grid })
                />
            </Show>
            <IconButton
                icon=IconName::Message
                label=t!("voice.chat.toggle")
                tooltip_pos="bottom"
                active=ctx.voice.chat_open
                on_click=move |_| ctx.voice.chat_open.update(|v| *v = !*v)
            />
            <Show when=move || info().in_guild>
                <IconButton icon=IconName::Users label=t!("chat.members") tooltip_pos="bottom" active=ctx.ui.members_open on_click=move |_| ctx.ui.members_open.update(|v| *v = !*v)/>
            </Show>
            <IconButton
                icon=IconName::Monitor
                label=t!("voice.fullscreen")
                tooltip_pos="bottom"
                on_click=move |_| {
                    if let Some(el) = root.get_untracked() {
                        dom::toggle_fullscreen(&el);
                    }
                }
            />
        </header>
    }
}

/// Ordered tiles of a call (participants, their cameras and Go Live streams).
fn use_tiles(channel: ChannelId) -> Memo<Vec<TileKey>> {
    let ctx = use_app();
    Memo::new(move |_| {
        let me = ctx.peek(|s| s.my_user_id());
        let people = ctx.store(Slices::VOICE | Slices::MEMBERS | Slices::USERS, |s| {
            let g = s.channel(channel).and_then(|c| c.guild_id);
            s.voice_participants(channel)
                .iter()
                .map(|v| {
                    (
                        v.user_id,
                        s.display_name(g, v.user_id),
                        v.video,
                        v.streaming,
                    )
                })
                .collect::<Vec<_>>()
        });
        let camera = ctx.voice.camera_on.get();
        let screen = ctx.voice.screen_on.get();
        // The native engine receives no video: everyone is an avatar tile.
        let can_video = ctx.voice.caps.get().video;
        let infos = ctx.voice.remote_tracks.with(|remote| {
            let mut infos = vec![];
            for (u, name, video, streaming) in people {
                let is_me = Some(u) == me;
                let has_video = if is_me {
                    camera
                } else {
                    can_video && video && remote.contains(&(u, TrackKind::Video))
                };
                if streaming || (is_me && screen) {
                    infos.push(TileInfo {
                        key: TileKey::Stream(u),
                        name: name.clone(),
                        is_me,
                        has_video: true,
                    });
                }
                infos.push(TileInfo {
                    key: TileKey::User(u),
                    name,
                    is_me,
                    has_video,
                });
            }
            infos
        });
        order_tiles(infos)
    })
}

/// The video grid / focus layout for a channel we're connected to.
#[component]
pub fn CallGrid(channel: ChannelId, #[prop(optional)] compact: bool) -> impl IntoView {
    let ctx = use_app();
    let tiles = use_tiles(channel);
    let focused = Memo::new(move |_| {
        if ctx.voice.layout.get() != CallLayout::Focus {
            return None;
        }
        let list = tiles.get();
        let watching = ctx.voice.watching.get();
        focus_tile(ctx.voice.pinned.get(), &list, &watching, true).or_else(|| list.first().copied())
    });
    let alone = move || tiles.with(|t| t.len() <= 1);
    view! {
        <div class=if compact { "call-stage compact" } else { "call-stage" }>
            {move || match focused.get() {
                Some(f) => view! { <FocusLayout channel=channel tiles=tiles focused=f/> }.into_any(),
                None => view! { <GridLayout channel=channel tiles=tiles/> }.into_any(),
            }}
            <Show when=move || alone() && !compact>
                <WaitingCard channel=channel/>
            </Show>
        </div>
    }
}

#[component]
fn GridLayout(channel: ChannelId, tiles: Memo<Vec<TileKey>>) -> impl IntoView {
    let size = RwSignal::new((0.0f64, 0.0f64));
    let grid = NodeRef::<leptos::html::Div>::new();
    let observer = StoredValue::new_local(None::<dom::SizeObserver>);
    Effect::new(move |_| {
        if let Some(el) = grid.get()
            && observer.with_value(|o| o.is_none())
        {
            observer.set_value(dom::observe_size(&el, move |w, h| size.set((w, h))));
        }
    });
    let style = move || {
        let (w, h) = size.get();
        let n = tiles.with(|t| t.len());
        let g = best_grid(n, w, h, TILE_GAP, TILE_ASPECT);
        if g.cols == 0 {
            String::new()
        } else {
            format!(
                "--tile-w:{}px;--tile-h:{}px;--gap:{TILE_GAP}px",
                g.tile_w, g.tile_h
            )
        }
    };
    view! {
        <div class="call-grid" node_ref=grid style=style role="list">
            <For each=move || tiles.get() key=|k| *k let:k>
                <Tile key=k channel=channel/>
            </For>
        </div>
    }
}

#[component]
fn FocusLayout(channel: ChannelId, tiles: Memo<Vec<TileKey>>, focused: TileKey) -> impl IntoView {
    let others = move || {
        tiles
            .get()
            .into_iter()
            .filter(|t| *t != focused)
            .collect::<Vec<_>>()
    };
    view! {
        <div class="call-focus">
            <div class="focus-main">
                <Tile key=focused channel=channel size=TileSize::Focus/>
            </div>
            <Show when=move || !others().is_empty()>
                <div class="focus-strip" role="list">
                    <For each=others key=|k| *k let:k>
                        <Tile key=k channel=channel size=TileSize::Strip/>
                    </For>
                </div>
            </Show>
        </div>
    }
}

/// Shown while we're alone in a call.
#[component]
fn WaitingCard(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let guild = ctx.peek(|s| s.channel(channel).and_then(|c| c.guild_id));
    view! {
        <div class="call-waiting" role="status">
            <Icon name=IconName::Users class="icon-sm"/>
            <span>{t!("voice.waiting")}</span>
            {guild.map(|g| view! {
                <Button size=Size::Sm variant=Variant::Secondary icon=IconName::UserPlus on_click=move |_| ctx.ui.modal.set(Some(ModalKind::Invite { guild: g, channel }))>
                    {t!("shell.invite_people")}
                </Button>
            })}
        </div>
    }
}

/// Before joining: who's here + join buttons.
#[component]
fn CallLobby(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let guild = ctx.peek(|s| s.channel(channel).and_then(|c| c.guild_id));
    let stage = ctx.peek(|s| {
        s.channel(channel)
            .is_some_and(|c| c.kind == ChannelKind::Stage)
    });
    let people = move || {
        let ids = participants(&ctx, channel);
        ctx.store(Slices::MEMBERS | Slices::USERS, |s| {
            ids.iter()
                .map(|u| {
                    (
                        *u,
                        s.display_name(guild, *u),
                        s.user(*u)
                            .and_then(|x| x.avatar.as_ref().map(|a| a.key.clone())),
                    )
                })
                .collect::<Vec<_>>()
        })
    };
    let name = move || ctx.store(Slices::CHANNELS, |s| s.channel_name(channel));
    let can_connect = move || {
        ctx.store(Slices::CHANNELS | Slices::ROLES | Slices::GUILDS, |s| {
            s.can(channel, Permissions::CONNECT)
        })
    };
    let full = move || {
        let limit = ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel)
                .and_then(|c| c.user_limit)
                .filter(|l| *l > 0)
        });
        let can_move = ctx.store(Slices::CHANNELS | Slices::ROLES, |s| {
            s.can(channel, Permissions::MOVE_MEMBERS)
        });
        limit.is_some_and(|l| people().len() >= l as usize) && !can_move
    };
    let elsewhere = move || {
        ctx.store(Slices::VOICE | Slices::CHANNELS, |s| {
            s.my_voice_state()
                .and_then(|v| v.channel_id)
                .filter(|c| *c != channel)
                .map(|c| s.channel_name(c))
        })
    };
    let disabled = Signal::derive(move || !can_connect() || full());
    view! {
        <div class="call-lobby">
            <div class="lobby-people" aria-hidden="true">
                {move || {
                    let p = people();
                    if p.is_empty() {
                        view! { <div class="lobby-empty"><Icon name=if stage { IconName::Stage } else { IconName::Volume } class="icon-lg"/></div> }.into_any()
                    } else {
                        p.into_iter().take(8).map(|(u, n, a)| view! {
                            <Avatar name=n src=a.and_then(|k| media(&k)) size=64 hue=hue_of(&u.0) speaking=Signal::derive(move || ctx.voice.speaking.with(|s| s.contains(&u)))/>
                        }).collect_view().into_any()
                    }
                }}
            </div>
            <h2>{name}</h2>
            <p class="muted">{move || {
                let n = people().len();
                match n {
                    0 => t!("voice.lobby.empty").to_string(),
                    1 => t!("voice.lobby.one").to_string(),
                    n => t!("voice.lobby.many", n = n),
                }
            }}</p>
            <div class="row lobby-actions">
                <Button size=Size::Lg icon=IconName::Phone disabled=disabled on_click=move |_| ctx.voice.join(&ctx, guild, channel)>
                    {if stage { t!("voice.stage.join") } else { t!("voice.join") }}
                </Button>
                {(!stage).then(|| view! {
                    <Show when=move || ctx.voice.caps.get().video>
                        <Button size=Size::Lg variant=Variant::Secondary icon=IconName::Video disabled=disabled on_click=move |_| ctx.voice.join_with_video(&ctx, guild, channel)>
                            {t!("voice.join_video")}
                        </Button>
                    </Show>
                })}
            </div>
            {move || (!can_connect()).then(|| view! { <p class="faint">{t!("voice.lobby.no_permission")}</p> })}
            {move || (can_connect() && full()).then(|| view! { <p class="faint">{t!("voice.lobby.full")}</p> })}
            {move || elsewhere().map(|c| view! { <p class="faint">{t!("voice.lobby.elsewhere", channel = c)}</p> })}
        </div>
    }
}

/// DM / group DM: chat with the call docked on top while one is active.
#[component]
pub fn DmCallView(channel: ChannelId) -> impl IntoView {
    view! {
        <div class="dm-call-wrap">
            <DmCallDock channel=channel/>
            <ChatView channel=channel/>
        </div>
    }
}

#[component]
fn DmCallDock(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let here = Memo::new(move |_| in_channel(&ctx, channel));
    let others = Memo::new(move |_| {
        let me = ctx.peek(|s| s.my_user_id());
        participants(&ctx, channel)
            .into_iter()
            .filter(|u| Some(*u) != me)
            .collect::<Vec<_>>()
    });
    let names = move || {
        let ids = others.get();
        ctx.store(Slices::USERS, |s| {
            ids.iter()
                .map(|u| s.display_name(None, *u))
                .collect::<Vec<_>>()
                .join(", ")
        })
    };
    view! {
        {move || {
            if here.get() {
                view! {
                    <div class="dm-call" role="region" aria-label=t!("voice.call")>
                        <CallGrid channel=channel compact=true/>
                        <CallControls channel=channel/>
                    </div>
                }.into_any()
            } else if !others.get().is_empty() {
                view! {
                    <div class="dm-call-banner" role="status">
                        <span class="pulse-dot" aria-hidden="true"></span>
                        <span class="grow ellipsis">{move || t!("voice.dm.in_call", names = names())}</span>
                        <Button size=Size::Sm icon=IconName::Phone on_click=move |_| ctx.voice.join(&ctx, None, channel)>{t!("voice.dm.join")}</Button>
                        <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Video on_click=move |_| ctx.voice.join_with_video(&ctx, None, channel)>{t!("voice.dm.join_video")}</Button>
                    </div>
                }.into_any()
            } else {
                ().into_any()
            }
        }}
    }
}
