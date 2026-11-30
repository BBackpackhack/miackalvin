//! Social extras: new DM / group DM, group members (add/remove/leave/rename),
//! closing DMs, block/unblock and friend requests from profiles, user /
//! channel / DM context menus, and the report dialog.

use super::{CI, CIcon, CModal, Panel, community, nav, show_menu};
use crate::components::*;
use crate::logic::format::hue_of;
use crate::screens::shell::media;
use crate::state::{AppCtx, ModalKind, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::e2ee::E2eeStatus;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{ChannelKind, RelationshipKind, ReportTarget, User};
use miackalvin_proto::rest::{
    CreateDmRequest, CreateReportRequest, FriendRequest, SetRelationshipRequest,
    UpdateChannelRequest,
};
use miackalvin_proto::{ChannelId, GuildId, UserId, limits};
use std::collections::HashSet;

// ── relationships ──────────────────────────────────────────────────────────

pub fn block(ctx: AppCtx, user: UserId) {
    ctx.spawn("Couldn't block user", move |c| async move {
        c.http()
            .set_relationship(
                user,
                &SetRelationshipRequest {
                    kind: RelationshipKind::Blocked,
                },
            )
            .await?;
        ctx.toaster.success(t!("cm.social.blocked"));
        Ok(())
    });
}

pub fn unblock(ctx: AppCtx, user: UserId) {
    ctx.spawn("Couldn't unblock user", move |c| async move {
        c.http().remove_relationship(user).await?;
        c.store()
            .apply(&Event::RelationshipRemove { user_id: user });
        ctx.toaster.success(t!("cm.social.unblocked"));
        Ok(())
    });
}

fn friend_request(ctx: AppCtx, username: String) {
    ctx.spawn("Couldn't send friend request", move |c| async move {
        c.http()
            .send_friend_request(&FriendRequest {
                username: username.clone(),
            })
            .await?;
        ctx.toaster
            .success(t!("home.add_friend.sent", name = username));
        Ok(())
    });
}

fn accept_friend(ctx: AppCtx, user: UserId) {
    ctx.spawn("Couldn't accept request", move |c| async move {
        c.http()
            .set_relationship(
                user,
                &SetRelationshipRequest {
                    kind: RelationshipKind::Friend,
                },
            )
            .await
    });
}

fn remove_friend(ctx: AppCtx, user: UserId) {
    ctx.spawn("Couldn't remove friend", move |c| async move {
        c.http().remove_relationship(user).await?;
        c.store()
            .apply(&Event::RelationshipRemove { user_id: user });
        Ok(())
    });
}

fn report_user(user: &User) {
    community().open(CModal::Report {
        target: ReportTarget::User { user_id: user.id },
        what: format!("@{}", user.username),
    });
}

// ── context menus ──────────────────────────────────────────────────────────

/// Right-click on a user (member list, DMs).
pub fn user_menu(ctx: AppCtx, user: UserId, guild: Option<GuildId>) -> Vec<MenuEntry> {
    let Some(u) = ctx.peek(|s| {
        s.user(user)
            .cloned()
            .or_else(|| guild.and_then(|g| s.member(g, user).map(|m| m.user.clone())))
    }) else {
        return vec![];
    };
    let me = ctx.peek(|s| s.my_user_id()) == Some(user);
    let rel = ctx.peek(|s| s.relationship(user).map(|r| r.kind));
    let mut v = vec![MenuEntry::item(
        t!("user.profile"),
        IconName::User,
        move || ctx.ui.modal.set(Some(ModalKind::Profile { user, guild })),
    )];
    if !me {
        v.push(MenuEntry::item(
            t!("user.message"),
            IconName::Message,
            move || ctx.open_dm(user),
        ));
        match rel {
            None => {
                let name = u.username.clone();
                v.push(MenuEntry::item(
                    t!("user.add_friend"),
                    IconName::UserPlus,
                    move || friend_request(ctx, name.clone()),
                ));
            }
            Some(RelationshipKind::IncomingRequest) => v.push(MenuEntry::item(
                t!("home.accept"),
                IconName::Check,
                move || accept_friend(ctx, user),
            )),
            Some(RelationshipKind::Friend) => {
                v.push(MenuEntry::item(t!("home.remove"), IconName::X, move || {
                    remove_friend(ctx, user)
                }))
            }
            _ => {}
        }
    }
    v.push(MenuEntry::Separator);
    let uname = u.username.clone();
    v.push(MenuEntry::item(
        t!("cm.social.copy_username"),
        IconName::At,
        move || nav::copy(&ctx, &uname),
    ));
    v.push(MenuEntry::item(
        t!("cm.social.copy_user_id"),
        IconName::Copy,
        move || nav::copy(&ctx, &user.to_string()),
    ));
    if !me {
        v.push(MenuEntry::Separator);
        if rel == Some(RelationshipKind::Blocked) {
            v.push(MenuEntry::item(
                t!("home.unblock"),
                IconName::Check,
                move || unblock(ctx, user),
            ));
        } else {
            v.push(MenuEntry::danger(
                t!("cm.social.block"),
                IconName::Shield,
                move || block(ctx, user),
            ));
        }
        let u2 = u.clone();
        v.push(MenuEntry::danger(
            t!("cm.report.user"),
            IconName::Alert,
            move || report_user(&u2),
        ));
    }
    v
}

pub fn open_user_menu(ctx: AppCtx, user: UserId, guild: Option<GuildId>, ev: &web_sys::MouseEvent) {
    show_menu(ctx, ev, user_menu(ctx, user, guild));
}

/// Right-click on a guild channel in the sidebar.
pub fn channel_menu(ctx: AppCtx, channel: ChannelId) -> Vec<MenuEntry> {
    let Some(ch) = ctx.peek(|s| s.channel(channel).cloned()) else {
        return vec![];
    };
    let cm = community();
    let mut v = vec![];
    if ch.kind.is_text() {
        v.push(MenuEntry::item(
            t!("shell.mark_read"),
            IconName::Check,
            move || {
                if let Some(c) = ctx.client() {
                    leptos::task::spawn_local(async move {
                        let _ = c.ack(channel).await;
                    });
                }
            },
        ));
    }
    if matches!(ch.kind, ChannelKind::Text | ChannelKind::Announcement) && !ch.e2ee {
        v.push(MenuEntry::item(
            t!("cm.threads.browse"),
            IconName::Thread,
            move || {
                ctx.open_channel(channel);
                cm.panel.set(Some(Panel::Threads(channel)));
            },
        ));
    }
    if ch.kind == ChannelKind::Announcement {
        v.push(MenuEntry::item(
            t!("cm.follow.button"),
            IconName::Bell,
            move || cm.open(CModal::Follow { channel }),
        ));
    }
    let guild = ch.guild_id;
    v.push(MenuEntry::Separator);
    v.push(MenuEntry::item(
        t!("cm.copy_channel_link"),
        IconName::Link,
        move || nav::copy(&ctx, &nav::channel_url(&ctx, guild, channel)),
    ));
    v.push(MenuEntry::item(
        t!("shell.copy_id"),
        IconName::Copy,
        move || nav::copy(&ctx, &channel.to_string()),
    ));
    v
}

pub fn open_channel_menu(ctx: AppCtx, channel: ChannelId, ev: &web_sys::MouseEvent) {
    show_menu(ctx, ev, channel_menu(ctx, channel));
}

/// Right-click on a DM / group DM in the sidebar.
pub fn dm_menu(ctx: AppCtx, channel: ChannelId) -> Vec<MenuEntry> {
    let Some(ch) = ctx.peek(|s| s.channel(channel).cloned()) else {
        return vec![];
    };
    let cm = community();
    let me = ctx.peek(|s| s.my_user_id());
    let mut v = vec![MenuEntry::item(
        t!("shell.mark_read"),
        IconName::Check,
        move || {
            if let Some(c) = ctx.client() {
                leptos::task::spawn_local(async move {
                    let _ = c.ack(channel).await;
                });
            }
        },
    )];
    if ch.kind == ChannelKind::GroupDm {
        v.push(MenuEntry::item(
            t!("cm.gdm.members"),
            IconName::Users,
            move || cm.open(CModal::GroupMembers { channel }),
        ));
    } else if let Some(peer) = ch
        .recipients
        .iter()
        .find(|u| Some(u.id) != me)
        .map(|u| u.id)
    {
        v.push(MenuEntry::item(
            t!("user.profile"),
            IconName::User,
            move || {
                ctx.ui.modal.set(Some(ModalKind::Profile {
                    user: peer,
                    guild: None,
                }))
            },
        ));
    }
    v.push(MenuEntry::item(
        t!("cm.copy_channel_link"),
        IconName::Link,
        move || nav::copy(&ctx, &nav::channel_url(&ctx, None, channel)),
    ));
    v.push(MenuEntry::item(
        t!("shell.copy_id"),
        IconName::Copy,
        move || nav::copy(&ctx, &channel.to_string()),
    ));
    v.push(MenuEntry::Separator);
    if ch.kind == ChannelKind::GroupDm {
        v.push(MenuEntry::danger(
            t!("cm.gdm.leave"),
            IconName::LogOut,
            move || leave_group(ctx, channel),
        ));
    } else {
        v.push(MenuEntry::danger(
            t!("cm.dm.close"),
            IconName::X,
            move || close_dm(ctx, channel),
        ));
    }
    v
}

pub fn open_dm_menu(ctx: AppCtx, channel: ChannelId, ev: &web_sys::MouseEvent) {
    show_menu(ctx, ev, dm_menu(ctx, channel));
}

fn drop_channel(ctx: AppCtx, c: &miackalvin_client_core::Client, channel: ChannelId) {
    c.store().apply(&Event::ChannelDelete {
        channel_id: channel,
        guild_id: None,
    });
    if ctx.ui.channel.get_untracked() == Some(channel) {
        ctx.open_home();
    }
}

/// Hide a 1:1 DM (it reopens when a message arrives).
pub fn close_dm(ctx: AppCtx, channel: ChannelId) {
    ctx.spawn("Couldn't close conversation", move |c| async move {
        c.http().delete_channel(channel).await?;
        drop_channel(ctx, &c, channel);
        Ok(())
    });
}

pub fn leave_group(ctx: AppCtx, channel: ChannelId) {
    ctx.spawn("Couldn't leave group", move |c| async move {
        c.http().delete_channel(channel).await?;
        drop_channel(ctx, &c, channel);
        community().close();
        ctx.toaster.success(t!("cm.gdm.left"));
        Ok(())
    });
}

// ── profile actions ────────────────────────────────────────────────────────

/// Extra buttons on another user's profile card: block/unblock + more.
#[component]
pub fn ProfileExtraActions(user: UserId) -> impl IntoView {
    let ctx = use_app();
    let rel = move || {
        ctx.store(Slices::RELATIONSHIPS, |s| {
            s.relationship(user).map(|r| r.kind)
        })
    };
    let more = move |ev: web_sys::MouseEvent| {
        let guild = ctx.ui.popout.get_untracked().and_then(|p| p.guild);
        let mut entries = user_menu(ctx, user, guild);
        // The card already offers profile + message.
        entries.retain(|e| !matches!(e, MenuEntry::Item { label, .. } if label == t!("user.profile") || label == t!("user.message")));
        let (x, y) = super::anchor_below(&ev);
        ctx.ui.context_menu.set(Some(ContextMenuState {
            x: x - 220.0,
            y,
            entries,
        }));
    };
    view! {
        {move || match rel() {
            Some(RelationshipKind::Blocked) => view! {
                <IconButton icon=IconName::Shield label=t!("home.unblock") active=true on_click=move |_| unblock(ctx, user)/>
            }.into_any(),
            Some(RelationshipKind::IncomingRequest) => view! {
                <IconButton icon=IconName::Check label=t!("home.accept") on_click=move |_| accept_friend(ctx, user)/>
            }.into_any(),
            Some(RelationshipKind::OutgoingRequest) => view! {
                <span class="pill-tag">{t!("home.outgoing")}</span>
            }.into_any(),
            _ => ().into_any(),
        }}
        <IconButton icon=IconName::More label=t!("chat.more") on_click=more/>
    }
}

// ── reports ────────────────────────────────────────────────────────────────

const REASONS: &[&str] = &[
    "cm.report.reason.spam",
    "cm.report.reason.harassment",
    "cm.report.reason.hate",
    "cm.report.reason.nsfw",
    "cm.report.reason.illegal",
    "cm.report.reason.other",
];

#[component]
pub fn ReportModal(
    target: ReportTarget,
    what: String,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let category = RwSignal::new(REASONS[0].to_string());
    let details = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let target = StoredValue::new(target);
    let submit = move || {
        if busy.get_untracked() {
            return;
        }
        let cat = crate::i18n::tr(
            REASONS
                .iter()
                .copied()
                .find(|k| *k == category.get_untracked())
                .unwrap_or(REASONS[0]),
        );
        let d = details.get_untracked().trim().to_string();
        if category.get_untracked() == "cm.report.reason.other" && d.is_empty() {
            error.set(Some(t!("cm.report.need_details").into()));
            return;
        }
        let reason = if d.is_empty() {
            cat.to_string()
        } else {
            format!("{cat}: {d}")
        };
        busy.set(true);
        let Some(c) = ctx.client() else { return };
        let req = CreateReportRequest {
            target: target.get_value(),
            reason,
        };
        leptos::task::spawn_local(async move {
            match c.http().create_report(&req).await {
                Ok(_) => {
                    ctx.toaster.success(t!("cm.report.sent"));
                    on_close.run(());
                }
                Err(e) => {
                    busy.set(false);
                    error.set(Some(e.user_message()));
                }
            }
        });
    };
    let title = match target.get_value() {
        ReportTarget::Message { .. } => t!("cm.report.message"),
        ReportTarget::User { .. } => t!("cm.report.user"),
        ReportTarget::Guild { .. } => t!("cm.report.guild"),
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=title.to_string() subtitle=t!("cm.report.subtitle").to_string()>
            <form class="modal-body" on:submit=move |ev| { ev.prevent_default(); submit(); }>
                <blockquote class="cm-quote"><CIcon name=CI::Flag class="icon-xs"/>" "{what}</blockquote>
                <div class="field" role="radiogroup" aria-label=t!("cm.report.why")>
                    <span class="field-label">{t!("cm.report.why")}</span>
                    <div class="cm-reasons">
                        {REASONS.iter().map(|k| {
                            let k = *k;
                            view! {
                                <label class="cm-reason">
                                    <input type="radio" name="report-reason" value=k
                                        prop:checked=move || category.get() == k
                                        on:change=move |_| category.set(k.to_string())/>
                                    <span>{crate::i18n::tr(k)}</span>
                                </label>
                            }
                        }).collect_view()}
                    </div>
                </div>
                <TextArea value=details label=t!("cm.report.details") placeholder=t!("cm.report.details_placeholder") maxlength=1000 rows=3/>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </form>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button variant=Variant::Danger loading=busy on_click=move |_| submit()>{t!("cm.report.submit")}</Button>
            </div>
        </Modal>
    }
}

// ── DMs ────────────────────────────────────────────────────────────────────

/// Friend picker shared by "new DM" and "add to group".
#[component]
fn FriendPicker(
    selected: RwSignal<HashSet<UserId>>,
    #[prop(optional)] exclude: Vec<UserId>,
    #[prop(optional)] max: usize,
) -> impl IntoView {
    let ctx = use_app();
    let filter = RwSignal::new(String::new());
    let exclude = StoredValue::new(exclude);
    let max = if max == 0 {
        limits::MAX_GROUP_DM_MEMBERS - 1
    } else {
        max
    };
    let friends = move || {
        let f = filter.get().to_lowercase();
        ctx.store(Slices::RELATIONSHIPS | Slices::USERS, |s| {
            let mut v: Vec<User> = s
                .relationships()
                .filter(|r| r.kind == RelationshipKind::Friend)
                .map(|r| r.user.clone())
                .filter(|u| !exclude.with_value(|e| e.contains(&u.id)))
                .filter(|u| {
                    f.is_empty()
                        || u.username.contains(&f)
                        || u.shown_name().to_lowercase().contains(&f)
                })
                .collect();
            v.sort_by_key(|u| u.shown_name().to_lowercase());
            v
        })
    };
    view! {
        <div class="cm-picker">
            <div class="input-wrap">
                <Icon name=IconName::Search class="icon-sm"/>
                <input class="input" placeholder=t!("cm.dm.search_friends") aria-label=t!("cm.dm.search_friends")
                    prop:value=move || filter.get() on:input=move |ev| filter.set(event_target_value(&ev))/>
            </div>
            <div class="cm-picker-list" role="listbox" aria-multiselectable="true">
                {move || {
                    let list = friends();
                    if list.is_empty() {
                        return view! { <p class="faint" style="padding:12px">{t!("cm.dm.no_friends")}</p> }.into_any();
                    }
                    list.into_iter().map(|u| {
                        let id = u.id;
                        let on = move || selected.with(|s| s.contains(&id));
                        let avatar = u.avatar.as_ref().and_then(|a| media(&a.key));
                        view! {
                            <button type="button" role="option"
                                class=move || if on() { "cm-picker-item active" } else { "cm-picker-item" }
                                aria-selected=move || if on() { "true" } else { "false" }
                                on:click=move |_| selected.update(|s| {
                                    if !s.remove(&id) && s.len() < max { s.insert(id); }
                                })
                            >
                                <Avatar name=u.shown_name().to_string() src=avatar size=32 hue=hue_of(&id.0)/>
                                <span class="grow ellipsis">{u.shown_name().to_string()} <span class="faint">" @"{u.username.clone()}</span></span>
                                <span class=move || if on() { "cm-check on" } else { "cm-check" } aria-hidden="true"><Icon name=IconName::Check class="icon-xs"/></span>
                            </button>
                        }
                    }).collect_view().into_any()
                }}
            </div>
        </div>
    }
}

#[component]
pub fn NewDmModal(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let selected = RwSignal::new(HashSet::<UserId>::new());
    let name = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let create = move || {
        let users: Vec<UserId> = selected.get_untracked().into_iter().collect();
        if users.is_empty() || busy.get_untracked() {
            return;
        }
        if users.len() == 1 {
            on_close.run(());
            ctx.open_dm(users[0]);
            return;
        }
        busy.set(true);
        let n = name.get_untracked().trim().to_string();
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            let e2ee = c.e2ee().status() == E2eeStatus::Ready;
            match c
                .http()
                .create_dm(&CreateDmRequest {
                    recipients: users,
                    name: (!n.is_empty()).then_some(n),
                    e2ee,
                })
                .await
            {
                Ok(ch) => {
                    c.store().mutate(|s| s.insert_channel(&ch));
                    on_close.run(());
                    ctx.open_channel(ch.id);
                }
                Err(e) => {
                    busy.set(false);
                    ctx.toaster.error(t!("cm.dm.failed"), e.user_message());
                }
            }
        });
    };
    let count = move || selected.with(|s| s.len());
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=t!("cm.dm.new").to_string() subtitle=t!("cm.dm.new_subtitle").to_string()>
            <div class="modal-body">
                <FriendPicker selected=selected/>
                <Show when=move || { count() > 1 }>
                    <Input value=name label=t!("cm.gdm.name") placeholder=t!("cm.gdm.name_placeholder") maxlength=limits::CHANNEL_NAME_MAX/>
                </Show>
            </div>
            <div class="modal-footer">
                <span class="faint grow">{move || t!("cm.dm.selected", n = count(), max = limits::MAX_GROUP_DM_MEMBERS - 1)}</span>
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy disabled=Signal::derive(move || count() == 0) on_click=move |_| create()>
                    {move || if count() > 1 { t!("cm.gdm.create") } else { t!("cm.dm.create") }}
                </Button>
            </div>
        </Modal>
    }
}

