//! Channel sidebar (guild) and DM sidebar (home).

use super::media;
use crate::components::*;
use crate::logic::format::hue_of;
use crate::state::{AppCtx, ModalKind, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{Channel, ChannelKind};
use miackalvin_proto::{ChannelId, GuildId};

pub fn channel_icon(c: &Channel) -> IconName {
    match c.kind {
        ChannelKind::Voice => IconName::Volume,
        ChannelKind::Stage => IconName::Stage,
        ChannelKind::Announcement => IconName::Megaphone,
        ChannelKind::Forum => IconName::Forum,
        ChannelKind::PublicThread | ChannelKind::PrivateThread => IconName::Thread,
        ChannelKind::Dm | ChannelKind::GroupDm => IconName::At,
        _ if c.e2ee => IconName::Lock,
        _ => IconName::Hash,
    }
}

const TREE_SLICES: Slices = Slices::CHANNELS.union(Slices::ROLES).union(Slices::GUILDS);

#[component]
pub fn GuildSidebar(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let tree = move || ctx.store(TREE_SLICES, |s| s.channel_tree(guild));
    let info = move || {
        ctx.store(Slices::GUILDS, |s| {
            s.guild(guild).map(|g| {
                (
                    g.guild.name.clone(),
                    g.guild.banner.as_ref().map(|b| b.key.clone()),
                )
            })
        })
    };
    let open_menu = move |ev: web_sys::MouseEvent| {
        let mut entries = vec![];
        if let Some(ch) = ctx.peek(|s| s.default_channel(guild)) {
            entries.push(MenuEntry::item(
                t!("shell.invite_people"),
                IconName::UserPlus,
                move || {
                    ctx.ui
                        .modal
                        .set(Some(ModalKind::Invite { guild, channel: ch }))
                },
            ));
        }
        // ── admin workstream: server settings / channel creation ──
        let (gperms, is_owner) = ctx.peek(|s| {
            (
                s.guild_permissions(guild),
                s.guild(guild)
                    .is_some_and(|g| Some(g.guild.owner_id) == s.my_user_id()),
            )
        });
        if crate::screens::guild_settings::can_open(gperms, is_owner) {
            entries.push(MenuEntry::item(
                t!("shell.server_settings"),
                IconName::Settings,
                move || crate::screens::guild_settings::open(ctx, guild, "overview"),
            ));
        }
        if gperms.contains(miackalvin_proto::permissions::Permissions::MANAGE_CHANNELS) {
            entries.push(MenuEntry::item(
                t!("shell.create_channel"),
                IconName::Plus,
                move || {
                    ctx.ui.modal.set(Some(ModalKind::CreateChannel {
                        guild,
                        parent: None,
                        category: false,
                    }))
                },
            ));
            entries.push(MenuEntry::item(
                t!("cs.create_category"),
                IconName::Folder,
                move || {
                    ctx.ui.modal.set(Some(ModalKind::CreateChannel {
                        guild,
                        parent: None,
                        category: true,
                    }))
                },
            ));
        }
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::item(
            t!("shell.copy_id"),
            IconName::Copy,
            move || {
                crate::platform::copy_to_clipboard(&guild.to_string());
                ctx.toaster.success(t!("common.copied"));
            },
        ));
        let owner = ctx.peek(|s| {
            s.guild(guild)
                .is_some_and(|g| Some(g.guild.owner_id) == s.my_user_id())
        });
        if !owner {
            entries.push(MenuEntry::danger(
                t!("shell.leave_server"),
                IconName::LogOut,
                move || ctx.ui.modal.set(Some(ModalKind::LeaveGuild(guild))),
            ));
        }
        let rect_target = ev.current_target();
        let (x, y) = rect_target
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
            .map(|e| {
                let r = e.get_bounding_client_rect();
                (r.left() + 8.0, r.bottom() + 4.0)
            })
            .unwrap_or((ev.client_x() as f64, ev.client_y() as f64));
        ctx.ui
            .context_menu
            .set(Some(ContextMenuState { x, y, entries }));
    };
    view! {
        {move || {
            let (name, banner) = info().unwrap_or_default();
            let header = view! {
                <button class="sidebar-header" aria-haspopup="menu" on:click=open_menu>
                    <span class="title">{name.clone()}</span>
                    <Icon name=IconName::ChevronDown class="icon-sm"/>
                </button>
            };
            match banner.and_then(|k| media(&k)) {
                Some(src) => view! {
                    <div class="guild-banner" style=format!("background-image:url('{src}')")>{header}</div>
                }.into_any(),
                None => header.into_any(),
            }
        }}
        <ScrollArea class="channel-list thin" label=t!("a11y.channels")>
            {move || {
                let groups = tree();
                if groups.is_empty() {
                    return view! { <p class="faint" style="padding:16px;font-size:.88rem">{t!("shell.no_channels")}</p> }.into_any();
                }
                groups.into_iter().map(|g| {
                    let cat = g.category.clone();
                    let channels = g.channels;
                    match cat {
                        None => view! { <ul role="list" style="list-style:none;margin:0;padding:0">{channels.into_iter().map(|c| view! { <li><ChannelRow channel=c/></li> }).collect_view()}</ul> }.into_any(),
                        Some(cat) => view! { <Category category=cat channels=channels/> }.into_any(),
                    }
                }).collect_view().into_any()
            }}
        </ScrollArea>
    }
}

