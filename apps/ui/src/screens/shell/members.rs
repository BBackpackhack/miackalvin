//! Member list: hoisted role groups, online, offline; role colours
//! (including gradients) and name styles.

use super::media;
use crate::components::*;
use crate::logic::format::{hue_of, name_style};
use crate::state::{Popout, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::rest::MembersQuery;
use miackalvin_proto::{GuildId, UserId};

#[component]
pub fn MemberList(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    // The gateway member list (Subscribe) is lazy; also page members over REST
    // so the list is populated on servers that don't push chunks yet.
    if let Some(c) = ctx.client() {
        leptos::task::spawn_local(async move {
            if let Ok(members) = c
                .http()
                .guild_members(
                    guild,
                    &MembersQuery {
                        limit: Some(1000),
                        ..Default::default()
                    },
                )
                .await
            {
                c.store().mutate(|s| s.insert_members(guild, &members));
            }
        });
    }
    let groups = move || {
        ctx.store(Slices::MEMBERS | Slices::PRESENCES | Slices::ROLES, |s| {
            s.member_groups(guild)
        })
    };
    view! {
        <aside class="members" aria-label=t!("a11y.members")>
            <ScrollArea class="thin" label=t!("a11y.members")>
                {move || groups().into_iter().map(|g| {
                    let offline = g.key == "offline";
                    let title = format!("{} — {}", g.title, g.members.len());
                    view! {
                        <section>
                            <h3 class="member-group-title">{title}</h3>
                            {g.members.into_iter().map(|u| view! { <MemberRow guild=guild user=u offline=offline/> }).collect_view()}
                        </section>
                    }
                }).collect_view()}
            </ScrollArea>
        </aside>
    }
}

#[component]
fn MemberRow(guild: GuildId, user: UserId, offline: bool) -> impl IntoView {
    let ctx = use_app();
    let data = move || {
        ctx.store(
            Slices::MEMBERS | Slices::USERS | Slices::ROLES | Slices::GUILDS,
            |s| {
                let m = s.member(guild, user)?;
                let owner = s.guild(guild).is_some_and(|g| g.guild.owner_id == user);
                Some((
                    m.shown_name().to_string(),
                    m.avatar
                        .as_ref()
                        .or(m.user.avatar.as_ref())
                        .map(|a| a.key.clone()),
                    m.user.name_style.clone(),
                    s.member_color(guild, user),
                    owner,
                    m.user.is_bot(),
                    m.user.avatar_decoration,
                ))
            },
        )
    };
    let status = move || ctx.store(Slices::PRESENCES, |s| s.status(user));
    let custom = move || {
        ctx.store(Slices::PRESENCES, |s| {
            s.presence(user)
                .and_then(|p| p.custom_status.as_ref().and_then(|c| c.text.clone()))
        })
    };
    move || {
        data().map(|(name, avatar, style, role_color, owner, bot, deco)| {
            let (css, cls) = name_style(&style, role_color.as_ref());
            view! {
                <button
                    class=if offline { "member-item offline" } else { "member-item" }
                    on:click=move |ev: web_sys::MouseEvent| {
                        let (x, y) = ev
                            .current_target()
                            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
                            .map(|e| {
                                let r = e.get_bounding_client_rect();
                                (r.left() - 352.0, r.top())
                            })
                            .unwrap_or((ev.client_x() as f64, ev.client_y() as f64));
                        ctx.ui.popout.set(Some(Popout { user, guild: Some(guild), x, y }));
                    }
                    // community: user context menu (profile, friend, block, copy, report)
                    on:contextmenu=move |ev| crate::screens::community::social::open_user_menu(ctx, user, Some(guild), &ev)
                >
                    <Avatar name=name.clone() src=avatar.and_then(|k| media(&k)) size=32 status=Some(status()) hue=hue_of(&user.0) decoration=Signal::derive(move || crate::screens::modals::profile::decoration_url(deco))/>
                    <div class="grow" style="min-width:0">
                        <div class="row" style="gap:4px">
                            <span class=format!("member-name ellipsis {cls}") style=css>{name}</span>
                            {owner.then(|| view! { <span class="crown" data-tooltip="Server owner"><Icon name=IconName::Crown class="icon-xs"/></span> })}
                            {bot.then(|| view! { <span class="bot-tag">"BOT"</span> })}
                            // e2ee: trust shield while an encrypted channel is open
                            <crate::screens::e2ee::MemberShield user=user/>
                        </div>
                        {custom().map(|c| view! { <div class="member-sub ellipsis">{c}</div> })}
                    </div>
                </button>
            }
        })
    }
}
