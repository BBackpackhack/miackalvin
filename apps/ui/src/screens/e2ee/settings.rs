//! Privacy & Safety → Encryption: this device, your devices (rename /
//! verify / remove), the cross-signing security key, key backup (recovery
//! key shown once + confirm, or passphrase), restore, and key-change notices.

use super::{fingerprint_view, manager, name_of, open_verify, view as e2ee_view};
use crate::components::*;
use crate::logic::dates;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::e2ee::{
    BackupKindView, DeviceSignature, E2eeStatus, KeyNoticeKind, RestoreSecret,
};
use miackalvin_proto::DeviceId;

#[component]
pub fn EncryptionSettings() -> impl IntoView {
    let ctx = use_app();
    let status = move || {
        let v = e2ee_view(&ctx);
        match v.status {
            E2eeStatus::Ready => ("ok", t!("e2ee.status.ready").to_string()),
            E2eeStatus::Starting | E2eeStatus::NeedsSetup => {
                ("info", t!("e2ee.status.starting").to_string())
            }
            _ => (
                "warn",
                v.detail
                    .unwrap_or_else(|| t!("e2ee.status.unavailable").to_string()),
            ),
        }
    };
    view! {
        <div class="settings-section e2ee-settings">
            <h3>{t!("e2ee.title")}</h3>
            <p>{t!("e2ee.body")}</p>
            {move || {
                let (kind, text) = status();
                view! {
                    <div class=format!("e2ee-banner-row {kind}")>
                        <Icon name=IconName::Lock class="icon-sm"/><span>{text}</span>
                    </div>
                }
            }}
            <ThisDevice/>
            <OwnDevices/>
            <SecurityKey/>
            <Backup/>
            <Notices/>
        </div>
    }
}

#[component]
fn ThisDevice() -> impl IntoView {
    let ctx = use_app();
    move || {
        e2ee_view(&ctx).device.map(|d| {
            view! {
                <div class="card col e2ee-card">
                    <h4 class="e2ee-subtitle">{t!("e2ee.this_device")}</h4>
                    <div class="row"><strong>{d.name.clone()}</strong>
                        {if d.cross_signed {
                            view! { <span class="pill-tag e2ee-ok"><Icon name=IconName::Shield class="icon-xs"/>{t!("e2ee.cross_signed")}</span> }.into_any()
                        } else {
                            view! { <span class="pill-tag e2ee-unverified">{t!("e2ee.device.unsigned")}</span> }.into_any()
                        }}
                    </div>
                    <div class="faint" style="font-size:.8rem">{t!("e2ee.fingerprint")}</div>
                    {fingerprint_view(&d.fingerprint)}
                    {(!d.cross_signed).then(|| view! { <p class="muted" style="font-size:.85rem">{t!("e2ee.not_cross_signed")}</p> })}
                </div>
            }
        })
    }
}