#[component]
fn Category(category: Channel, channels: Vec<Channel>) -> impl IntoView {
    let ctx = use_app();
    let id = category.id;
    let category_guild = category.guild_id;
    let collapsed = move || ctx.ui.collapsed.with(|c| c.contains(&id));
    let selected = ctx.ui.channel;
    let channels = StoredValue::new(channels);
    view! {
        <div role="group" aria-label=category.name.clone()>
            <button
                class=move || format!("{}{}", if collapsed() { "channel-category collapsed" } else { "channel-category" }, crate::screens::channel_settings::dnd::row_class(id))
                aria-expanded=move || if collapsed() { "false" } else { "true" }
                on:click=move |_| ctx.ui.collapsed.update(|c| { if !c.remove(&id) { c.insert(id); } })
                // ── admin workstream: context menu + drag-and-drop ──
                on:contextmenu=move |ev| crate::screens::channel_settings::open_menu(ctx, id, &ev)
                draggable=move || if crate::screens::channel_settings::dnd::can_drag(ctx, category_guild) { "true" } else { "false" }
                on:dragstart=move |ev| crate::screens::channel_settings::dnd::start(&ev, id, true)
                on:dragend=move |_| crate::screens::channel_settings::dnd::end()
                on:dragover=move |ev| crate::screens::channel_settings::dnd::over(&ev, id, true)
                on:drop=move |ev| if let Some(g) = category_guild { crate::screens::channel_settings::dnd::drop(ctx, &ev, g, id, true) }
            >
                <Icon name=IconName::ChevronDown class="icon-xs chev"/>
                <span class="ellipsis">{category.name.clone()}</span>
            </button>
            <ul role="list" style="list-style:none;margin:0;padding:0">
                {move || {
                    let hide = collapsed();
                    let sel = selected.get();
                    channels.with_value(|chs| {
                        chs.iter()
                            .filter(|c| !hide || Some(c.id) == sel || ctx.peek(|s| s.is_unread(c.id)) || ctx.peek(|s| !s.voice_participants(c.id).is_empty()))
                            .map(|c| view! { <li><ChannelRow channel=c.clone()/></li> })
                            .collect_view()
                    })
                }}
            </ul>
        </div>
    }
}

