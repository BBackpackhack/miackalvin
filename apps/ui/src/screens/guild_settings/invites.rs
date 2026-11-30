//! Invites (list, create with expiry / max uses, copy, revoke) and bans
//! (list, search, unban).

use crate::components::*;
use crate::logic::admin::{INVITE_EXPIRY, INVITE_USES, uses_label};
use crate::logic::{dates, format::hue_of};
use crate::screens::admin::kit::{ChannelSelect, Load, copy, load_into, media, render_load};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{Ban, Channel, ChannelKind, Invite};
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::rest::CreateInviteRequest;
use miackalvin_proto::{ChannelId, GuildId};

pub fn invite_link(code: &str) -> String {
    format!("{}/invite/{code}", crate::platform::origin())
}

fn invitable(c: &Channel) -> bool {
    !matches!(c.kind, ChannelKind::Category)
}

#[component]
pub fn Invites(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let list = RwSignal::new(Load::<Vec<Invite>>::Loading);
    let reload = move || {
        load_into(ctx, list, move |c| async move {
            c.http().guild_invites(guild).await
        })
    };
    reload();
    let creating = RwSignal::new(false);
    let channel_name = move |id: Option<ChannelId>| {
        id.map(|c| ctx.store(Slices::CHANNELS, |s| s.channel_name(c)))
            .unwrap_or_else(|| "—".into())
    };
    view! {
        <div class="row"><h1 class="grow">{t!("gs.invites")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/>
            <Button icon=IconName::Plus on_click=move |_| creating.set(true)>{t!("gs.invite_create")}</Button>
        </div>
        <p class="muted gs-lead">{t!("gs.invites.body")}</p>
        {move || render_load(list.get(), move |v: Vec<Invite>| {
            if v.is_empty() {
                return view! { <EmptyState title=t!("gs.invite_none").to_string()/> }.into_any();
            }
            let now = crate::platform::local_now();
            view! {
                <div class="admin-table invites" role="table">
                    <div class="admin-tr head" role="row">
                        <span>{t!("gs.invite_code")}</span><span>{t!("gs.invite_channel")}</span><span>{t!("gs.invite_inviter")}</span>
                        <span>{t!("gs.invite_uses")}</span><span>{t!("gs.invite_expires")}</span><span></span>
                    </div>
                    {v.into_iter().map(|i| {
                        let code = i.code.clone();
                        let code2 = i.code.clone();
                        view! {
                            <div class="admin-tr" role="row">
                                <span class="mono">{i.code.clone()}</span>
                                <span class="ellipsis">{format!("#{}", channel_name(i.channel_id))}</span>
                                <span class="ellipsis">{i.inviter.as_ref().map(|u| u.shown_name().to_string()).unwrap_or_else(|| "—".into())}</span>
                                <span>{match i.max_uses { Some(m) if m > 0 => format!("{} / {m}", i.uses), _ => i.uses.to_string() }}</span>
                                <span>{i.expires_at.map(|t| dates::relative(dates::local(t), now)).unwrap_or_else(|| t!("gs.never").to_string())}</span>
                                <span class="row" style="justify-content:flex-end;gap:4px">
                                    <IconButton icon=IconName::Copy label=t!("gs.invite_copy") small=true on_click=move |_| copy(ctx, &invite_link(&code))/>
                                    <IconButton icon=IconName::Trash label=t!("gs.invite_revoke") small=true danger=true on_click=move |_| {
                                        let code = code2.clone();
                                        ctx.spawn("Couldn't revoke invite", move |c| async move {
                                            c.http().delete_invite(&code).await?;
                                            list.update(|l| if let Load::Ready(v) = l { v.retain(|x| x.code != code) });
                                            Ok(())
                                        });
                                    }/>
                                </span>
                            </div>
                        }
                    }).collect_view()}
                </div>
            }.into_any()
        })}
        <Show when=move || creating.get()>
            <CreateInvite guild=guild on_close=Callback::new(move |_| creating.set(false))
                on_created=Callback::new(move |i: Invite| list.update(|l| if let Load::Ready(v) = l { v.insert(0, i) }))/>
        </Show>
    }
}

#[component]
pub fn CreateInvite(
    guild: GuildId,
    on_close: Callback<()>,
    on_created: Callback<Invite>,
    #[prop(optional)] channel: Option<ChannelId>,
) -> impl IntoView {
    let ctx = use_app();
    let default_channel = channel.or_else(|| ctx.peek(|s| s.default_channel(guild)));
    let chan = RwSignal::new(default_channel);
    let expiry = RwSignal::new(604_800u32);
    let uses = RwSignal::new(0u32);
    let busy = RwSignal::new(false);
    let created = RwSignal::new(None::<Invite>);
    let can = move |c: ChannelId| {
        ctx.store(Slices::CHANNELS | Slices::ROLES, |s| {
            s.can(c, Permissions::CREATE_INVITE)
        })
    };
    let submit = move |_| {
        let Some(ch) = chan.get_untracked() else {
            return;
        };
        let req = CreateInviteRequest {
            max_age_secs: Some(expiry.get_untracked()),
            max_uses: Some(uses.get_untracked()),
        };
        busy.set(true);
        ctx.spawn("Couldn't create invite", move |c| async move {
            let r = c.http().create_invite(ch, &req).await;
            busy.set(false);
            let i = r?;
            created.set(Some(i.clone()));
            on_created.run(i);
            Ok(())
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=t!("gs.invite_create").to_string()>
            {move || match created.get() {
                Some(i) => {
                    let link = invite_link(&i.code);
                    let l2 = link.clone();
                    view! {
                        <div class="modal-body col">
                            <p class="muted">{t!("gs.invite_ready")}</p>
                            <div class="copy-field"><code class="grow ellipsis">{link}</code>
                                <Button size=Size::Sm on_click=move |_| copy(ctx, &l2)>{t!("common.copy")}</Button></div>
                        </div>
                        <div class="modal-footer"><Button on_click=move |_| on_close.run(())>{t!("common.done")}</Button></div>
                    }.into_any()
                }
                None => view! {
                    <div class="modal-body col">
                        <ChannelSelect guild=guild label=t!("gs.invite_channel") filter=invitable none_label=t!("admin.choose")
                            value=Signal::derive(move || chan.get()) on_change=Callback::new(move |v| chan.set(v))/>
                        {move || chan.get().filter(|c| !can(*c)).map(|_| view! { <p class="perm-lock"><Icon name=IconName::Lock class="icon-xs"/>{t!("gs.invite_no_perm")}</p> })}
                        <Select label=t!("gs.invite_expires")
                            value=Signal::derive(move || expiry.get().to_string())
                            options=INVITE_EXPIRY.iter().map(|(l, s)| (s.to_string(), l.to_string())).collect()
                            on_change=move |v: String| expiry.set(v.parse().unwrap_or(604_800))/>
                        <Select label=t!("gs.invite_max_uses")
                            value=Signal::derive(move || uses.get().to_string())
                            options=INVITE_USES.iter().map(|n| (n.to_string(), uses_label(*n))).collect()
                            on_change=move |v: String| uses.set(v.parse().unwrap_or(0))/>
                    </div>
                    <div class="modal-footer">
                        <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                        <Button loading=busy disabled=Signal::derive(move || !chan.get().is_some_and(can)) on_click=submit>{t!("gs.invite_generate")}</Button>
                    </div>
                }.into_any(),
            }}
        </Modal>
    }
}

#[component]
pub fn Bans(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let list = RwSignal::new(Load::<Vec<Ban>>::Loading);
    let reload = move || {
        load_into(
            ctx,
            list,
            move |c| async move { c.http().bans(guild).await },
        )
    };
    reload();
    let filter = RwSignal::new(String::new());
    view! {
        <div class="row"><h1 class="grow">{t!("gs.bans")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/>
        </div>
        <p class="muted gs-lead">{t!("gs.bans.body")}</p>
        <div class="row gs-toolbar"><Input value=filter placeholder=t!("gs.ban_search").to_string() icon=IconName::Search class="grow"/></div>
        {move || render_load(list.get(), move |v: Vec<Ban>| {
            let q = filter.get().to_lowercase();
            let v: Vec<Ban> = v.into_iter().filter(|b| q.is_empty() || b.user.username.contains(&q) || b.user.shown_name().to_lowercase().contains(&q)).collect();
            if v.is_empty() {
                return view! { <EmptyState title=t!("gs.ban_none").to_string()/> }.into_any();
            }
            v.into_iter().map(|b| {
                let uid = b.user.id;
                let mod_name = ctx.store(Slices::USERS | Slices::MEMBERS, |s| s.display_name(Some(guild), b.moderator_id));
                view! {
                    <div class="ban-row">
                        <Avatar name=b.user.shown_name().to_string() src=b.user.avatar.as_ref().and_then(|a| media(ctx, &a.key)) size=36 hue=hue_of(&uid.0)/>
                        <div class="grow" style="min-width:0">
                            <div class="member-name">{b.user.shown_name().to_string()}<span class="faint">{format!(" @{}", b.user.username)}</span></div>
                            <div class="faint" style="font-size:.82rem">
                                {format!("Banned by {mod_name} · {}", dates::short_date(dates::local(b.created_at)))}
                                {b.reason.clone().map(|r| format!(" · “{r}”"))}
                            </div>
                        </div>
                        <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| ctx.spawn("Couldn't unban", move |c| async move {
                            c.http().unban(guild, uid).await?;
                            list.update(|l| if let Load::Ready(v) = l { v.retain(|x| x.user.id != uid) });
                            ctx.toaster.success(t!("gs.unbanned"));
                            Ok(())
                        })>{t!("gs.unban")}</Button>
                    </div>
                }
            }).collect_view().into_any()
        })}
    }
}
