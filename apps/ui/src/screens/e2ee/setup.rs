//! Getting a new device ready for encrypted chats, without needing the
//! computer the keys were made on:
//!
//! * a slim banner at the top of the app when this device needs attention
//!   (unlock with the recovery key, nothing to unlock from, save a backup on
//!   the key-holding device, a new device waiting for approval);
//! * the setup dialog: unlock from the key backup (recovery key or
//!   passphrase), approve from another device (with the fingerprint to
//!   compare), or — last resort — reset the security key.

use super::{fingerprint_view, manager, view as e2ee_view};
use crate::components::*;
use crate::state::{SettingsSection, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::e2ee::{
    BackupKindView, DeviceSignature, E2eeStatus, E2eeView, RestoreSecret,
};
use miackalvin_proto::UserId;

thread_local! {
    // Owner-independent (see `VERIFY` in mod.rs): survives sign-out/in.
    static OPEN: ArcRwSignal<bool> = ArcRwSignal::new(false);
    static SNOOZED: ArcRwSignal<Vec<&'static str>> = ArcRwSignal::new(Vec::new());
}

fn open_signal() -> RwSignal<bool> {
    OPEN.with(|v| RwSignal::from(v.clone()))
}

fn snoozed() -> RwSignal<Vec<&'static str>> {
    SNOOZED.with(|v| RwSignal::from(v.clone()))
}

/// Open the device setup dialog.
pub fn open_device_setup() {
    open_signal().set(true);
}

/// What this device should do next, if anything.
#[derive(Clone, Debug, PartialEq)]
pub enum Prompt {
    /// A backup exists: enter the recovery key / passphrase here.
    Unlock,
    /// Not verified and no backup to unlock from.
    NoBackup,
    /// This device holds the security key but nothing is backed up.
    SaveBackup,
    /// Devices of ours that this device can approve.
    Approve(Vec<String>),
}

impl Prompt {
    fn key(&self) -> &'static str {
        match self {
            Prompt::Unlock => "unlock",
            Prompt::NoBackup => "no-backup",
            Prompt::SaveBackup => "save-backup",
            Prompt::Approve(_) => "approve",
        }
    }
}