#[component]
fn ChannelRow(channel: Channel) -> impl IntoView {
    let ctx = use_app();
    let id = channel.id;
    let guild = channel.guild_id;
    let is_voice = channel.kind.is_voice() && !channel.kind.is_private();
    let icon = channel_icon(&channel);
    let badge = move || {
        ctx.store(Slices::READ_STATES | Slices::CHANNELS, |s| {
            s.channel_badge(id)
        })
    };
    let selected = move || ctx.ui.channel.get() == Some(id);
    let name = channel.name.clone();
    let click = move |_| {
        if is_voice {
            let in_it = ctx.peek(|s| s.my_voice_state().and_then(|v| v.channel_id)) == Some(id);
            if !in_it {
                ctx.voice.join(&ctx, guild, id);
            } else {
                ctx.open_channel(id);
            }
        } else {
            ctx.open_channel(id);
        }
    };
    let invite = move |ev: web_sys::MouseEvent| {
        ev.stop_propagation();
        if let Some(g) = guild {
            ctx.ui.modal.set(Some(ModalKind::Invite {
                guild: g,
                channel: id,
            }));
        }
    };
    view! {
        <button
            class=move || {
                let b = badge();
                format!(
                    "channel-item{}{}{}",
                    if selected() { " selected" } else { "" },
                    if b.unread && !is_voice { " unread" } else { "" },
                    crate::screens::channel_settings::dnd::row_class(id)
                )
            }
            aria-current=move || selected().then_some("page")
            on:click=click
            on:dblclick=move |_| if is_voice { ctx.open_channel(id) }
            // ── admin workstream: context menu + drag-and-drop ──
            on:contextmenu=move |ev| crate::screens::channel_settings::open_menu(ctx, id, &ev)
            draggable=move || if crate::screens::channel_settings::dnd::can_drag(ctx, guild) { "true" } else { "false" }
            on:dragstart=move |ev| crate::screens::channel_settings::dnd::start(&ev, id, false)
            on:dragend=move |_| crate::screens::channel_settings::dnd::end()
            on:dragover=move |ev| crate::screens::channel_settings::dnd::over(&ev, id, false)
            on:drop=move |ev| if let Some(g) = guild { crate::screens::channel_settings::dnd::drop(ctx, &ev, g, id, false) }
        >
            <Icon name=icon class="icon-sm"/>
            <span class="name">{name}</span>
            <span class="channel-actions">
                {(!is_voice).then(|| view! {
                    <span class="icon-btn icon-btn-sm" role="button" tabindex="-1" aria-label=t!("shell.invite_people") on:click=invite>
                        <Icon name=IconName::UserPlus class="icon-sm"/>
                    </span>
                })}
                // ── admin workstream: edit channel ──
                {move || crate::screens::channel_settings::can_edit(ctx, id).then(|| view! {
                    <span class="icon-btn icon-btn-sm" role="button" tabindex="-1" aria-label=t!("cs.edit_channel")
                        on:click=move |ev: web_sys::MouseEvent| { ev.stop_propagation(); crate::screens::channel_settings::open_settings(ctx, id, "overview"); }>
                        <Icon name=IconName::Settings class="icon-sm"/>
                    </span>
                })}
            </span>
            <Badge count=Signal::derive(move || badge().mentions)/>
        </button>
        {is_voice.then(|| view! { <VoiceParticipants channel=id/> })}
    }
}

#[component]
fn VoiceParticipants(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let list = move || {
        ctx.store(Slices::VOICE | Slices::MEMBERS | Slices::USERS, |s| {
            let g = s.channel(channel).and_then(|c| c.guild_id);
            s.voice_participants(channel)
                .into_iter()
                .map(|v| {
                    let u = s.user(v.user_id);
                    (
                        v.user_id,
                        s.display_name(g, v.user_id),
                        u.and_then(|u| u.avatar.as_ref().map(|a| a.key.clone())),
                        v.self_mute || v.mute,
                        v.self_deaf || v.deaf,
                        v.streaming,
                    )
                })
                .collect::<Vec<_>>()
        })
    };
    view! {
        <Show when=move || !list().is_empty()>
            <div class="voice-participants" role="list">
                {move || list().into_iter().map(|(uid, name, avatar, muted, deaf, live)| {
                    let speaking = Signal::derive(move || ctx.voice.speaking.with(|s| s.contains(&uid)));
                    view! {
                        <div class="voice-participant" role="listitem">
                            <Avatar name=name.clone() src=avatar.and_then(|k| media(&k)) size=22 hue=hue_of(&uid.0) speaking=speaking/>
                            <span class="grow ellipsis">{name}</span>
                            {live.then(|| view! { <span class="pill-tag" style="background:var(--danger);color:#fff">"LIVE"</span> })}
                            {muted.then(|| view! { <Icon name=IconName::MicOff class="icon-xs"/> })}
                            {deaf.then(|| view! { <Icon name=IconName::HeadphonesOff class="icon-xs"/> })}
                        </div>
                    }
                }).collect_view()}
            </div>
        </Show>
    }
}