#[component]
fn OwnDevices() -> impl IntoView {
    let ctx = use_app();
    if let (Some(m), Some(me)) = (manager(&ctx), ctx.me()) {
        leptos::task::spawn_local(async move {
            let _ = m.refresh_user(me).await;
        });
    }
    let renaming = RwSignal::new(None::<DeviceId>);
    let new_name = RwSignal::new(String::new());
    let confirm_remove = RwSignal::new(None::<(DeviceId, String)>);
    let devices = move || {
        let v = e2ee_view(&ctx);
        let me = ctx.me();
        let holds = v.holds_master_key;
        me.and_then(|u| v.users.get(&u).cloned())
            .map(|t| (t.devices, holds))
            .unwrap_or_default()
    };
    let rename = move |id: DeviceId| {
        let Some(m) = manager(&ctx) else { return };
        let name = new_name.get_untracked();
        leptos::task::spawn_local(async move {
            match m.rename_device(id, &name).await {
                Ok(()) => renaming.set(None),
                Err(e) => ctx.toaster.error(t!("common.error"), e.user_message()),
            }
        });
    };
    view! {
        <div class="col" style="gap:8px" id="e2ee-devices">
            <h4 class="e2ee-subtitle">{t!("e2ee.your_devices")}</h4>
            <p class="muted" style="font-size:.85rem;margin:0">{t!("e2ee.your_devices.body")}</p>
            {move || {
                let (list, holds) = devices();
                list.into_iter().map(|d| {
                    let id = d.id;
                    let (cls, label) = match d.signature {
                        DeviceSignature::Signed => ("pill-tag e2ee-ok", t!("e2ee.device.signed")),
                        DeviceSignature::Unsigned => ("pill-tag e2ee-unverified", t!("e2ee.device.unsigned")),
                        DeviceSignature::Invalid => ("pill-tag e2ee-bad", t!("e2ee.device.invalid")),
                    };
                    let seen = d.last_seen_at.map(|t| format!(" · active {}", dates::relative(dates::local(t), crate::platform::local_now()))).unwrap_or_default();
                    let added = format!("added {}{seen}", dates::short_date(dates::local(d.created_at)));
                    let name = d.name.clone();
                    let name2 = d.name.clone();
                    let can_sign = holds && d.signature != DeviceSignature::Signed && !d.current;
                    view! {
                        <div class="session-row e2ee-device">
                            <span class="dev-icon"><Icon name=IconName::Monitor/></span>
                            <div class="grow col" style="gap:2px;min-width:0">
                                {move || if renaming.get() == Some(id) {
                                    view! {
                                        <form class="row" on:submit=move |ev| { ev.prevent_default(); rename(id); }>
                                            <Input value=new_name maxlength=64usize autofocus=true/>
                                            <Button size=Size::Sm submit=true>{t!("common.save")}</Button>
                                            <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| renaming.set(None)>{t!("common.cancel")}</Button>
                                        </form>
                                    }.into_any()
                                } else {
                                    view! {
                                        <div class="row">
                                            <strong class="ellipsis">{name.clone()}</strong>
                                            <span class=cls>{label}</span>
                                            {d.current.then(|| view! { <span class="pill-tag" style="background:var(--accent-soft)">{t!("privacy.this_device")}</span> })}
                                        </div>
                                    }.into_any()
                                }}
                                {fingerprint_view(&d.fingerprint)}
                                <div class="faint" style="font-size:.78rem">{added}</div>
                            </div>
                            <div class="row" style="gap:4px">
                                {can_sign.then(|| view! {
                                    <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Shield on_click=move |_| {
                                        ctx.spawn("Couldn't verify device", move |c| async move {
                                            if let Some(m) = miackalvin_client_core::e2ee::E2eeManager::of(c.e2ee()) {
                                                m.sign_device(id).await?;
                                                ctx.toaster.success(t!("e2ee.device.verified"));
                                            }
                                            Ok(())
                                        })
                                    }>{t!("e2ee.device.verify")}</Button>
                                })}
                                <IconButton icon=IconName::Pencil label=t!("e2ee.device.rename") small=true on_click=move |_| {
                                    new_name.set(name2.clone());
                                    renaming.set(Some(id));
                                }/>
                                {(!d.current).then(|| {
                                    let n = d.name.clone();
                                    view! {
                                        <IconButton icon=IconName::Trash label=t!("e2ee.device.remove") small=true danger=true on_click=move |_| confirm_remove.set(Some((id, n.clone())))/>
                                    }
                                })}
                            </div>
                        </div>
                    }
                }).collect_view()
            }}
            {move || confirm_remove.get().map(|(id, name)| view! {
                <ConfirmDialog
                    title=format!("Remove {name}?")
                    body="It will stop receiving your encrypted messages and is removed from every encrypted conversation.".to_string()
                    confirm_label=t!("e2ee.device.remove").to_string()
                    danger=true
                    on_confirm=Callback::new(move |_| {
                        confirm_remove.set(None);
                        ctx.spawn("Couldn't remove device", move |c| async move {
                            if let Some(m) = miackalvin_client_core::e2ee::E2eeManager::of(c.e2ee()) {
                                m.revoke_device(id).await?;
                                ctx.toaster.success(t!("e2ee.device.removed"));
                            }
                            Ok(())
                        })
                    })
                    on_close=Callback::new(move |_| confirm_remove.set(None))
                />
            })}
        </div>
    }
}

