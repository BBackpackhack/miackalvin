//! Voice overlays rendered once at the shell root ([`VoiceOverlayHost`]):
//! the participant menu (local volume 0–200 %, local mute, soundboard mute,
//! Go Live watch, pin, and permission-gated moderation: server mute /
//! deafen, stage speaker management, move, disconnect), the soundboard
//! popover and the incoming DM call card.

use super::soundboard::SoundboardPanel;
use crate::components::*;
use crate::logic::format::hue_of;
use crate::logic::voice_layout::TileKey;
use crate::logic::voice_settings::{percent, toggle_in};
use crate::screens::shell::media;
use crate::state::{ModalKind, SettingsSection, use_app};
use crate::t;
use crate::voice::{CallLayout, ParticipantMenu};
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::ChannelKind;
use miackalvin_proto::{ChannelId, Permissions};

#[component]
pub fn VoiceOverlayHost() -> impl IntoView {
    let ctx = use_app();
    view! {
        {move || ctx.voice.menu.get().map(|m| view! { <ParticipantMenuView menu=m/> })}
        {move || ctx.voice.soundboard.get().map(|(x, y)| {
            let close = Callback::new(move |_| ctx.voice.soundboard.set(None));
            view! {
                <Popover x=x y=y - 470.0 width=360.0 height_hint=460.0 on_close=close class="soundboard-popover">
                    <SoundboardPanel on_close=close/>
                </Popover>
            }
        })}
        {move || ctx.voice.incoming.get().map(|c| view! { <IncomingCall channel=c/> })}
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Target {
    name: String,
    username: String,
    avatar: Option<String>,
    guild: Option<miackalvin_proto::GuildId>,
    stage: bool,
    connected_here: bool,
    server_muted: bool,
    server_deaf: bool,
    suppressed: bool,
    streaming: bool,
}

#[component]
fn ParticipantMenuView(menu: ParticipantMenu) -> impl IntoView {
    let ctx = use_app();
    let ParticipantMenu {
        user,
        channel,
        x,
        y,
    } = menu;
    let close = Callback::new(move |_| ctx.voice.menu.set(None));
    let is_me = ctx.peek(|s| s.my_user_id()) == Some(user);
    let target = Memo::new(move |_| {
        ctx.store(
            Slices::VOICE | Slices::USERS | Slices::MEMBERS | Slices::CHANNELS,
            |s| {
                let ch = s.channel(channel);
                let guild = ch.and_then(|c| c.guild_id);
                let v = s.voice_state(user);
                let u = s.user(user);
                Target {
                    name: s.display_name(guild, user),
                    username: u.map(|u| u.username.clone()).unwrap_or_default(),
                    avatar: u.and_then(|u| u.avatar.as_ref().map(|a| a.key.clone())),
                    guild,
                    stage: ch.is_some_and(|c| c.kind == ChannelKind::Stage),
                    connected_here: v.is_some_and(|v| v.channel_id == Some(channel)),
                    server_muted: v.is_some_and(|v| v.mute),
                    server_deaf: v.is_some_and(|v| v.deaf),
                    suppressed: v.is_some_and(|v| v.suppress),
                    streaming: v.is_some_and(|v| v.streaming),
                }
            },
        )
    });
    let perms = Memo::new(move |_| {
        ctx.store(Slices::CHANNELS | Slices::ROLES | Slices::GUILDS, |s| {
            s.channel_permissions(channel)
        })
    });
    let can = move |p: Permissions| perms.with(|x| x.contains(p));
    let volume = Signal::derive(move || ctx.voice.prefs.with(|p| p.user_volume(user)));
    let local_muted = move || ctx.voice.prefs.with(|p| p.is_locally_muted(user));
    let sb_muted = move || {
        ctx.voice
            .prefs
            .with(|p| p.soundboard_muted_users.contains(&user))
    };
    let watching = move || ctx.voice.watching.with(|w| w.contains(&user));
    let my_channel = move || ctx.voice.current_channel(&ctx);
    let show_moves = RwSignal::new(false);
    let move_targets = move || {
        let Some(g) = target.with(|t| t.guild) else {
            return vec![];
        };
        ctx.store(Slices::CHANNELS | Slices::ROLES | Slices::GUILDS, |s| {
            s.channel_tree(g)
                .into_iter()
                .flat_map(|grp| grp.channels)
                .filter(|c| {
                    matches!(c.kind, ChannelKind::Voice | ChannelKind::Stage)
                        && c.id != channel
                        && s.can(c.id, Permissions::MOVE_MEMBERS)
                })
                .map(|c| (c.id, c.name.clone(), c.kind == ChannelKind::Stage))
                .collect::<Vec<_>>()
        })
    };
    let item = move |icon: IconName,
                     label: String,
                     danger: bool,
                     f: Box<dyn Fn() + Send + Sync>| {
        let f = StoredValue::new(f);
        view! {
            <button type="button" role="menuitem" class=if danger { "menu-item danger" } else { "menu-item" } on:click=move |_| f.with_value(|f| { f(); close.run(()); })>
                <Icon name=icon class="icon-sm"/>
                <span>{label}</span>
            </button>
        }
    };
    view! {
        <Popover x=x y=y width=260.0 height_hint=440.0 on_close=close class="voice-menu">
            {move || {
                let tg = target.get();
                let pinned = ctx.voice.pinned.get() == Some(TileKey::User(user));
                let in_call_view = my_channel() == Some(channel) && ctx.ui.channel.get() == Some(channel);
                let guild = tg.guild;
                view! {
                    <div class="vm-head">
                        <Avatar name=tg.name.clone() src=tg.avatar.clone().and_then(|k| media(&k)) size=36 hue=hue_of(&user.0)/>
                        <div class="vm-names">
                            <strong class="ellipsis">{tg.name.clone()}</strong>
                            <span class="ellipsis">{format!("@{}", tg.username)}</span>
                        </div>
                    </div>
                    <div class="menu" role="menu">
                        {(!is_me).then(|| view! {
                            <div class="vm-volume">
                                <span class="vm-label">{t!("voice.menu.volume")}</span>
                                <Slider value=volume min=0.0 max=2.0 step=0.01 label=t!("voice.menu.volume") format=percent on_input=move |v: f32| ctx.voice.set_user_volume(&ctx, user, v)/>
                            </div>
                            <label class="menu-item vm-check">
                                <Icon name=IconName::Volume class="icon-sm"/>
                                <span>{t!("voice.menu.local_mute")}</span>
                                <input type="checkbox" prop:checked=local_muted on:change=move |_| ctx.voice.toggle_local_mute(&ctx, user)/>
                            </label>
                            <label class="menu-item vm-check">
                                <Icon name=IconName::Sparkles class="icon-sm"/>
                                <span>{t!("voice.menu.mute_soundboard")}</span>
                                <input type="checkbox" prop:checked=sb_muted on:change=move |_| ctx.voice.update_prefs(&ctx, |p| { toggle_in(&mut p.soundboard_muted_users, user); })/>
                            </label>
                        })}
                        {(tg.streaming && !is_me && my_channel() == Some(channel)).then(|| {
                            if watching() {
                                item(IconName::X, t!("voice.live.stop_watching").into(), false, Box::new(move || ctx.voice.watch(user, false)))
                            } else {
                                item(IconName::Eye, t!("voice.live.watch").into(), false, Box::new(move || ctx.voice.watch(user, true)))
                            }
                        })}
                        {in_call_view.then(|| item(
                            IconName::Pin,
                            if pinned { t!("voice.tile.unpin") } else { t!("voice.tile.pin") }.into(),
                            false,
                            Box::new(move || {
                                if ctx.voice.pinned.get_untracked() == Some(TileKey::User(user)) {
                                    ctx.voice.pinned.set(None);
                                    ctx.voice.layout.set(CallLayout::Grid);
                                } else {
                                    ctx.voice.pinned.set(Some(TileKey::User(user)));
                                    ctx.voice.layout.set(CallLayout::Focus);
                                }
                            }),
                        ))}
                        {item(IconName::User, t!("user.profile").into(), false, Box::new(move || ctx.ui.modal.set(Some(ModalKind::Profile { user, guild }))))}
                        {is_me.then(|| item(IconName::Settings, t!("settings.voice").into(), false, Box::new(move || ctx.ui.settings.set(Some(SettingsSection::Voice)))))}
                        {guild.filter(|_| tg.connected_here).map(|g| {
                            let mute = can(Permissions::MUTE_MEMBERS);
                            let deafen = can(Permissions::DEAFEN_MEMBERS);
                            let moves = can(Permissions::MOVE_MEMBERS);
                            let any = mute || deafen || moves;
                            view! {
                                {any.then(|| view! { <div class="menu-sep" role="separator"></div><div class="vm-section">{t!("voice.menu.moderation")}</div> })}
                                {(tg.stage && mute).then(|| if tg.suppressed {
                                    item(IconName::Mic, t!("voice.stage.invite").into(), false, Box::new(move || ctx.voice.set_suppress(&ctx, g, Some(user), false)))
                                } else {
                                    item(IconName::Users, t!("voice.stage.to_audience").into(), false, Box::new(move || ctx.voice.set_suppress(&ctx, g, Some(user), true)))
                                })}
                                {mute.then(|| {
                                    let on = tg.server_muted;
                                    item(IconName::MicOff, if on { t!("voice.menu.server_unmute") } else { t!("voice.menu.server_mute") }.into(), !on, Box::new(move || ctx.voice.server_mute(&ctx, g, user, !on)))
                                })}
                                {deafen.then(|| {
                                    let on = tg.server_deaf;
                                    item(IconName::HeadphonesOff, if on { t!("voice.menu.server_undeafen") } else { t!("voice.menu.server_deafen") }.into(), !on, Box::new(move || ctx.voice.server_deafen(&ctx, g, user, !on)))
                                })}
                                {moves.then(|| view! {
                                    <button type="button" role="menuitem" class="menu-item" aria-expanded=move || if show_moves.get() { "true" } else { "false" } on:click=move |_| show_moves.update(|v| *v = !*v)>
                                        <Icon name=IconName::ChevronRight class="icon-sm"/>
                                        <span>{t!("voice.menu.move_to")}</span>
                                    </button>
                                    <Show when=move || show_moves.get()>
                                        <div class="vm-moves">
                                            {move || {
                                                let list = move_targets();
                                                if list.is_empty() {
                                                    return view! { <p class="faint vm-empty">{t!("voice.menu.no_channels")}</p> }.into_any();
                                                }
                                                list.into_iter().map(|(cid, name, stage)| {
                                                    item(if stage { IconName::Stage } else { IconName::Volume }, name, false, Box::new(move || ctx.voice.move_member(&ctx, g, user, Some(cid))))
                                                }).collect_view().into_any()
                                            }}
                                        </div>
                                    </Show>
                                    {item(IconName::PhoneOff, t!("voice.menu.disconnect").into(), true, Box::new(move || ctx.voice.move_member(&ctx, g, user, None)))}
                                })}
                            }
                        })}
                    </div>
                }
            }}
        </Popover>
    }
}

/// "X is calling" card for DM calls we're not part of.
#[component]
fn IncomingCall(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let info = move || {
        ctx.store(Slices::VOICE | Slices::CHANNELS | Slices::USERS, |s| {
            let me = s.my_user_id();
            let caller = s
                .voice_participants(channel)
                .iter()
                .map(|v| v.user_id)
                .find(|u| Some(*u) != me);
            let user = caller.and_then(|u| s.user(u));
            (
                s.channel_name(channel),
                user.map(|u| u.shown_name().to_string()).unwrap_or_default(),
                user.and_then(|u| u.avatar.as_ref().map(|a| a.key.clone())),
                caller.map(|u| hue_of(&u.0)).unwrap_or_default(),
            )
        })
    };
    let accept = move |video: bool| {
        ctx.voice.incoming.set(None);
        if video {
            ctx.voice.join_with_video(&ctx, None, channel);
        } else {
            ctx.voice.join(&ctx, None, channel);
        }
        ctx.open_channel(channel);
    };
    view! {
        <div class="incoming-call" role="alertdialog" aria-label=t!("voice.incoming")>
            {move || {
                let (name, caller, avatar, hue) = info();
                view! {
                    <div class="ringing"><Avatar name=caller.clone() src=avatar.and_then(|k| media(&k)) size=56 hue=hue/></div>
                    <div class="ic-text">
                        <strong class="ellipsis">{if caller.is_empty() { name.clone() } else { caller.clone() }}</strong>
                        <span class="ellipsis">{t!("voice.incoming")}</span>
                    </div>
                }
            }}
            <div class="ic-actions">
                <button type="button" class="call-btn accept" aria-label=t!("voice.dm.join") data-tooltip=t!("voice.dm.join") on:click=move |_| accept(false)>
                    <Icon name=IconName::Phone/>
                </button>
                <button type="button" class="call-btn accept" aria-label=t!("voice.dm.join_video") data-tooltip=t!("voice.dm.join_video") on:click=move |_| accept(true)>
                    <Icon name=IconName::Video/>
                </button>
                <button type="button" class="call-btn leave" aria-label=t!("voice.dismiss") data-tooltip=t!("voice.dismiss") on:click=move |_| ctx.voice.incoming.set(None)>
                    <Icon name=IconName::X/>
                </button>
            </div>
        </div>
    }
}