#[component]
pub fn DmSidebar() -> impl IntoView {
    let ctx = use_app();
    let dms = move || {
        ctx.store(Slices::CHANNELS | Slices::USERS, |s| {
            s.private_channels()
                .into_iter()
                .map(|c| c.id)
                .collect::<Vec<_>>()
        })
    };
    let friends_selected = move || ctx.ui.channel.get().is_none();
    let pending = move || {
        ctx.store(Slices::RELATIONSHIPS, |s| {
            s.relationships()
                .filter(|r| r.kind == miackalvin_proto::models::RelationshipKind::IncomingRequest)
                .count() as u32
        })
    };
    view! {
        <div class="sidebar-header" style="padding:0 8px">
            <button class="dm-search grow" on:click=move |_| ctx.ui.palette.set(true)>{t!("shell.find_conversation")}</button>
        </div>
        <ScrollArea class="channel-list thin" label=t!("shell.direct_messages")>
            <button
                class=move || if friends_selected() { "channel-item dm-item selected" } else { "channel-item dm-item" }
                on:click=move |_| ctx.open_home()
            >
                <Icon name=IconName::Users/>
                <span class="name">{t!("shell.friends")}</span>
                <Badge count=Signal::derive(pending) label="pending requests"/>
            </button>
            <div class="sidebar-section">
                <span>{t!("shell.direct_messages")}</span>
                <IconButton icon=IconName::Plus label="New message" small=true on_click=move |_| ctx.ui.palette.set(true)/>
            </div>
            <For each=dms key=|c| *c let:c>
                <DmRow channel=c/>
            </For>
        </ScrollArea>
    }
}

pub fn dm_peer(ctx: &AppCtx, channel: ChannelId) -> Option<miackalvin_proto::models::User> {
    ctx.store(Slices::CHANNELS | Slices::USERS, |s| {
        let me = s.my_user_id();
        s.channel(channel)
            .and_then(|c| c.recipients.iter().find(|u| Some(u.id) != me).cloned())
    })
}

#[component]
fn DmRow(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let name = move || {
        ctx.store(Slices::CHANNELS | Slices::USERS, |s| {
            s.channel_name(channel)
        })
    };
    let group = move || {
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel)
                .map(|c| c.kind == ChannelKind::GroupDm)
                .unwrap_or(false)
        })
    };
    let members = move || {
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel).map(|c| c.recipients.len()).unwrap_or(0)
        })
    };
    let peer = move || dm_peer(&ctx, channel);
    let status = move || {
        if group() {
            None
        } else {
            peer().map(|u| ctx.store(Slices::PRESENCES, |s| s.status(u.id)))
        }
    };
    let badge = move || {
        ctx.store(Slices::READ_STATES | Slices::CHANNELS, |s| {
            s.channel_badge(channel)
        })
    };
    let selected = move || ctx.ui.channel.get() == Some(channel);
    view! {
        <button
            class=move || format!(
                "channel-item dm-item{}{}",
                if selected() { " selected" } else { "" },
                if badge().unread { " unread" } else { "" }
            )
            on:click=move |_| ctx.open_channel(channel)
        >
            {move || {
                let p = peer();
                let avatar = p.as_ref().and_then(|u| u.avatar.as_ref().map(|a| a.key.clone())).and_then(|k| media(&k));
                let hue = p.as_ref().map(|u| hue_of(&u.id.0)).unwrap_or_else(|| hue_of(&channel.0));
                view! { <Avatar name=name() src=avatar size=32 status=status() hue=hue/> }
            }}
            <span class="name">
                <div class="ellipsis">{name}</div>
                <Show when=group><div class="sub">{move || format!("{} members", members())}</div></Show>
            </span>
            <Badge count=Signal::derive(move || { let b = badge(); if b.mentions > 0 { b.mentions } else { u32::from(b.unread) } })/>
        </button>
    }
}
