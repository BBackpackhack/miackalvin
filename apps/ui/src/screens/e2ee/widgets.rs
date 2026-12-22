//! Small E2EE pieces mounted by other screens: trust shields, the lock badge
//! in the chat header, the per-conversation status / key-change banner and
//! the "encrypted" toggle for create dialogs.

use super::{manager, name_of, open_verify};
use crate::components::*;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::e2ee::{E2eeStatus, GroupState, KeyNoticeKind, Verification};
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::ChannelKind;
use miackalvin_proto::{ChannelId, UserId};

fn shield_parts(v: Verification, name: &str) -> (&'static str, IconName, String) {
    match v {
        Verification::Verified => (
            "e2ee-shield verified",
            IconName::Shield,
            t!("e2ee.shield.verified", name = name),
        ),
        Verification::Changed => (
            "e2ee-shield changed",
            IconName::Alert,
            t!("e2ee.shield.changed", name = name),
        ),
        Verification::Unverified => (
            "e2ee-shield unverified",
            IconName::Shield,
            t!("e2ee.shield.unverified", name = name),
        ),
    }
}

/// Verified / unverified / changed shield for a user; opens verification.
#[component]
pub fn E2eeShield(user: UserId, #[prop(optional)] small: bool) -> impl IntoView {
    let ctx = use_app();
    let trust = move || ctx.store(Slices::E2EE, |s| s.e2ee().trust(user));
    move || {
        let name = name_of(&ctx, user);
        let (cls, icon, tip) = shield_parts(trust(), &name);
        view! {
            <button
                type="button"
                class=cls
                data-tooltip=tip.clone()
                aria-label=tip
                on:click=move |ev: web_sys::MouseEvent| {
                    ev.stop_propagation();
                    open_verify(&ctx, user);
                }
            >
                <Icon name=icon class=if small { "icon-xs" } else { "icon-sm" }/>
            </button>
        }
    }
}

/// Lock pill (with an explanation) for E2EE channels, plus the peer's
/// shield in 1:1 DMs.
#[component]
pub fn E2eeHeaderBadge(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let peer = move || {
        ctx.store(Slices::CHANNELS, |s| {
            let me = s.my_user_id();
            s.channel(channel)
                .filter(|c| c.kind == ChannelKind::Dm)
                .and_then(|c| c.recipients.iter().find(|u| Some(u.id) != me).map(|u| u.id))
        })
    };
    view! {
        <span class="pill-tag e2ee-pill" data-tooltip=t!("e2ee.lock.tooltip") data-tooltip-pos="bottom" tabindex="0">
            <Icon name=IconName::Lock class="icon-xs"/>"E2EE"
        </span>
        {move || peer().map(|u| view! { <E2eeShield user=u/> })}
    }
}

/// Shield next to a DM in the sidebar (1:1 E2EE DMs only).
#[component]
pub fn DmShield(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let peer = move || {
        ctx.store(Slices::CHANNELS, |s| {
            let me = s.my_user_id();
            s.channel(channel)
                .filter(|c| c.e2ee && c.kind == ChannelKind::Dm)
                .and_then(|c| c.recipients.iter().find(|u| Some(u.id) != me).map(|u| u.id))
        })
    };
    move || peer().map(|u| view! { <E2eeShield user=u small=true/> })
}

/// Shield in the member list while an E2EE channel is open.
#[component]
pub fn MemberShield(user: UserId) -> impl IntoView {
    let ctx = use_app();
    let show = move || {
        let ch = ctx.ui.channel.get();
        let me = ctx.me();
        Some(user) != me
            && ch.is_some_and(|c| {
                ctx.store(Slices::CHANNELS, |s| s.channel(c).is_some_and(|c| c.e2ee))
            })
    };
    move || show().then(|| view! { <E2eeShield user=user small=true/> })
}

/// "Verify" action on a profile card.
#[component]
pub fn VerifyButton(user: UserId) -> impl IntoView {
    let ctx = use_app();
    let trust = move || ctx.store(Slices::E2EE, |s| s.e2ee().trust(user));
    move || {
        let (_, icon, _) = shield_parts(trust(), "");
        view! {
            <IconButton icon=icon label=t!("e2ee.verify") on_click=move |_| open_verify(&ctx, user)/>
        }
    }
}