#[component]
pub fn GroupMembersModal(
    channel: ChannelId,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let adding = RwSignal::new(false);
    let to_add = RwSignal::new(HashSet::<UserId>::new());
    let me = ctx.peek(|s| s.my_user_id());
    let data = Memo::new(move |_| {
        ctx.store(Slices::CHANNELS | Slices::USERS, |s| {
            s.channel(channel).map(|c| {
                (
                    s.channel_name(channel),
                    c.owner_id,
                    c.recipients.clone(),
                    c.name.clone(),
                )
            })
        })
    });
    let owner = move || data.get().is_some_and(|d| d.1 == me && me.is_some());
    let rename = RwSignal::new(data.get_untracked().map(|d| d.3).unwrap_or_default());
    let save_name = move || {
        let n = rename.get_untracked().trim().to_string();
        ctx.spawn("Couldn't rename group", move |c| async move {
            let ch = c
                .http()
                .update_channel(
                    channel,
                    &UpdateChannelRequest {
                        name: Some(n),
                        ..Default::default()
                    },
                )
                .await?;
            c.store().mutate(|s| s.insert_channel(&ch));
            ctx.toaster.success(t!("cm.gdm.renamed"));
            Ok(())
        })
    };
    let remove = move |u: UserId| {
        ctx.spawn("Couldn't remove member", move |c| async move {
            c.http().remove_recipient(channel, u).await?;
            Ok(())
        })
    };
    let add = move || {
        let users: Vec<UserId> = to_add.get_untracked().into_iter().collect();
        ctx.spawn("Couldn't add people", move |c| async move {
            for u in users {
                c.http().add_recipient(channel, u).await?;
            }
            to_add.set(HashSet::new());
            adding.set(false);
            Ok(())
        })
    };
    let existing = move || {
        data.get()
            .map(|d| d.2.iter().map(|u| u.id).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=data.get_untracked().map(|d| d.0).unwrap_or_default()>
            <div class="modal-body">
                <Show when=owner>
                    <div class="row" style="align-items:flex-end">
                        <div class="grow"><Input value=rename label=t!("cm.gdm.name") maxlength=limits::CHANNEL_NAME_MAX on_enter=move |_| save_name()/></div>
                        <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| save_name()>{t!("common.save")}</Button>
                    </div>
                </Show>
                {move || if adding.get() {
                    let room = limits::MAX_GROUP_DM_MEMBERS.saturating_sub(existing().len());
                    view! {
                        <h4>{t!("cm.gdm.add")}</h4>
                        <FriendPicker selected=to_add exclude=existing() max=room.max(1)/>
                        <div class="row" style="justify-content:flex-end;margin-top:8px">
                            <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| adding.set(false)>{t!("common.cancel")}</Button>
                            <Button size=Size::Sm disabled=Signal::derive(move || to_add.with(|s| s.is_empty())) on_click=move |_| add()>{t!("cm.gdm.add_submit")}</Button>
                        </div>
                    }.into_any()
                } else {
                    let list = data.get().map(|d| (d.1, d.2)).unwrap_or_default();
                    let (owner_id, users) = list;
                    let is_owner = owner();
                    view! {
                        <h4>{t!("cm.gdm.count", n = users.len())}</h4>
                        <div class="cm-picker-list">
                            {users.into_iter().map(|u| {
                                let id = u.id;
                                let avatar = u.avatar.as_ref().and_then(|a| media(&a.key));
                                view! {
                                    <div class="cm-picker-item static">
                                        <Avatar name=u.shown_name().to_string() src=avatar size=32 hue=hue_of(&id.0)/>
                                        <span class="grow ellipsis">{u.shown_name().to_string()}</span>
                                        {(owner_id == Some(id)).then(|| view! { <span data-tooltip=t!("cm.gdm.owner")><Icon name=IconName::Crown class="icon-xs"/></span> })}
                                        {(is_owner && Some(id) != me).then(|| view! {
                                            <IconButton icon=IconName::X label=t!("cm.gdm.remove") small=true danger=true on_click=move |_| remove(id)/>
                                        })}
                                    </div>
                                }
                            }).collect_view()}
                        </div>
                        {is_owner.then(|| view! {
                            <Button variant=Variant::Secondary icon=IconName::UserPlus block=true on_click=move |_| adding.set(true)>{t!("cm.gdm.add")}</Button>
                        })}
                    }.into_any()
                }}
            </div>
            <div class="modal-footer">
                <Button variant=Variant::DangerGhost icon=IconName::LogOut on_click=move |_| leave_group(ctx, channel)>{t!("cm.gdm.leave")}</Button>
                <span class="grow"></span>
                <Button on_click=move |_| on_close.run(())>{t!("common.done")}</Button>
            </div>
        </Modal>
    }
}
