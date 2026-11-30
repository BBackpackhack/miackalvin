//! Members: search + paginate (`GET /guilds/{id}/members`), and per-member
//! moderation: roles, nickname, timeout (preset durations), kick and ban
//! (with a delete-messages window). Every control is gated by permission and
//! role hierarchy, with the reason shown.

use super::roles::RoleBadge;
use crate::components::*;
use crate::logic::admin::{BAN_DELETE_WINDOWS, TIMEOUT_PRESETS};
use crate::logic::admin_perms::{self, Actor};
use crate::logic::{dates, format::hue_of};
use crate::screens::admin::kit::{Load, guild_roles, media, my_actor};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::Member;
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::rest::{
    BanRequest, MembersQuery, Patch, ReasonBody, UpdateMemberRequest, UpdateSelfMemberRequest,
};
use miackalvin_proto::{GuildId, UserId, limits};

const PAGE: u32 = 50;

#[component]
pub fn Members(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let query = RwSignal::new(String::new());
    let list = RwSignal::new(Load::<Vec<Member>>::Loading);
    let more = RwSignal::new(false);
    let open = RwSignal::new(None::<UserId>);
    let generation = RwSignal::new(0u64);

    let fetch = move |append: bool| {
        let Some(c) = ctx.client() else { return };
        let q = query.get_untracked();
        let after = if append {
            list.with_untracked(|l| l.ready().and_then(|v| v.last().map(|m| m.user.id)))
        } else {
            None
        };
        let gen_now = generation.get_untracked().wrapping_add(1);
        generation.set(gen_now);
        if !append {
            list.set(Load::Loading);
        }
        leptos::task::spawn_local(async move {
            let req = MembersQuery {
                after,
                limit: Some(PAGE),
                query: (!q.trim().is_empty()).then(|| q.trim().to_string()),
            };
            let r = c.http().guild_members(guild, &req).await;
            if generation.try_get_untracked() != Some(gen_now) {
                return; // superseded by a newer search
            }
            match r {
                Ok(page) => {
                    let _ = more.try_set(page.len() as u32 == PAGE);
                    c.store().mutate(|s| s.insert_members(guild, &page));
                    let _ = list.try_update(|l| match (append, l) {
                        (true, Load::Ready(v)) => v.extend(page),
                        (_, l) => *l = Load::Ready(page),
                    });
                }
                Err(e) => {
                    let _ = list.try_set(Load::Failed(e.user_message()));
                }
            }
        });
    };
    fetch(false);
    // Debounced search.
    let debounce = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
    Effect::new(move |prev: Option<()>| {
        query.track();
        if prev.is_some() {
            debounce.set_value(Some(gloo_timers::callback::Timeout::new(300, move || {
                fetch(false)
            })));
        }
    });
    let update_local = move |m: Member| {
        list.update(|l| {
            if let Load::Ready(v) = l
                && let Some(slot) = v.iter_mut().find(|x| x.user.id == m.user.id)
            {
                *slot = m;
            }
        });
    };
    let remove_local = move |u: UserId| {
        list.update(|l| {
            if let Load::Ready(v) = l {
                v.retain(|x| x.user.id != u);
            }
        });
        open.set(None);
    };

    view! {
        <h1>{t!("gs.members")}</h1>
        <div class="row gs-toolbar">
            <Input value=query placeholder=t!("gs.member_search").to_string() icon=IconName::Search class="grow"/>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| fetch(false)/>
        </div>
        {move || match list.get() {
            Load::Loading => view! { <div class="col"><Skeleton height="56px"/><Skeleton height="56px"/><Skeleton height="56px"/></div> }.into_any(),
            Load::Failed(e) => view! { <div class="form-error">{e}</div> }.into_any(),
            Load::Ready(v) if v.is_empty() => view! { <EmptyState title=t!("gs.member_none").to_string() art=EmptyArt::Search/> }.into_any(),
            Load::Ready(v) => view! {
                <div class="member-table" role="list">
                    {v.into_iter().map(|m| {
                        let uid = m.user.id;
                        view! {
                            <MemberRow guild=guild member=m expanded=Signal::derive(move || open.get() == Some(uid))
                                on_toggle=Callback::new(move |_| open.update(|o| *o = if *o == Some(uid) { None } else { Some(uid) }))
                                on_updated=Callback::new(update_local)
                                on_removed=Callback::new(remove_local)/>
                        }
                    }).collect_view()}
                </div>
                <Show when=move || more.get()>
                    <div class="row" style="justify-content:center;padding:12px">
                        <Button variant=Variant::Secondary on_click=move |_| fetch(true)>{t!("admin.load_more")}</Button>
                    </div>
                </Show>
            }.into_any(),
        }}
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Timeout,
    Kick,
    Ban,
}

#[component]
fn MemberRow(
    guild: GuildId,
    member: Member,
    expanded: Signal<bool>,
    on_toggle: Callback<()>,
    on_updated: Callback<Member>,
    on_removed: Callback<UserId>,
) -> impl IntoView {
    let ctx = use_app();
    let m = RwSignal::new(member);
    let uid = m.with_untracked(|m| m.user.id);
    let roles = Signal::derive(move || guild_roles(ctx, guild));
    let me = Signal::derive(move || my_actor(ctx, guild));
    let owner = move || {
        ctx.store(miackalvin_client_core::store::Slices::GUILDS, |s| {
            s.guild(guild).map(|g| g.guild.owner_id)
        })
    };
    let target = Signal::derive(move || {
        let rs = roles.get();
        owner().map(|o| m.with(|m| Actor::new(guild, o, &rs, m, chrono::Utc::now())))
    });
    let lock = move |p: Permissions| -> Option<&'static str> {
        match (me.get(), target.get()) {
            (Some(a), Some(t)) => admin_perms::member_action_lock(&a, &t, p),
            _ => Some("Loading…"),
        }
    };
    let dialog = RwSignal::new(None::<Dialog>);
    let nick = RwSignal::new(m.with_untracked(|m| m.nickname.clone().unwrap_or_default()));
    let name = m.with_untracked(|m| m.shown_name().to_string());
    let name_sv = StoredValue::new(name.clone());
    let username = m.with_untracked(|m| m.user.username.clone());
    let avatar = m.with_untracked(|m| m.user.avatar.as_ref().and_then(|a| media(ctx, &a.key)));
    let joined = m.with_untracked(|m| dates::short_date(dates::local(m.joined_at)));
    let bot = m.with_untracked(|m| m.user.is_bot());
    let timed_out = move || m.with(|m| m.timeout_until.filter(|t| *t > chrono::Utc::now()));
    let is_me = move || ctx.peek(|s| s.my_user_id()) == Some(uid);

    let save_nick = move |_| {
        let v = nick.get_untracked().trim().to_string();
        let patch = if v.is_empty() {
            Patch::Clear
        } else {
            Patch::Set(v)
        };
        ctx.spawn("Couldn't change nickname", move |c| async move {
            let updated = if is_me() {
                c.http()
                    .update_self_member(
                        guild,
                        &UpdateSelfMemberRequest {
                            nickname: patch,
                            ..Default::default()
                        },
                    )
                    .await?
            } else {
                c.http()
                    .update_member(
                        guild,
                        uid,
                        &UpdateMemberRequest {
                            nickname: patch,
                            ..Default::default()
                        },
                    )
                    .await?
            };
            c.store().apply(&Event::MemberUpdate(updated.clone()));
            m.set(updated.clone());
            on_updated.run(updated);
            ctx.toaster.success(t!("admin.saved"));
            Ok(())
        });
    };
    let toggle_role = move |rid: miackalvin_proto::RoleId, on: bool| {
        ctx.spawn("Couldn't change roles", move |c| async move {
            if on {
                c.http().add_member_role(guild, uid, rid).await?;
            } else {
                c.http().remove_member_role(guild, uid, rid).await?;
            }
            let fresh = c.http().guild_member(guild, uid).await?;
            c.store().apply(&Event::MemberUpdate(fresh.clone()));
            m.set(fresh.clone());
            on_updated.run(fresh);
            Ok(())
        });
    };
    let clear_timeout = move |_| {
        ctx.spawn("Couldn't remove timeout", move |c| async move {
            let updated = c
                .http()
                .update_member(
                    guild,
                    uid,
                    &UpdateMemberRequest {
                        timeout_until: Patch::Clear,
                        ..Default::default()
                    },
                )
                .await?;
            m.set(updated.clone());
            on_updated.run(updated);
            Ok(())
        });
    };
    let nick_lock = move || {
        if is_me() {
            None
        } else {
            lock(Permissions::MANAGE_NICKNAMES)
        }
    };

    view! {
        <div class=move || if expanded.get() { "gm-item open" } else { "gm-item" } role="listitem">
            <button class="member-summary" aria-expanded=move || if expanded.get() { "true" } else { "false" } on:click=move |_| on_toggle.run(())>
                <Avatar name=name.clone() src=avatar size=36 hue=hue_of(&uid.0)/>
                <div class="grow" style="min-width:0">
                    <div class="row" style="gap:6px">
                        <span class="member-name ellipsis">{name.clone()}</span>
                        {bot.then(|| view! { <span class="bot-tag">"BOT"</span> })}
                        {move || timed_out().map(|t| view! { <span class="pill-tag warn" title=format!("Until {}", dates::full(dates::local(t)))><Icon name=IconName::Moon class="icon-xs"/>{t!("gs.timed_out")}</span> })}
                    </div>
                    <div class="faint ellipsis" style="font-size:.8rem">{format!("@{username} · joined {joined}")}</div>
                </div>
                <div class="member-roles">
                    {move || {
                        let rs = roles.get();
                        m.with(|m| m.roles.clone()).into_iter().filter_map(|id| rs.iter().find(|r| r.id == id).cloned()).take(3).map(|r| view! { <RoleBadge role=r/> }).collect_view()
                    }}
                </div>
                <Icon name=IconName::ChevronDown class="icon-sm chev"/>
            </button>
            <Show when=move || expanded.get()>
                <div class="member-detail">
                    <div class="col" style="gap:8px">
                        <h4>{t!("gs.member_nickname")}</h4>
                        <div class="row">
                            <Input value=nick placeholder=name_sv.get_value() maxlength=limits::NICKNAME_MAX class="grow" disabled=Signal::derive(move || nick_lock().is_some())/>
                            <Button size=Size::Sm variant=Variant::Secondary disabled=Signal::derive(move || nick_lock().is_some()) on_click=save_nick>{t!("settings.save")}</Button>
                        </div>
                        {move || nick_lock().map(|w| view! { <p class="perm-lock"><Icon name=IconName::Lock class="icon-xs"/>{w}</p> })}
                    </div>
                    <div class="col" style="gap:6px">
                        <h4>{t!("gs.roles")}</h4>
                        <div class="member-role-grid">
                            {move || {
                                let a = me.get();
                                roles.get().into_iter().filter(|r| !r.id.is_everyone_of(guild)).map(|r| {
                                    let rid = r.id;
                                    let why = a.as_ref().and_then(|a| admin_perms::assign_lock(a, &r)).or_else(|| (a.is_none()).then_some("Loading…"));
                                    let has = m.with(|m| m.roles.contains(&rid));
                                    view! {
                                        <label class=if why.is_some() { "role-check locked" } else { "role-check" } title=why.unwrap_or("")>
                                            <input type="checkbox" prop:checked=has disabled=why.is_some()
                                                on:change=move |ev| toggle_role(rid, event_target_checked(&ev))/>
                                            <RoleBadge role=r/>
                                        </label>
                                    }
                                }).collect_view()
                            }}
                        </div>
                    </div>
                    <div class="row member-actions" style="flex-wrap:wrap">
                        {move || match timed_out() {
                            Some(_) => view! {
                                <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Moon disabled=Signal::derive(move || lock(Permissions::MODERATE_MEMBERS).is_some()) on_click=clear_timeout>{t!("gs.timeout_remove")}</Button>
                            }.into_any(),
                            None => view! {
                                <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Moon disabled=Signal::derive(move || lock(Permissions::MODERATE_MEMBERS).is_some()) on_click=move |_| dialog.set(Some(Dialog::Timeout))>{t!("gs.timeout")}</Button>
                            }.into_any(),
                        }}
                        <Button size=Size::Sm variant=Variant::DangerGhost icon=IconName::LogOut disabled=Signal::derive(move || lock(Permissions::KICK_MEMBERS).is_some()) on_click=move |_| dialog.set(Some(Dialog::Kick))>{t!("gs.kick")}</Button>
                        <Button size=Size::Sm variant=Variant::Danger icon=IconName::Alert disabled=Signal::derive(move || lock(Permissions::BAN_MEMBERS).is_some()) on_click=move |_| dialog.set(Some(Dialog::Ban))>{t!("gs.ban")}</Button>
                        <Button size=Size::Sm variant=Variant::Ghost icon=IconName::User on_click=move |_| ctx.ui.popout.set(Some(crate::state::Popout { user: uid, guild: Some(guild), x: 420.0, y: 160.0 }))>{t!("gs.view_profile")}</Button>
                        <Button size=Size::Sm variant=Variant::Ghost icon=IconName::Copy on_click=move |_| crate::screens::admin::kit::copy(ctx, &uid.to_string())>{t!("admin.copy_id")}</Button>
                    </div>
                    {move || {
                        let w = lock(Permissions::empty());
                        w.map(|w| view! { <p class="perm-lock"><Icon name=IconName::Lock class="icon-xs"/>{w}</p> })
                    }}
                </div>
            </Show>
            {move || dialog.get().map(|d| {
                let close = Callback::new(move |_| dialog.set(None));
                match d {
                    Dialog::Timeout => view! { <TimeoutDialog guild=guild user=uid name=name_sv.get_value() on_close=close on_done=Callback::new(move |mm: Member| { m.set(mm.clone()); on_updated.run(mm); })/> }.into_any(),
                    Dialog::Kick => view! { <KickDialog guild=guild user=uid name=name_sv.get_value() on_close=close on_done=Callback::new(move |_| on_removed.run(uid))/> }.into_any(),
                    Dialog::Ban => view! { <BanDialog guild=guild user=uid name=name_sv.get_value() on_close=close on_done=Callback::new(move |_| on_removed.run(uid))/> }.into_any(),
                }
            })}
        </div>
    }
}