#[component]
fn SecurityKey() -> impl IntoView {
    let ctx = use_app();
    move || {
        let v = e2ee_view(&ctx);
        view! {
            <div class="card col e2ee-card">
                <h4 class="e2ee-subtitle">{t!("e2ee.security_key")}</h4>
                {v.master_fingerprint.as_deref().map(fingerprint_view)}
                <p class="muted" style="font-size:.85rem;margin:0">
                    {if v.holds_master_key { t!("e2ee.security_key.held") } else { t!("e2ee.security_key.missing") }}
                </p>
            </div>
        }
    }
}

#[derive(Clone, PartialEq)]
enum BackupStep {
    Idle,
    /// The freshly generated key, shown once.
    Show(String),
    Confirm(String),
    Passphrase,
    Restore,
}

#[component]
fn Backup() -> impl IntoView {
    let ctx = use_app();
    let step = RwSignal::new(BackupStep::Idle);
    let typed = RwSignal::new(String::new());
    let pass = RwSignal::new(String::new());
    let pass2 = RwSignal::new(String::new());
    let restore_kind = RwSignal::new(None::<BackupKindView>);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let backup = move || e2ee_view(&ctx).backup;

    let generate = move |_| {
        let Some(m) = manager(&ctx) else { return };
        match m.generate_recovery_key() {
            Ok(k) => {
                error.set(None);
                step.set(BackupStep::Show(k));
            }
            Err(e) => error.set(Some(e.user_message())),
        }
    };
    let confirm = move || {
        let Some(m) = manager(&ctx) else { return };
        let input = typed.get_untracked();
        busy.set(true);
        leptos::task::spawn_local(async move {
            match m.confirm_recovery_key(&input).await {
                Ok(()) => {
                    typed.set(String::new());
                    error.set(None);
                    step.set(BackupStep::Idle);
                    ctx.toaster.success(t!("e2ee.recovery.success"));
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    let save_passphrase = move || {
        let Some(m) = manager(&ctx) else { return };
        let (a, b) = (pass.get_untracked(), pass2.get_untracked());
        if a != b {
            error.set(Some(t!("e2ee.passphrase.mismatch").to_string()));
            return;
        }
        busy.set(true);
        leptos::task::spawn_local(async move {
            match m.backup_with_passphrase(&a).await {
                Ok(()) => {
                    pass.set(String::new());
                    pass2.set(String::new());
                    error.set(None);
                    step.set(BackupStep::Idle);
                    ctx.toaster.success(t!("e2ee.backup.done"));
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    let open_restore = move |_| {
        error.set(None);
        step.set(BackupStep::Restore);
        if let Some(m) = manager(&ctx) {
            leptos::task::spawn_local(async move {
                restore_kind.set(m.backup_kind().await.ok().flatten());
            });
        }
    };
    let restore = move || {
        let Some(m) = manager(&ctx) else { return };
        let input = typed.get_untracked();
        let secret = match restore_kind.get_untracked() {
            Some(BackupKindView::Passphrase) => RestoreSecret::Passphrase(input),
            _ => RestoreSecret::RecoveryKey(input),
        };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match m.restore_from_backup(secret).await {
                Ok(r) => {
                    typed.set(String::new());
                    error.set(None);
                    step.set(BackupStep::Idle);
                    ctx.toaster
                        .success(t!("e2ee.restore.done", count = r.messages));
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    let backup_now = move |_| {
        ctx.spawn("Couldn't back up keys", move |c| async move {
            if let Some(m) = miackalvin_client_core::e2ee::E2eeManager::of(c.e2ee()) {
                m.backup_now().await?;
                ctx.toaster.success(t!("e2ee.backup.done"));
            }
            Ok(())
        })
    };

    view! {
        <div class="card col e2ee-card" style="gap:12px" id="e2ee-backup">
            <h4 class="e2ee-subtitle">{t!("e2ee.backup")}</h4>
            <p class="muted" style="font-size:.85rem;margin:0">{t!("e2ee.backup.body")}</p>
            {move || match step.get() {
                BackupStep::Idle => {
                    let b = backup();
                    let exists = b.on_server == Some(true);
                    view! {
                        <div class="col" style="gap:8px">
                            <div class="row">
                                <Icon name=if exists { IconName::CheckCircle } else { IconName::Key }/>
                                <span class="grow">{if exists { t!("e2ee.backup.exists") } else { t!("e2ee.backup.none") }}</span>
                            </div>
                            {b.auto.then(|| view! { <div class="faint" style="font-size:.82rem">{t!("e2ee.backup.auto")}</div> })}
                            {b.last_uploaded.map(|t| view! {
                                <div class="faint" style="font-size:.82rem">{t!("e2ee.backup.last", when = dates::relative(dates::local(t), crate::platform::local_now()))}</div>
                            })}
                            <div class="row" style="flex-wrap:wrap">
                                <Button icon=IconName::Key on_click=generate>{t!("e2ee.backup.setup")}</Button>
                                <Button variant=Variant::Secondary on_click=move |_| { error.set(None); step.set(BackupStep::Passphrase); }>{t!("e2ee.backup.passphrase")}</Button>
                                {b.auto.then(|| view! { <Button variant=Variant::Secondary icon=IconName::Refresh on_click=backup_now>{t!("e2ee.backup.now")}</Button> })}
                                {b.auto.then(|| view! { <Button variant=Variant::Secondary icon=IconName::Mail on_click=move |_| {
                                    let Some(m) = manager(&ctx) else { return };
                                    leptos::task::spawn_local(async move {
                                        if let Some(k) = m.recovery_key_display().await {
                                            super::email_unlock_link(&ctx, &k);
                                        }
                                    });
                                }>{t!("e2ee.recovery.email_again")}</Button> })}
                                {exists.then(|| view! { <Button variant=Variant::Ghost icon=IconName::Download on_click=open_restore>{t!("e2ee.backup.restore")}</Button> })}
                            </div>
                        </div>
                    }.into_any()
                }
                BackupStep::Show(key) => {
                    let groups: Vec<String> = key.split(' ').map(str::to_string).collect();
                    let (k1, k2, k3) = (key.clone(), key.clone(), key.clone());
                    view! {
                        <div class="col" style="gap:10px">
                            <h4 style="margin:0">{t!("e2ee.recovery.title")}</h4>
                            <p class="muted" style="margin:0">{t!("e2ee.recovery.body")}</p>
                            <div class="e2ee-recovery-key" aria-label="Recovery key">
                                {groups.into_iter().map(|g| view! { <code>{g}</code> }).collect_view()}
                            </div>
                            <p class="faint" style="margin:0;font-size:.8rem">{t!("e2ee.recovery.email_hint")}</p>
                            <div class="row" style="flex-wrap:wrap">
                                <Button variant=Variant::Secondary icon=IconName::Copy on_click=move |_| { crate::platform::copy_to_clipboard(&k1); ctx.toaster.success(t!("common.copied")); }>{t!("common.copy")}</Button>
                                <Button variant=Variant::Secondary icon=IconName::Mail on_click=move |_| super::email_unlock_link(&ctx, &k3)>{t!("e2ee.recovery.email")}</Button>
                                <Button variant=Variant::Secondary icon=IconName::Download on_click=move |_| {
                                    crate::platform::download_text("miackalvin-recovery-key.txt", &format!("Miackalvin recovery key\n\n{k2}\n\nKeep this somewhere safe. Anyone with it can read your encrypted message backup.\n"), "text/plain");
                                }>{t!("e2ee.recovery.download")}</Button>
                                <span class="grow"></span>
                                <Button variant=Variant::Ghost on_click=move |_| step.set(BackupStep::Idle)>{t!("common.cancel")}</Button>
                                <Button on_click=move |_| { typed.set(String::new()); step.set(BackupStep::Confirm(key.clone())); }>{t!("e2ee.recovery.saved")}</Button>
                            </div>
                        </div>
                    }.into_any()
                }
                BackupStep::Confirm(key) => view! {
                    <form class="col" style="gap:10px" on:submit=move |ev| { ev.prevent_default(); confirm(); }>
                        <p class="muted" style="margin:0">{t!("e2ee.recovery.confirm")}</p>
                        <Input value=typed label=t!("e2ee.restore.key") autocomplete="off" autofocus=true input_class="e2ee-key-input"/>
                        <div class="row">
                            <Button variant=Variant::Ghost on_click=move |_| step.set(BackupStep::Show(key.clone()))>{t!("common.cancel")}</Button>
                            <Button submit=true loading=busy>{t!("e2ee.recovery.confirm_button")}</Button>
                        </div>
                    </form>
                }.into_any(),
                BackupStep::Passphrase => view! {
                    <form class="col" style="gap:10px" on:submit=move |ev| { ev.prevent_default(); save_passphrase(); }>
                        <Input value=pass label=t!("e2ee.passphrase.label") kind="password" autocomplete="new-password" hint=t!("e2ee.passphrase.hint").to_string() autofocus=true/>
                        <Input value=pass2 label=t!("e2ee.passphrase.again") kind="password" autocomplete="new-password"/>
                        <div class="row">
                            <Button variant=Variant::Ghost on_click=move |_| step.set(BackupStep::Idle)>{t!("common.cancel")}</Button>
                            <Button submit=true loading=busy>{t!("e2ee.backup.now")}</Button>
                        </div>
                    </form>
                }.into_any(),
                BackupStep::Restore => view! {
                    <form class="col" style="gap:10px" on:submit=move |ev| { ev.prevent_default(); restore(); }>
                        <h4 style="margin:0">{t!("e2ee.restore.title")}</h4>
                        <p class="muted" style="margin:0">{t!("e2ee.restore.body")}</p>
                        {move || if restore_kind.get() == Some(BackupKindView::Passphrase) {
                            view! { <Input value=typed label=t!("e2ee.restore.passphrase") kind="password" autocomplete="current-password" autofocus=true/> }.into_any()
                        } else {
                            view! { <Input value=typed label=t!("e2ee.restore.key") autocomplete="off" autofocus=true input_class="e2ee-key-input"/> }.into_any()
                        }}
                        <div class="row">
                            <Button variant=Variant::Ghost on_click=move |_| step.set(BackupStep::Idle)>{t!("common.cancel")}</Button>
                            <Button submit=true loading=busy>{t!("e2ee.restore.button")}</Button>
                        </div>
                    </form>
                }.into_any(),
            }}
            {move || error.get().map(|e| view! { <div class="form-error">{e}</div> })}
        </div>
    }
}

#[component]
fn Notices() -> impl IntoView {
    let ctx = use_app();
    let notices = move || {
        let mut n = e2ee_view(&ctx).notices;
        n.reverse();
        n.truncate(20);
        n
    };
    view! {
        <div class="col" style="gap:6px">
            <h4 class="e2ee-subtitle">{t!("e2ee.notices")}</h4>
            {move || {
                let list = notices();
                if list.is_empty() {
                    return view! { <p class="faint" style="font-size:.85rem;margin:0">{t!("e2ee.notices.none")}</p> }.into_any();
                }
                list.into_iter().map(|n| {
                    let name = name_of(&ctx, n.user);
                    let text = match &n.kind {
                        KeyNoticeKind::DeviceAdded { name: d } => t!("e2ee.notice.device_added", name = name, device = d),
                        KeyNoticeKind::DeviceRemoved { name: d } => t!("e2ee.notice.device_removed", name = name, device = d),
                        KeyNoticeKind::MasterKeyChanged => t!("e2ee.notice.master_changed", name = name),
                    };
                    let when = dates::relative(dates::local(n.at), crate::platform::local_now());
                    let user = n.user;
                    let mine = Some(user) == ctx.me();
                    view! {
                        <div class=if n.dismissed { "e2ee-banner-row notice dismissed" } else { "e2ee-banner-row notice" }>
                            <Icon name=IconName::Key class="icon-sm"/>
                            <span class="grow">{text}<span class="faint">{format!(" · {when}")}</span></span>
                            {(!mine).then(|| view! { <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| open_verify(&ctx, user)>{t!("e2ee.notice.verify")}</Button> })}
                        </div>
                    }
                }).collect_view().into_any()
            }}
        </div>
    }
}
