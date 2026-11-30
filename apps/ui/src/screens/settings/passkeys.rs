//! Privacy & Safety → Passkeys: add a passkey (WebAuthn registration in the
//! browser), list, rename and remove them.

use crate::components::*;
use crate::logic::{dates, webauthn as wa};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::PasskeyInfo;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::rest::{PasswordConfirm, WebauthnFinishRequest};

#[derive(Clone, Debug, PartialEq)]
enum Mode {
    Idle,
    /// Naming a new passkey before the browser prompt.
    Adding,
    Renaming(String),
    Removing(String),
}

/// The passkey list could not be loaded.
#[derive(Clone, Debug, PartialEq)]
enum ListError {
    /// The server has no passkey management routes (yet).
    Unsupported,
    Failed(String),
}

#[component]
pub fn Passkeys() -> impl IntoView {
    let ctx = use_app();
    let list = RwSignal::new(None::<Result<Vec<PasskeyInfo>, ListError>>);
    let mode = RwSignal::new(Mode::Idle);
    let name = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let count = move || ctx.store(Slices::ME, |s| s.me().map(|m| m.passkeys).unwrap_or(0));
    let usable_here = ctx
        .client()
        .is_some_and(|c| crate::webauthn::available_for(c.http().base_url()));

    let load = move || {
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            let r = c.http().passkeys().await.map_err(|e| {
                // Older servers: 404/405, or the SPA fallback page (not JSON).
                if matches!(e.status(), Some(404 | 405))
                    || matches!(e, miackalvin_client_core::ClientError::Decode(_))
                {
                    ListError::Unsupported
                } else {
                    ListError::Failed(e.user_message())
                }
            });
            list.set(Some(r));
        });
    };
    load();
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
    let set_mode = move |m: Mode| {
        error.set(None);
        password.set(String::new());
        mode.set(m);
    };

    let start_add = move |_| {
        name.set(wa::default_name(&crate::screens::auth::device_name()));
        set_mode(Mode::Adding);
    };
    let create = move || {
        let Some(c) = ctx.client() else { return };
        if busy.get_untracked() {
            return;
        }
        let label = name.get_untracked().trim().to_string();
        busy.set(true);
        error.set(None);
        leptos::task::spawn_local(async move {
            let r: Result<(), String> = async {
                let start = c
                    .http()
                    .webauthn_register_start()
                    .await
                    .map_err(|e| e.user_message())?;
                let credential = crate::webauthn::create(start.options)
                    .await
                    .map_err(|e| e.message())?;
                c.http()
                    .webauthn_register_finish(&WebauthnFinishRequest {
                        ceremony_id: start.ceremony_id,
                        credential,
                        name: (!label.is_empty()).then_some(label),
                        ticket: None,
                        device_name: String::new(),
                    })
                    .await
                    .map_err(|e| e.user_message())
            }
            .await;
            busy.set(false);
            match r {
                Ok(()) => {
                    set_mode(Mode::Idle);
                    ctx.toaster.success(t!("privacy.passkeys.added"));
                    refresh_me();
                    load();
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let rename = move |id: String| {
        let Some(c) = ctx.client() else { return };
        let label = name.get_untracked().trim().to_string();
        if label.is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        leptos::task::spawn_local(async move {
            match c.http().rename_passkey(&id, &label).await {
                Ok(()) => {
                    list.update(|l| {
                        if let Some(Ok(l)) = l
                            && let Some(p) = l.iter_mut().find(|p| p.id == id)
                        {
                            p.name = label;
                        }
                    });
                    set_mode(Mode::Idle);
                    ctx.toaster.success(t!("privacy.passkeys.renamed"));
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    let remove = move |id: String| {
        let Some(c) = ctx.client() else { return };
        if busy.get_untracked() {
            return;
        }
        let req = PasswordConfirm {
            password: password.get_untracked(),
        };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match c.http().delete_passkey(&id, &req).await {
                Ok(()) => {
                    list.update(|l| {
                        if let Some(Ok(l)) = l {
                            l.retain(|p| p.id != id);
                        }
                    });
                    set_mode(Mode::Idle);
                    ctx.toaster.success(t!("privacy.passkeys.removed"));
                    refresh_me();
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };

    let row = move |p: PasskeyInfo| {
        let now = crate::platform::local_now();
        let added = t!(
            "privacy.passkeys.created",
            date = dates::short_date(dates::local(p.created_at))
        );
        let used = match p.last_used_at {
            Some(t) => t!(
                "privacy.passkeys.last_used",
                when = dates::relative(dates::local(t), now)
            ),
            None => t!("privacy.passkeys.never_used").to_string(),
        };
        let meta = format!("{added} · {used}");
        let (id1, id2, id3, id4) = (p.id.clone(), p.id.clone(), p.id.clone(), p.id.clone());
        let (n1, n2) = (p.name.clone(), p.name.clone());
        let renaming = move || mode.get() == Mode::Renaming(id1.clone());
        let removing = move || mode.get() == Mode::Removing(id2.clone());
        view! {
            <div class="passkey-item">
                <div class="session-row passkey-row">
                    <span class="dev-icon"><Icon name=IconName::Key/></span>
                    <div class="grow passkey-main">
                        <Show
                            when=renaming.clone()
                            fallback=move || view! {
                                <div class="passkey-name ellipsis">{n1.clone()}</div>
                                <div class="faint passkey-meta">{meta.clone()}</div>
                            }
                        >
                            {
                                let id = id3.clone();
                                view! {
                                    <form class="row passkey-rename" on:submit=move |ev| { ev.prevent_default(); rename(id.clone()); }>
                                        <Input value=name class="grow" maxlength=64usize autofocus=true/>
                                        <Button submit=true size=Size::Sm loading=busy>{t!("common.save")}</Button>
                                        <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| set_mode(Mode::Idle)>{t!("common.cancel")}</Button>
                                    </form>
                                }
                            }
                        </Show>
                    </div>
                    <Show when=move || mode.get() == Mode::Idle>
                        {
                            let (a, b, nm) = (id4.clone(), id4.clone(), n2.clone());
                            view! {
                                <div class="row passkey-actions">
                                    <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| { name.set(nm.clone()); set_mode(Mode::Renaming(a.clone())); }>{t!("privacy.passkeys.rename")}</Button>
                                    <Button size=Size::Sm variant=Variant::DangerGhost on_click=move |_| set_mode(Mode::Removing(b.clone()))>{t!("privacy.passkeys.remove")}</Button>
                                </div>
                            }
                        }
                    </Show>
                </div>
                <Show when=removing.clone()>
                    {
                        let id = p.id.clone();
                        let label = p.name.clone();
                        view! {
                            <form class="col passkey-confirm" on:submit=move |ev| { ev.prevent_default(); remove(id.clone()); }>
                                <p class="muted">{t!("privacy.passkeys.remove_confirm", name = label.clone())}</p>
                                <Input value=password label=t!("auth.password") kind="password" autocomplete="current-password" autofocus=true/>
                                <div class="row">
                                    <Button variant=Variant::Ghost on_click=move |_| set_mode(Mode::Idle)>{t!("common.cancel")}</Button>
                                    <Button submit=true variant=Variant::Danger loading=busy>{t!("privacy.passkeys.remove")}</Button>
                                </div>
                            </form>
                        }
                    }
                </Show>
            </div>
        }
    };

    view! {
        <div class="settings-section passkeys">
            <h3>{t!("privacy.passkeys")}</h3>
            <p>{t!("privacy.passkeys.body")}</p>
            <div class="card col" style="gap:12px">
                {move || match list.get() {
                    None => view! { <Skeleton height="64px"/> }.into_any(),
                    Some(Ok(items)) if items.is_empty() => view! {
                        <p class="muted passkey-empty">{t!("privacy.passkeys.empty")}</p>
                    }.into_any(),
                    Some(Ok(items)) => view! {
                        <div class="col passkey-list" role="list">
                            {items.into_iter().map(row).collect_view()}
                        </div>
                    }.into_any(),
                    Some(Err(ListError::Unsupported)) => view! {
                        <div class="row">
                            <Icon name=IconName::Key/>
                            <span class="grow">{move || t!("privacy.passkeys.count", n = count())}</span>
                        </div>
                        <p class="field-hint">{t!("privacy.passkeys.list_unavailable")}</p>
                    }.into_any(),
                    Some(Err(ListError::Failed(e))) => view! { <div class="form-error">{e}</div> }.into_any(),
                }}
                <Show
                    when=move || mode.get() == Mode::Adding
                    fallback=move || view! {
                        <div class="row passkey-add">
                            <span class="grow field-hint">
                                {(!usable_here).then(|| t!("privacy.passkeys.unavailable_here"))}
                            </span>
                            <Button icon=IconName::Plus disabled=!usable_here on_click=start_add>{t!("privacy.passkeys.add")}</Button>
                        </div>
                    }
                >
                    <form class="col passkey-new" on:submit=move |ev| { ev.prevent_default(); create(); }>
                        <Input value=name label=t!("privacy.passkeys.name") hint=t!("privacy.passkeys.name_hint") maxlength=64usize autofocus=true/>
                        <div class="row">
                            <Button variant=Variant::Ghost on_click=move |_| set_mode(Mode::Idle)>{t!("common.cancel")}</Button>
                            <Button submit=true icon=IconName::Key loading=busy>{t!("privacy.passkeys.create")}</Button>
                        </div>
                    </form>
                </Show>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </div>
            <p class="field-hint">{t!("privacy.passkeys.mfa_note")}</p>
        </div>
    }
}