/// Pure decision, unit-tested below.
pub fn prompt_for(v: &E2eeView, me: Option<UserId>) -> Option<Prompt> {
    if v.status != E2eeStatus::Ready {
        return None;
    }
    let device = v.device.as_ref()?;
    if !device.cross_signed && !v.holds_master_key && v.master_fingerprint.is_some() {
        return match v.backup.on_server {
            Some(true) => Some(Prompt::Unlock),
            Some(false) => Some(Prompt::NoBackup),
            None => None,
        };
    }
    if v.holds_master_key {
        let waiting: Vec<String> = me
            .and_then(|u| v.users.get(&u))
            .map(|t| {
                t.devices
                    .iter()
                    .filter(|d| !d.current && d.signature != DeviceSignature::Signed)
                    .map(|d| d.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        if !waiting.is_empty() {
            return Some(Prompt::Approve(waiting));
        }
        if v.backup.on_server == Some(false) {
            return Some(Prompt::SaveBackup);
        }
    }
    None
}

const SNOOZE_DAYS: f64 = 3.0;

/// Open Privacy & Safety and scroll to the element with `anchor` id.
fn open_privacy_at(ctx: crate::state::AppCtx, anchor: &'static str) {
    ctx.ui.nav_open.set(false);
    ctx.ui.settings.set(Some(SettingsSection::Privacy));
    set_timeout(
        move || {
            if let Some(el) = crate::platform::document().and_then(|d| d.get_element_by_id(anchor))
            {
                el.scroll_into_view();
            }
        },
        std::time::Duration::from_millis(250),
    );
}

fn snooze_key(kind: &str) -> String {
    format!("e2ee-prompt-snooze.{kind}")
}

fn snoozed_persistently(kind: &str) -> bool {
    crate::platform::kv()
        .get(&snooze_key(kind))
        .and_then(|v| v.parse::<f64>().ok())
        .is_some_and(|until| until > js_now())
}

fn js_now() -> f64 {
    miackalvin_client_core::platform::now_ms()
}

/// Banner at the top of the shell. Renders nothing when all is well.
#[component]
pub fn DeviceSetupBanner() -> impl IntoView {
    let ctx = use_app();
    let snoozed = snoozed();
    // A backup may be made on another device after this one started:
    // check again whenever the app comes back to the foreground.
    let recheck = move || {
        let v = e2ee_view(&ctx);
        let unverified = v.device.as_ref().is_some_and(|d| !d.cross_signed);
        if unverified
            && v.backup.on_server != Some(true)
            && let Some(m) = manager(&ctx)
        {
            leptos::task::spawn_local(async move {
                let _ = m.backup_kind().await;
            });
        }
    };
    let focus = window_event_listener(leptos::ev::focus, move |_| recheck());
    on_cleanup(move || focus.remove());
    // Arrived through an emailed unlock link: open the dialog as soon as
    // encryption is ready on this device.
    Effect::new(move |_| {
        if !super::unlock_link::pending() {
            return;
        }
        let v = e2ee_view(&ctx);
        if v.status != E2eeStatus::Ready {
            return;
        }
        if v.device.as_ref().is_some_and(|d| d.cross_signed) {
            super::unlock_link::take();
            ctx.toaster.info(t!("e2ee.setup.link_already"));
        } else if v.device.is_some() {
            open_device_setup();
        }
    });
    let prompt = Memo::new(move |_| {
        let v = e2ee_view(&ctx);
        let p = prompt_for(&v, ctx.me())?;
        let k = p.key();
        if snoozed.get().contains(&k) || snoozed_persistently(k) {
            return None;
        }
        Some(p)
    });
    let snooze = move |kind: &'static str, persist: bool| {
        if persist {
            let until = js_now() + SNOOZE_DAYS * 86_400_000.0;
            crate::platform::kv().set(&snooze_key(kind), &until.to_string());
        }
        snoozed.update(|s| s.push(kind));
    };
    move || {
        prompt.get().map(|p| {
            let kind = p.key();
            let (icon, text, action): (IconName, String, String) = match &p {
                Prompt::Unlock => (
                    IconName::Lock,
                    t!("e2ee.setup.banner.unlock").to_string(),
                    t!("e2ee.setup.banner.unlock_action").to_string(),
                ),
                Prompt::NoBackup => (
                    IconName::Shield,
                    t!("e2ee.setup.banner.unverified").to_string(),
                    t!("e2ee.setup.banner.unverified_action").to_string(),
                ),
                Prompt::SaveBackup => (
                    IconName::Key,
                    t!("e2ee.setup.banner.backup").to_string(),
                    t!("e2ee.setup.banner.backup_action").to_string(),
                ),
                Prompt::Approve(names) => (
                    IconName::Shield,
                    match names.as_slice() {
                        [one] => t!("e2ee.setup.banner.approve_one", device = one),
                        _ => t!("e2ee.setup.banner.approve_many", count = names.len()),
                    },
                    t!("e2ee.setup.banner.approve_action").to_string(),
                ),
            };
            let go = {
                let p = p.clone();
                move |_| match p {
                    Prompt::Unlock | Prompt::NoBackup => open_device_setup(),
                    Prompt::SaveBackup => open_privacy_at(ctx, "e2ee-backup"),
                    Prompt::Approve(_) => open_privacy_at(ctx, "e2ee-devices"),
                }
            };
            // Unlocking is what makes chats work here: only hide it for
            // this session. The others are reminders: snooze for days.
            let persist = !matches!(p, Prompt::Unlock | Prompt::NoBackup);
            view! {
                <div class=format!("setup-banner setup-banner-{kind}") role="status">
                    <Icon name=icon class="icon-sm"/>
                    <span class="grow setup-banner-text">{text}</span>
                    <button type="button" class="setup-banner-action" on:click=go>{action}</button>
                    <button
                        type="button"
                        class="setup-banner-close"
                        aria-label=t!("e2ee.setup.not_now")
                        on:click=move |_| snooze(kind, persist)
                    >
                        <Icon name=IconName::X class="icon-xs"/>
                    </button>
                </div>
            }
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Unlock,
    Approve,
    Reset,
    Done,
}

/// Mounted once in the overlay host.
#[component]
pub fn DeviceSetupOverlay() -> impl IntoView {
    let open = open_signal();
    move || {
        open.get()
            .then(|| view! { <DeviceSetupModal on_close=Callback::new(move |_| open.set(false))/> })
    }
}

#[component]
fn DeviceSetupModal(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let has_backup = move || e2ee_view(&ctx).backup.on_server == Some(true);
    // Opened from an emailed unlock link: the key is filled in already.
    let from_link = super::unlock_link::take();
    let step = RwSignal::new(if has_backup() || from_link.is_some() {
        Step::Unlock
    } else {
        Step::Approve
    });
    let kind = RwSignal::new(None::<BackupKindView>);
    let typed = RwSignal::new(from_link.clone().unwrap_or_default());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let reset_confirm = RwSignal::new(String::new());
    let result = RwSignal::new(None::<String>);

    if let Some(m) = manager(&ctx) {
        leptos::task::spawn_local(async move {
            let k = m.backup_kind().await.ok().flatten();
            kind.set(k);
            if k.is_some() && step.get_untracked() == Step::Approve {
                step.set(Step::Unlock);
            }
        });
    }
    // Approved from another device while this dialog is open: done.
    Effect::new(move |_| {
        let signed = e2ee_view(&ctx).device.is_some_and(|d| d.cross_signed);
        if signed && step.get_untracked() == Step::Approve {
            result.set(Some(t!("e2ee.setup.approved").to_string()));
            step.set(Step::Done);
        }
    });

    let unlock = move || {
        let Some(m) = manager(&ctx) else { return };
        let input = typed.get_untracked();
        if input.trim().is_empty() {
            return;
        }
        let secret = match kind.get_untracked() {
            Some(BackupKindView::Passphrase) => RestoreSecret::Passphrase(input),
            _ => RestoreSecret::RecoveryKey(input),
        };
        busy.set(true);
        error.set(None);
        leptos::task::spawn_local(async move {
            match m.restore_from_backup(secret).await {
                Ok(r) => {
                    typed.set(String::new());
                    let msg = if (r.device_signed || r.master_key) && r.messages == 0 {
                        t!("e2ee.setup.unlocked_plain").to_string()
                    } else if r.device_signed || r.master_key {
                        t!("e2ee.setup.unlocked", count = r.messages)
                    } else {
                        t!("e2ee.setup.unlocked_history_only", count = r.messages)
                    };
                    result.set(Some(msg));
                    step.set(Step::Done);
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    let reset = move || {
        let Some(m) = manager(&ctx) else { return };
        busy.set(true);
        error.set(None);
        leptos::task::spawn_local(async move {
            match m.reset_security_key().await {
                Ok(()) => {
                    result.set(Some(t!("e2ee.setup.reset_done").to_string()));
                    step.set(Step::Done);
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    let reset_word = t!("e2ee.setup.reset_word").to_string();
    let reset_word2 = reset_word.clone();
    let can_reset = Signal::derive(move || {
        reset_confirm
            .get()
            .trim()
            .eq_ignore_ascii_case(&reset_word2)
    });
    let device = move || e2ee_view(&ctx).device;

    view! {
        <Modal on_close=on_close title=t!("e2ee.setup.title").to_string() subtitle=t!("e2ee.setup.subtitle").to_string() class="device-setup" sticky=true>
            <div class="modal-body">
                {move || (step.get() != Step::Done).then(|| view! {
                    <div class="setup-steps" role="tablist">
                        <Show when=has_backup>
                            <button type="button" role="tab" class="setup-step" aria-selected=move || (step.get() == Step::Unlock).to_string() on:click=move |_| { error.set(None); step.set(Step::Unlock); }>
                                <Icon name=IconName::Key class="icon-sm"/>{t!("e2ee.setup.tab.unlock")}
                            </button>
                        </Show>
                        <button type="button" role="tab" class="setup-step" aria-selected=move || (step.get() == Step::Approve).to_string() on:click=move |_| { error.set(None); step.set(Step::Approve); }>
                            <Icon name=IconName::Monitor class="icon-sm"/>{t!("e2ee.setup.tab.approve")}
                        </button>
                        <button type="button" role="tab" class="setup-step" aria-selected=move || (step.get() == Step::Reset).to_string() on:click=move |_| { error.set(None); step.set(Step::Reset); }>
                            <Icon name=IconName::Refresh class="icon-sm"/>{t!("e2ee.setup.tab.reset")}
                        </button>
                    </div>
                })}
                {move || match step.get() {
                    Step::Unlock => view! {
                        <form class="col" style="gap:12px" on:submit=move |ev| { ev.prevent_default(); unlock(); }>
                            <p class="muted" style="margin:0">{if from_link.is_some() { t!("e2ee.setup.unlock.from_link") } else { t!("e2ee.setup.unlock.body") }}</p>
                            {move || if kind.get() == Some(BackupKindView::Passphrase) {
                                view! { <Input value=typed label=t!("e2ee.restore.passphrase") kind="password" autocomplete="current-password" autofocus=true/> }.into_any()
                            } else {
                                view! { <Input value=typed label=t!("e2ee.restore.key") autocomplete="off" autofocus=true input_class="e2ee-key-input" hint=t!("e2ee.setup.unlock.hint").to_string()/> }.into_any()
                            }}
                            <Button submit=true loading=busy class="setup-primary">{t!("e2ee.setup.unlock.button")}</Button>
                        </form>
                    }.into_any(),
                    Step::Approve => view! {
                        <div class="col" style="gap:12px">
                            <p class="muted" style="margin:0">{t!("e2ee.setup.approve.body")}</p>
                            <ol class="setup-list">
                                <li>{t!("e2ee.setup.approve.step1")}</li>
                                <li>{move || t!("e2ee.setup.approve.step2", device = device().map(|d| d.name).unwrap_or_default())}</li>
                                <li>{t!("e2ee.setup.approve.step3")}</li>
                            </ol>
                            {move || device().map(|d| view! {
                                <div class="col" style="gap:4px">
                                    <div class="faint" style="font-size:.8rem">{t!("e2ee.fingerprint")}</div>
                                    {fingerprint_view(&d.fingerprint)}
                                </div>
                            })}
                            <div class="setup-waiting"><Spinner/>{t!("e2ee.setup.approve.waiting")}</div>
                        </div>
                    }.into_any(),
                    Step::Reset => {
                        let word = reset_word.clone();
                        view! {
                            <form class="col" style="gap:12px" on:submit=move |ev| { ev.prevent_default(); if can_reset.get_untracked() { reset(); } }>
                                <p class="muted" style="margin:0">{t!("e2ee.setup.reset.body")}</p>
                                <ul class="setup-list warn">
                                    <li>{t!("e2ee.setup.reset.effect1")}</li>
                                    <li>{t!("e2ee.setup.reset.effect2")}</li>
                                    <li>{t!("e2ee.setup.reset.effect3")}</li>
                                </ul>
                                <p style="margin:0;font-size:.88rem">{t!("e2ee.setup.reset.confirm", word = word)}</p>
                                <Input value=reset_confirm label=t!("e2ee.setup.reset.confirm_label") autocomplete="off"/>
                                <Button submit=true variant=Variant::Danger loading=busy disabled=Signal::derive(move || !can_reset.get()) class="setup-primary">{t!("e2ee.setup.reset.button")}</Button>
                            </form>
                        }.into_any()
                    }
                    Step::Done => view! {
                        <div class="col setup-done" style="gap:12px">
                            <div class="setup-done-icon"><Icon name=IconName::CheckCircle/></div>
                            <p style="margin:0">{move || result.get().unwrap_or_default()}</p>
                            {move || {
                                let v = e2ee_view(&ctx);
                                (v.holds_master_key && !v.backup.auto).then(|| view! {
                                    <p class="muted" style="margin:0">{t!("e2ee.setup.done.backup_hint")}</p>
                                    <Button variant=Variant::Secondary icon=IconName::Key on_click=move |_| {
                                        on_close.run(());
                                        open_privacy_at(ctx, "e2ee-backup");
                                    }>{t!("e2ee.setup.done.backup_button")}</Button>
                                })
                            }}
                            <Button on_click=move |_| on_close.run(()) class="setup-primary">{t!("e2ee.setup.done.close")}</Button>
                        </div>
                    }.into_any(),
                }}
                {move || error.get().map(|e| view! { <div class="form-error">{e}</div> })}
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_client_core::e2ee::{BackupView, DeviceTrust, OwnDeviceView, UserTrust};
    use miackalvin_proto::DeviceId;

    fn base(cross_signed: bool, holds: bool, backup: Option<bool>) -> E2eeView {
        E2eeView {
            status: E2eeStatus::Ready,
            device: Some(OwnDeviceView {
                id: DeviceId::new(),
                name: "Phone".into(),
                fingerprint: "1234".into(),
                cross_signed,
            }),
            holds_master_key: holds,
            master_fingerprint: Some("abcd".into()),
            backup: BackupView {
                on_server: backup,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn new_device_with_backup_is_asked_to_unlock() {
        let v = base(false, false, Some(true));
        assert_eq!(prompt_for(&v, None), Some(Prompt::Unlock));
    }

    #[test]
    fn new_device_without_backup_gets_options() {
        let v = base(false, false, Some(false));
        assert_eq!(prompt_for(&v, None), Some(Prompt::NoBackup));
        // Backup state not known yet: say nothing rather than guess.
        assert_eq!(prompt_for(&base(false, false, None), None), None);
    }

    #[test]
    fn key_holder_is_nudged_to_back_up_and_to_approve() {
        let me = UserId::new();
        let mut v = base(true, true, Some(false));
        assert_eq!(prompt_for(&v, Some(me)), Some(Prompt::SaveBackup));
        v.users.insert(
            me,
            UserTrust {
                devices: vec![DeviceTrust {
                    id: DeviceId::new(),
                    name: "Safari on iOS".into(),
                    fingerprint: String::new(),
                    signature: DeviceSignature::Unsigned,
                    created_at: chrono::Utc::now(),
                    last_seen_at: None,
                    current: false,
                }],
                ..Default::default()
            },
        );
        assert_eq!(
            prompt_for(&v, Some(me)),
            Some(Prompt::Approve(vec!["Safari on iOS".into()]))
        );
    }

    #[test]
    fn healthy_or_starting_devices_see_nothing() {
        assert_eq!(prompt_for(&base(true, true, Some(true)), None), None);
        assert_eq!(prompt_for(&base(true, false, Some(true)), None), None);
        let mut v = base(false, false, Some(true));
        v.status = E2eeStatus::Starting;
        assert_eq!(prompt_for(&v, None), None);
    }
}