/// Encryption status for one conversation: setup / waiting / removed /
/// error states and key-change notices for its members. Renders nothing for
/// plaintext channels or when all is well.
#[component]
pub fn E2eeChannelBanner(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let info = move || {
        ctx.store(Slices::E2EE | Slices::CHANNELS, |s| {
            let c = s.channel(channel)?;
            if !c.e2ee {
                return None;
            }
            let view = s.e2ee();
            let me = s.my_user_id();
            let mut users: Vec<UserId> = c.recipients.iter().map(|u| u.id).collect();
            if let Some(g) = view.channels.get(&channel) {
                users.extend(g.users.iter().copied());
            }
            users.retain(|u| Some(*u) != me);
            users.sort();
            users.dedup();
            let notices: Vec<_> = view.notices_for(&users).cloned().collect();
            Some((
                view.status,
                view.detail.clone(),
                view.channels.get(&channel).map(|g| g.state.clone()),
                notices,
            ))
        })
    };
    move || {
        info().and_then(|(status, detail, group, notices)| {
            let state_line = match status {
                E2eeStatus::Ready => match group {
                    Some(GroupState::Waiting) | None => Some(("info", t!("e2ee.state.waiting").to_string())),
                    Some(GroupState::Removed) => Some(("warn", t!("e2ee.state.removed").to_string())),
                    Some(GroupState::Error(e)) => Some(("warn", t!("e2ee.state.error", error = e))),
                    Some(GroupState::Joined) => None,
                },
                E2eeStatus::Starting | E2eeStatus::NeedsSetup => {
                    Some(("info", t!("e2ee.status.starting").to_string()))
                }
                E2eeStatus::Locked | E2eeStatus::Failed => Some((
                    "warn",
                    detail.unwrap_or_else(|| t!("e2ee.status.unavailable").to_string()),
                )),
                E2eeStatus::Unavailable => Some(("warn", t!("e2ee.status.unavailable").to_string())),
            };
            if state_line.is_none() && notices.is_empty() {
                return None;
            }
            // Not verified here yet: unlocking is usually the way in.
            let can_unlock = {
                let v = super::view(&ctx);
                matches!(
                    super::setup::prompt_for(&v, ctx.me()),
                    Some(super::setup::Prompt::Unlock | super::setup::Prompt::NoBackup)
                )
            };
            Some(view! {
                <div class="e2ee-banner" role="status">
                    {state_line.map(|(kind, text)| view! {
                        <div class=format!("e2ee-banner-row {kind}")>
                            <Icon name=IconName::Lock class="icon-sm"/>
                            <span class="grow">{text}</span>
                            {can_unlock.then(|| view! {
                                <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| super::open_device_setup()>{t!("e2ee.state.unlock")}</Button>
                            })}
                        </div>
                    })}
                    {notices.into_iter().rev().take(3).map(|n| {
                        let name = name_of(&ctx, n.user);
                        let text = match &n.kind {
                            KeyNoticeKind::DeviceAdded { name: d } => t!("e2ee.notice.device_added", name = name, device = d),
                            KeyNoticeKind::DeviceRemoved { name: d } => t!("e2ee.notice.device_removed", name = name, device = d),
                            KeyNoticeKind::MasterKeyChanged => t!("e2ee.notice.master_changed", name = name),
                        };
                        let (id, user) = (n.id, n.user);
                        view! {
                            <div class="e2ee-banner-row notice">
                                <Icon name=IconName::Key class="icon-sm"/>
                                <span class="grow">{text}</span>
                                <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| open_verify(&ctx, user)>{t!("e2ee.notice.verify")}</Button>
                                <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| {
                                    if let Some(m) = manager(&ctx) {
                                        leptos::task::spawn_local(async move { m.dismiss_notice(id).await });
                                    }
                                }>{t!("e2ee.notice.dismiss")}</Button>
                            </div>
                        }
                    }).collect_view()}
                </div>
            })
        })
    }
}

/// The "end-to-end encrypted" switch for create-channel / new-DM dialogs.
#[component]
pub fn E2eeToggle(value: RwSignal<bool>) -> impl IntoView {
    view! {
        <SwitchRow
            title=t!("e2ee.toggle")
            description=t!("e2ee.toggle.hint")
            checked=value
            on_toggle=Callback::new(move |v| value.set(v))
        />
    }
}
