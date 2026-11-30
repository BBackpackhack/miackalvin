//! Guild rail: home/DMs, guilds and folders with unread pills and mention
//! badges, add-server and explore actions.

use super::media;
use crate::components::*;
use crate::logic::format::{hue_of, initials};
use crate::state::{AppCtx, ModalKind, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::{RailItem, Slices};
use miackalvin_proto::GuildId;

const BADGE_SLICES: Slices = Slices::READ_STATES
    .union(Slices::CHANNELS)
    .union(Slices::ROLES)
    .union(Slices::GUILDS);

#[component]
pub fn GuildRail() -> impl IntoView {
    let ctx = use_app();
    let items = move || ctx.store(Slices::GUILDS | Slices::SETTINGS, |s| s.rail_items());
    let home_badge = move || ctx.store(Slices::READ_STATES | Slices::CHANNELS, |s| s.dm_badge());
    let home_selected = move || ctx.ui.guild.get().is_none();
    view! {
        <nav class="rail" aria-label=t!("a11y.servers")>
            <div class=move || format!("rail-item{}", if home_selected() { " selected" } else { "" })>
                <span class="rail-pill"></span>
                <button
                    class="rail-btn rail-home"
                    aria-label=t!("shell.home")
                    data-tooltip=t!("shell.direct_messages")
                    data-tooltip-pos="right"
                    aria-current=move || home_selected().then_some("page")
                    on:click=move |_| ctx.open_home()
                >
                    <LogoMark size=30/>
                    {move || {
                        let b = home_badge();
                        (b.mentions > 0).then(|| view! { <Badge count=b.mentions/> })
                    }}
                </button>
            </div>
            <div class="rail-sep" role="separator"></div>
            <For
                each=items
                key=|i| match i {
                    RailItem::Guild(g) => format!("g{g}"),
                    RailItem::Folder { index, guilds, .. } => format!("f{index}-{}", guilds.len()),
                }
                let:item
            >
                {match item {
                    RailItem::Guild(g) => view! { <RailGuild guild=g/> }.into_any(),
                    RailItem::Folder { index, name, color, guilds } => view! {
                        <RailFolder index=index name=name color=color.map(|c| c.to_css()) guilds=guilds/>
                    }.into_any(),
                }}
            </For>
            <RailAction icon=IconName::Plus label=t!("shell.add_guild") on_click=move || ctx.ui.modal.set(Some(ModalKind::CreateGuild))/>
            // community: full discovery page
            <RailAction icon=IconName::Compass label=t!("shell.discover") on_click=crate::screens::community::open_discovery/>
        </nav>
    }
}

#[component]
fn RailAction(icon: IconName, label: &'static str, on_click: impl Fn() + 'static) -> impl IntoView {
    view! {
        <div class="rail-item">
            <span class="rail-pill"></span>
            <button class="rail-btn action" aria-label=label data-tooltip=label data-tooltip-pos="right" on:click=move |_| on_click()>
                <Icon name=icon/>
            </button>
        </div>
    }
}

fn guild_menu(ctx: AppCtx, g: GuildId) -> Vec<MenuEntry> {
    let mut v = vec![MenuEntry::item(
        t!("shell.mark_read"),
        IconName::Check,
        move || {
            let unread: Vec<_> = ctx.peek(|s| {
                s.channels()
                    .filter(|c| c.guild_id == Some(g) && s.is_unread(c.id))
                    .map(|c| c.id)
                    .collect()
            });
            if let Some(c) = ctx.client() {
                leptos::task::spawn_local(async move {
                    for ch in unread {
                        let _ = c.ack(ch).await;
                    }
                });
            }
        },
    )];
    if let Some(ch) = ctx.peek(|s| s.default_channel(g)) {
        v.push(MenuEntry::item(
            t!("shell.invite_people"),
            IconName::UserPlus,
            move || {
                ctx.ui.modal.set(Some(ModalKind::Invite {
                    guild: g,
                    channel: ch,
                }))
            },
        ));
    }
    v.push(MenuEntry::Separator);
    v.push(MenuEntry::item(
        t!("shell.copy_id"),
        IconName::Copy,
        move || {
            crate::platform::copy_to_clipboard(&g.to_string());
            ctx.toaster.success(t!("common.copied"));
        },
    ));
    let owner = ctx.peek(|s| {
        s.guild(g)
            .map(|x| Some(x.guild.owner_id) == s.my_user_id())
            .unwrap_or(false)
    });
    if !owner {
        v.push(MenuEntry::danger(
            t!("shell.leave_server"),
            IconName::LogOut,
            move || ctx.ui.modal.set(Some(ModalKind::LeaveGuild(g))),
        ));
    }
    v
}

/// Icon tile for a guild (image or initials).
#[component]
pub fn GuildIcon(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let info = move || {
        ctx.store(Slices::GUILDS, |s| {
            s.guild(guild).map(|g| {
                (
                    g.guild.name.clone(),
                    g.guild.icon.as_ref().map(|i| i.key.clone()),
                )
            })
        })
    };
    move || {
        let (name, icon) = info().unwrap_or_default();
        match icon.and_then(|k| media(&k)) {
            Some(src) => view! { <img src=src alt="" draggable="false"/> }.into_any(),
            None => view! {
                <span class="rail-initials" style=format!("--hue:{}", hue_of(&guild.0))>{initials(&name)}</span>
            }
            .into_any(),
        }
    }
}

#[component]
fn RailGuild(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let name = move || {
        ctx.store(Slices::GUILDS, |s| {
            s.guild(guild)
                .map(|g| g.guild.name.clone())
                .unwrap_or_default()
        })
    };
    let badge = move || ctx.store(BADGE_SLICES, |s| s.guild_badge(guild));
    let selected = move || ctx.ui.guild.get() == Some(guild);
    view! {
        <div class=move || {
            let b = badge();
            format!(
                "rail-item{}{}",
                if selected() { " selected" } else { "" },
                if b.unread { " unread" } else { "" }
            )
        }>
            <span class="rail-pill"></span>
            <button
                class="rail-btn"
                aria-label=move || {
                    let b = badge();
                    let mut l = name();
                    if b.mentions > 0 {
                        l.push_str(&format!(", {} mentions", b.mentions));
                    } else if b.unread {
                        l.push_str(", unread messages");
                    }
                    l
                }
                data-tooltip=name
                data-tooltip-pos="right"
                aria-current=move || selected().then_some("page")
                on:click=move |_| ctx.open_guild(guild)
                on:contextmenu=move |ev: web_sys::MouseEvent| {
                    ev.prevent_default();
                    ctx.ui.context_menu.set(Some(ContextMenuState {
                        x: ev.client_x() as f64,
                        y: ev.client_y() as f64,
                        entries: guild_menu(ctx, guild),
                    }));
                }
            >
                <GuildIcon guild=guild/>
                <Badge count=Signal::derive(move || badge().mentions)/>
            </button>
        </div>
    }
}

#[component]
fn RailFolder(
    index: usize,
    name: String,
    color: Option<String>,
    guilds: Vec<GuildId>,
) -> impl IntoView {
    let ctx = use_app();
    let open = move || ctx.ui.open_folders.with(|f| f.contains(&index));
    let toggle = move |_| {
        ctx.ui.open_folders.update(|f| {
            if !f.remove(&index) {
                f.insert(index);
            }
        })
    };
    let gl = StoredValue::new(guilds);
    let badge = move || {
        ctx.store(BADGE_SLICES, |s| {
            gl.with_value(|g| {
                let mut b = miackalvin_client_core::store::Badge::default();
                for x in g {
                    let gb = s.guild_badge(*x);
                    b.unread |= gb.unread;
                    b.mentions += gb.mentions;
                }
                b
            })
        })
    };
    let label = if name.is_empty() {
        "Folder".to_string()
    } else {
        name
    };
    let style = color.map(|c| format!("--folder-color:{c}"));
    view! {
        <div class=move || format!("rail-item{}", if badge().unread && !open() { " unread" } else { "" })>
            <span class="rail-pill"></span>
            <div class=move || if open() { "rail-folder open" } else { "rail-folder" } style=style>
                <button
                    class="rail-folder-btn"
                    aria-label=label.clone()
                    aria-expanded=move || if open() { "true" } else { "false" }
                    data-tooltip=label.clone()
                    data-tooltip-pos="right"
                    on:click=toggle
                >
                    {move || if open() {
                        view! { <Icon name=IconName::Folder/> }.into_any()
                    } else {
                        gl.with_value(|g| g.iter().take(4).map(|x| view! { <span class="mini"><GuildIcon guild=*x/></span> }).collect_view()).into_any()
                    }}
                </button>
                <Show when=open>
                    {gl.with_value(|g| g.iter().map(|x| view! { <RailGuild guild=*x/> }).collect_view())}
                </Show>
            </div>
        </div>
    }
}