#[component]
fn TimeoutDialog(
    guild: GuildId,
    user: UserId,
    name: String,
    on_close: Callback<()>,
    on_done: Callback<Member>,
) -> impl IntoView {
    let ctx = use_app();
    let secs = RwSignal::new(TIMEOUT_PRESETS[1].1);
    let reason = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let submit = move |_| {
        let until = chrono::Utc::now() + chrono::Duration::seconds(secs.get_untracked() as i64);
        let r = reason.get_untracked();
        busy.set(true);
        ctx.spawn("Couldn't time out member", move |c| async move {
            let res = c
                .http()
                .update_member(
                    guild,
                    user,
                    &UpdateMemberRequest {
                        timeout_until: Patch::Set(until),
                        reason: (!r.trim().is_empty()).then(|| r.trim().to_string()),
                        ..Default::default()
                    },
                )
                .await;
            busy.set(false);
            let m = res?;
            on_done.run(m);
            on_close.run(());
            ctx.toaster.success(t!("gs.timeout_done"));
            Ok(())
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=format!("Time out {name}") subtitle=t!("gs.timeout.body").to_string()>
            <div class="modal-body col">
                <div class="option-cards compact" role="radiogroup" aria-label=t!("gs.timeout")>
                    {TIMEOUT_PRESETS.iter().map(|(label, s)| {
                        let s = *s;
                        view! {
                            <button type="button" class="option-card" role="radio" aria-checked=move || if secs.get() == s { "true" } else { "false" } on:click=move |_| secs.set(s)>
                                <span class="t">{*label}</span>
                            </button>
                        }
                    }).collect_view()}
                </div>
                <Input value=reason label=t!("gs.reason") placeholder=t!("gs.reason.placeholder").to_string() maxlength=512usize/>
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=submit>{t!("gs.timeout")}</Button>
            </div>
        </Modal>
    }
}

#[component]
fn KickDialog(
    guild: GuildId,
    user: UserId,
    name: String,
    on_close: Callback<()>,
    on_done: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let reason = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let submit = move |_| {
        let r = reason.get_untracked();
        busy.set(true);
        ctx.spawn("Couldn't kick member", move |c| async move {
            let res = c
                .http()
                .kick_member(
                    guild,
                    user,
                    &ReasonBody {
                        reason: (!r.trim().is_empty()).then(|| r.trim().to_string()),
                    },
                )
                .await;
            busy.set(false);
            res?;
            on_done.run(());
            on_close.run(());
            Ok(())
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=format!("Kick {name}")>
            <div class="modal-body col">
                <p class="muted">{t!("gs.kick.body")}</p>
                <Input value=reason label=t!("gs.reason") maxlength=512usize/>
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button variant=Variant::Danger loading=busy on_click=submit>{t!("gs.kick")}</Button>
            </div>
        </Modal>
    }
}

#[component]
fn BanDialog(
    guild: GuildId,
    user: UserId,
    name: String,
    on_close: Callback<()>,
    on_done: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let reason = RwSignal::new(String::new());
    let window = RwSignal::new(0u32);
    let busy = RwSignal::new(false);
    let submit = move |_| {
        let r = reason.get_untracked();
        let w = window.get_untracked();
        busy.set(true);
        ctx.spawn("Couldn't ban member", move |c| async move {
            let res = c
                .http()
                .ban(
                    guild,
                    user,
                    &BanRequest {
                        reason: (!r.trim().is_empty()).then(|| r.trim().to_string()),
                        delete_message_secs: w,
                    },
                )
                .await;
            busy.set(false);
            res?;
            on_done.run(());
            on_close.run(());
            Ok(())
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=format!("Ban {name}")>
            <div class="modal-body col">
                <p class="muted">{t!("gs.ban.body")}</p>
                <Select label=t!("gs.ban_delete")
                    value=Signal::derive(move || window.get().to_string())
                    options=BAN_DELETE_WINDOWS.iter().map(|(l, s)| (s.to_string(), l.to_string())).collect()
                    on_change=move |v: String| window.set(v.parse().unwrap_or(0))/>
                <Input value=reason label=t!("gs.reason") maxlength=512usize/>
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button variant=Variant::Danger loading=busy on_click=submit>{t!("gs.ban")}</Button>
            </div>
        </Modal>
    }
}
