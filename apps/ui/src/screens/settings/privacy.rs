//! Privacy & Safety: encryption, passkeys, two-factor authentication and
//! signed-in devices.

use crate::components::*;
use crate::logic::dates;
use crate::logic::qr::qr_path;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::SessionInfo;
use miackalvin_proto::rest::{PasswordConfirm, TotpEnableRequest, TotpSetupResponse};

#[component]
pub fn PrivacySettings() -> impl IntoView {
    view! {
        <h1>{t!("settings.privacy")}</h1>
        // e2ee: devices, security key, recovery
        <crate::screens::e2ee::EncryptionSettings/>
        <super::passkeys::Passkeys/>
        <TwoFactor/>
        <Sessions/>
    }
}

#[component]
fn Sessions() -> impl IntoView {
    let ctx = use_app();
    let sessions = RwSignal::new(None::<Result<Vec<SessionInfo>, String>>);
    let load = move || {
        if let Some(c) = ctx.client() {
            leptos::task::spawn_local(async move {
                sessions.set(Some(
                    c.http().sessions().await.map_err(|e| e.user_message()),
                ));
            });
        }
    };
    load();
    view! {
        <div class="settings-section">
            <h3>{t!("privacy.sessions")}</h3>
            <p>{t!("privacy.sessions.body")}</p>
            {move || match sessions.get() {
                None => view! { <Skeleton height="64px"/><Skeleton height="64px"/> }.into_any(),
                Some(Err(e)) => view! { <div class="form-error">{e}</div> }.into_any(),
                Some(Ok(list)) => {
                    let now = crate::platform::local_now();
                    list.into_iter().map(|s| {
                        let id = s.id;
                        let mobile = s.device_name.contains("Android") || s.device_name.contains("iOS");
                        view! {
                            <div class="session-row">
                                <span class="dev-icon"><Icon name=if mobile { IconName::Phone } else { IconName::Monitor }/></span>
                                <div class="grow">
                                    <div style="font-weight:650;color:var(--text-heading)">
                                        {s.device_name.clone()}
                                        {s.current.then(|| view! { <span class="pill-tag" style="margin-left:8px;background:var(--accent-soft);color:var(--text-heading)">{t!("privacy.this_device")}</span> })}
                                    </div>
                                    <div class="faint" style="font-size:.8rem">
                                        {format!("Active {} · signed in {}", dates::relative(dates::local(s.last_seen_at), now), dates::short_date(dates::local(s.created_at)))}
                                        {s.ip_hint.clone().map(|ip| format!(" · {ip}"))}
                                    </div>
                                </div>
                                {(!s.current).then(|| view! {
                                    <Button size=Size::Sm variant=Variant::DangerGhost on_click=move |_| {
                                        ctx.spawn("Couldn't revoke session", move |c| async move {
                                            c.http().revoke_session(id).await?;
                                            sessions.update(|s| if let Some(Ok(l)) = s { l.retain(|x| x.id != id) });
                                            Ok(())
                                        })
                                    }>{t!("privacy.revoke")}</Button>
                                })}
                            </div>
                        }
                    }).collect_view().into_any()
                }
            }}
        </div>
    }
}

#[derive(Clone, PartialEq)]
enum MfaStep {
    Idle,
    Setup(TotpSetupResponse),
    Codes(Vec<String>),
    Disable,
}

