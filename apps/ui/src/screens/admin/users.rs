//! Instance users (search, pending approvals, disable / enable, admin
//! toggle, delete) and guilds (list, delete).

use super::kit::{Load, TypeToConfirm, load_into, media, render_load};
use crate::components::*;
use crate::logic::{dates, format::file_size, format::hue_of};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::models::{GuildPreview, UserFlags};
use miackalvin_proto::rest::{AdminUpdateUser, AdminUser, AdminUserQuery};
use miackalvin_proto::{GuildId, UserId};

const PAGE: u32 = 50;

#[component]
pub fn Users() -> impl IntoView {
    let ctx = use_app();
    let q = RwSignal::new(String::new());
    let pending = RwSignal::new(false);
    let offset = RwSignal::new(0u32);
    let list = RwSignal::new(Load::<Vec<AdminUser>>::Loading);
    let confirm = RwSignal::new(None::<AdminUser>);
    let fetch = move || {
        let query = AdminUserQuery {
            q: Some(q.get_untracked()).filter(|s| !s.trim().is_empty()),
            offset: Some(offset.get_untracked()),
            pending_only: Some(pending.get_untracked()),
        };
        load_into(ctx, list, move |c| async move {
            c.http().admin_users(&query).await
        });
    };
    fetch();
    let debounce = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
    Effect::new(move |prev: Option<()>| {
        q.track();
        if prev.is_some() {
            debounce.set_value(Some(gloo_timers::callback::Timeout::new(300, move || {
                offset.set(0);
                fetch();
            })));
        }
    });
    let me = ctx.peek(|s| s.my_user_id());
    let patch = move |id: UserId, req: AdminUpdateUser| {
        ctx.spawn("Couldn't update user", move |c| async move {
            let u = c.http().admin_update_user(id, &req).await?;
            list.update(|l| {
                if let Load::Ready(v) = l {
                    if pending.get_untracked() && u.approved {
                        v.retain(|x| x.user.id != id);
                    } else if let Some(x) = v.iter_mut().find(|x| x.user.id == id) {
                        *x = u;
                    }
                }
            });
            Ok(())
        });
    };
    view! {
        <div class="row"><h1 class="grow">{t!("admin.users")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| fetch()/>
        </div>
        <div class="row gs-toolbar" style="flex-wrap:wrap">
            <Input value=q placeholder=t!("admin.user_search").to_string() icon=IconName::Search class="grow"/>
            <Tabs tabs=vec![TabItem::new("all", t!("admin.all")), TabItem::new("pending", t!("admin.pending"))]
                selected=Signal::derive(move || if pending.get() { "pending" } else { "all" })
                on_select=move |id: &'static str| { pending.set(id == "pending"); offset.set(0); fetch(); }/>
        </div>
        {move || render_load(list.get(), move |v: Vec<AdminUser>| {
            if v.is_empty() {
                return view! { <EmptyState title=t!("admin.user_none").to_string() art=EmptyArt::Search/> }.into_any();
            }
            let n = v.len() as u32;
            view! {
                <div class="col" style="gap:6px">
                    {v.into_iter().map(|u| {
                        let id = u.user.id;
                        let is_me = Some(id) == me;
                        let admin = u.user.flags.contains(UserFlags::INSTANCE_ADMIN);
                        let disabled = u.disabled;
                        let approved = u.approved;
                        let u2 = u.clone();
                        view! {
                            <div class="admin-user-row">
                                <Avatar name=u.user.shown_name().to_string() src=u.user.avatar.as_ref().and_then(|a| media(ctx, &a.key)) size=36 hue=hue_of(&id.0)/>
                                <div class="grow" style="min-width:0">
                                    <div class="row" style="gap:6px;flex-wrap:wrap">
                                        <b class="ellipsis">{u.user.shown_name().to_string()}</b>
                                        <span class="faint">{format!("@{}", u.user.username)}</span>
                                        {admin.then(|| view! { <span class="pill-tag accent">{t!("admin.badge_admin")}</span> })}
                                        {u.user.is_bot().then(|| view! { <span class="bot-tag">"BOT"</span> })}
                                        {(!approved).then(|| view! { <span class="pill-tag warn">{t!("admin.badge_pending")}</span> })}
                                        {disabled.then(|| view! { <span class="pill-tag danger">{t!("admin.badge_disabled")}</span> })}
                                    </div>
                                    <div class="faint" style="font-size:.8rem">
                                        {format!("{} · joined {} · {} server(s) · {}", u.email.clone().unwrap_or_else(|| "no email".into()), dates::short_date(dates::local(u.created_at)), u.guild_count, file_size(u.storage_bytes))}
                                    </div>
                                </div>
                                <div class="row admin-actions">
                                    {(!approved).then(|| view! {
                                        <Button size=Size::Sm on_click=move |_| patch(id, AdminUpdateUser { approved: Some(true), ..Default::default() })>{t!("admin.approve")}</Button>
                                    })}
                                    <Button size=Size::Sm variant=Variant::Secondary disabled=Signal::derive(move || is_me)
                                        on_click=move |_| patch(id, AdminUpdateUser { disabled: Some(!disabled), ..Default::default() })>
                                        {if disabled { t!("admin.enable") } else { t!("admin.disable") }}
                                    </Button>
                                    <Button size=Size::Sm variant=Variant::Ghost disabled=Signal::derive(move || is_me)
                                        on_click=move |_| patch(id, AdminUpdateUser { instance_admin: Some(!admin), ..Default::default() })>
                                        {if admin { t!("admin.revoke_admin") } else { t!("admin.make_admin") }}
                                    </Button>
                                    <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true disabled=Signal::derive(move || is_me)
                                        on_click=move |_| confirm.set(Some(u2.clone()))/>
                                </div>
                            </div>
                        }
                    }).collect_view()}
                </div>
                <div class="row pager">
                    <Button size=Size::Sm variant=Variant::Secondary disabled=Signal::derive(move || offset.get() == 0)
                        on_click=move |_| { offset.update(|o| *o = o.saturating_sub(PAGE)); fetch(); }>{t!("admin.prev")}</Button>
                    <span class="faint">{move || format!("{} – {}", offset.get() + 1, offset.get() + n)}</span>
                    <Button size=Size::Sm variant=Variant::Secondary disabled=Signal::derive(move || n < PAGE)
                        on_click=move |_| { offset.update(|o| *o += PAGE); fetch(); }>{t!("admin.next")}</Button>
                </div>
            }.into_any()
        })}
        {move || confirm.get().map(|u| {
            let id = u.user.id;
            view! {
                <TypeToConfirm title=t!("admin.delete_user") body=format!("Permanently delete @{} and all their data? Type the username to confirm.", u.user.username)
                    expected=u.user.username.clone() confirm_label=t!("admin.delete")
                    on_confirm=Callback::new(move |_| ctx.spawn("Couldn't delete user", move |c| async move {
                        c.http().admin_delete_user(id).await?;
                        list.update(|l| if let Load::Ready(v) = l { v.retain(|x| x.user.id != id) });
                        Ok(())
                    }))
                    on_close=Callback::new(move |_| confirm.set(None))/>
            }
        })}
    }
}

#[component]
pub fn Guilds() -> impl IntoView {
    let ctx = use_app();
    let list = RwSignal::new(Load::<Vec<GuildPreview>>::Loading);
    let reload = move || load_into(ctx, list, |c| async move { c.http().admin_guilds().await });
    reload();
    let filter = RwSignal::new(String::new());
    let confirm = RwSignal::new(None::<(GuildId, String)>);
    view! {
        <div class="row"><h1 class="grow">{t!("admin.guilds")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/>
        </div>
        <div class="row gs-toolbar"><Input value=filter placeholder=t!("common.search").to_string() icon=IconName::Search class="grow"/></div>
        {move || render_load(list.get(), move |v: Vec<GuildPreview>| {
            let q = filter.get().to_lowercase();
            let v: Vec<GuildPreview> = v.into_iter().filter(|g| q.is_empty() || g.name.to_lowercase().contains(&q)).collect();
            if v.is_empty() {
                return view! { <EmptyState title=t!("admin.guild_none").to_string()/> }.into_any();
            }
            v.into_iter().map(|g| {
                let id = g.id;
                let name = g.name.clone();
                view! {
                    <div class="admin-user-row">
                        <Avatar name=g.name.clone() src=g.icon.as_ref().and_then(|a| media(ctx, &a.key)) size=36 hue=hue_of(&id.0)/>
                        <div class="grow" style="min-width:0">
                            <b class="ellipsis">{g.name.clone()}</b>
                            <div class="faint" style="font-size:.8rem">{format!("{} members · {} online · {}", g.member_count, g.online_count, g.description.clone().unwrap_or_default())}</div>
                        </div>
                        <IconButton icon=IconName::Copy label=t!("admin.copy_id") small=true on_click=move |_| super::kit::copy(ctx, &id.to_string())/>
                        <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true on_click=move |_| confirm.set(Some((id, name.clone())))/>
                    </div>
                }
            }).collect_view().into_any()
        })}
        {move || confirm.get().map(|(id, name)| view! {
            <TypeToConfirm title=t!("admin.delete_guild") body=format!("Delete “{name}” for everyone? Type its name to confirm.")
                expected=name.clone() confirm_label=t!("admin.delete")
                on_confirm=Callback::new(move |_| ctx.spawn("Couldn't delete guild", move |c| async move {
                    c.http().admin_delete_guild(id).await?;
                    list.update(|l| if let Load::Ready(v) = l { v.retain(|x| x.id != id) });
                    Ok(())
                }))
                on_close=Callback::new(move |_| confirm.set(None))/>
        })}
    }
}