#[component]
fn TwoFactor() -> impl IntoView {
    let ctx = use_app();
    let enabled = move || ctx.store(Slices::ME, |s| s.me().map(|m| m.mfa_totp).unwrap_or(false));
    let step = RwSignal::new(MfaStep::Idle);
    let code = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let refresh_me = move || {
        if let Some(c) = ctx.client() {
            leptos::task::spawn_local(async move {
                if let Ok(me) = c.http().me().await {
                    c.store()
                        .apply(&miackalvin_proto::gateway::Event::CurrentUserUpdate(
                            Box::new(me),
                        ));
                }
            });
        }
    };
    let begin = move |_| {
        let Some(c) = ctx.client() else { return };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match c.http().totp_setup().await {
                Ok(s) => step.set(MfaStep::Setup(s)),
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    let enable = move || {
        let Some(c) = ctx.client() else { return };
        let req = TotpEnableRequest {
            code: code.get_untracked().split_whitespace().collect(),
        };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match c.http().totp_enable(&req).await {
                Ok(r) => {
                    error.set(None);
                    code.set(String::new());
                    step.set(MfaStep::Codes(r.recovery_codes));
                    refresh_me();
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    let disable = move || {
        let Some(c) = ctx.client() else { return };
        let req = PasswordConfirm {
            password: password.get_untracked(),
        };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match c.http().totp_disable(&req).await {
                Ok(()) => {
                    password.set(String::new());
                    step.set(MfaStep::Idle);
                    refresh_me();
                    ctx.toaster.success("Two-factor authentication removed.");
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    view! {
        <div class="settings-section">
            <h3>{t!("privacy.mfa")}</h3>
            <p>{t!("privacy.mfa.body")}</p>
            <div class="card col" style="gap:14px">
                {move || match step.get() {
                    MfaStep::Idle => if enabled() {
                        view! {
                            <div class="row">
                                <Icon name=IconName::Shield/>
                                <span class="grow">{t!("privacy.mfa.enabled")}</span>
                                <Button variant=Variant::DangerGhost on_click=move |_| step.set(MfaStep::Disable)>{t!("privacy.mfa.disable")}</Button>
                            </div>
                        }.into_any()
                    } else {
                        view! {
                            <div class="row">
                                <Icon name=IconName::Key/>
                                <span class="grow muted">"Not enabled"</span>
                                <Button loading=busy on_click=begin>{t!("privacy.mfa.enable")}</Button>
                            </div>
                        }.into_any()
                    },
                    MfaStep::Setup(s) => {
                        let qr = qr_path(&s.otpauth_url);
                        view! {
                            <div class="qr-box">
                                {qr.map(|(w, d)| view! {
                                    <svg viewBox=format!("-2 -2 {} {}", w + 4, w + 4) role="img" aria-label="QR code for your authenticator app" shape-rendering="crispEdges">
                                        <path d=d fill="#0a0c13"></path>
                                    </svg>
                                })}
                                <div class="col grow" style="min-width:220px">
                                    <p class="muted">{t!("privacy.mfa.scan")}</p>
                                    <p class="faint" style="font-size:.8rem">{t!("privacy.mfa.secret")}</p>
                                    <code style="word-break:break-all;padding:6px 10px;border-radius:8px;background:var(--bg-input)">{s.secret_base32.clone()}</code>
                                    <form class="row" on:submit=move |ev| { ev.prevent_default(); enable(); }>
                                        <Input value=code placeholder="123456" input_class="code-input" maxlength=6usize autocomplete="one-time-code" autofocus=true/>
                                        <Button submit=true loading=busy>{t!("common.confirm")}</Button>
                                    </form>
                                </div>
                            </div>
                        }.into_any()
                    }
                    MfaStep::Codes(codes) => {
                        let text = codes.join("\n");
                        view! {
                            <h3>{t!("privacy.mfa.recovery")}</h3>
                            <p class="muted">{t!("privacy.mfa.recovery.body")}</p>
                            <div class="recovery-codes">{codes.into_iter().map(|c| view! { <code>{c}</code> }).collect_view()}</div>
                            <div class="row">
                                <Button variant=Variant::Secondary icon=IconName::Copy on_click=move |_| { crate::platform::copy_to_clipboard(&text); ctx.toaster.success(t!("common.copied")); }>{t!("common.copy")}</Button>
                                <Button on_click=move |_| step.set(MfaStep::Idle)>{t!("common.done")}</Button>
                            </div>
                        }.into_any()
                    }
                    MfaStep::Disable => view! {
                        <form class="col" on:submit=move |ev| { ev.prevent_default(); disable(); }>
                            <Input value=password label=t!("auth.password") kind="password" autocomplete="current-password" autofocus=true/>
                            <div class="row">
                                <Button variant=Variant::Ghost on_click=move |_| step.set(MfaStep::Idle)>{t!("common.cancel")}</Button>
                                <Button submit=true variant=Variant::Danger loading=busy>{t!("privacy.mfa.disable")}</Button>
                            </div>
                        </form>
                    }.into_any(),
                }}
                {move || error.get().map(|e| view! { <div class="form-error">{e}</div> })}
            </div>
        </div>
    }
}
