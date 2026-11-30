//! My Account: identity card, password change, signed-in accounts.

use crate::app::start_session;
use crate::components::*;
use crate::logic::format::hue_of;
use crate::screens::shell::media;
use crate::state::{AppCtx, SettingsSection, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::rest::ChangePasswordRequest;

#[component]
pub fn AccountSettings() -> impl IntoView {
    let ctx = use_app();
    let me = move || ctx.store(Slices::ME, |s| s.me().cloned());
    view! {
        <h1>{t!("settings.account")}</h1>
        {move || me().map(|m| {
            let u = m.profile.user.clone();
            let avatar = u.avatar.as_ref().and_then(|a| media(&a.key));
            let banner = m.profile.banner.as_ref().and_then(|b| media(&b.key))
                .map(|b| format!("background-image:url('{b}');background-size:cover"))
                .or_else(|| m.profile.accent_color.map(|c| format!("background:{}", crate::logic::format::color_style_bg(&c))));
            view! {
                <div class="card account-card settings-section">
                    <div class="banner" style=banner></div>
                    <div class="account-head">
                        <Avatar name=u.shown_name().to_string() src=avatar size=84 hue=hue_of(&u.id.0)/>
                        <div class="grow" style="padding-bottom:8px">
                            <h2>{u.shown_name().to_string()}</h2>
                            <div class="muted">"@"{u.username.clone()}</div>
                        </div>
                        <div style="padding-bottom:12px">
                            <Button on_click=move |_| ctx.ui.settings.set(Some(SettingsSection::Profile))>"Edit user profile"</Button>
                        </div>
                    </div>
                    <div class="rows">
                        <div class="kv-row"><div class="grow"><div class="k">{t!("account.username")}</div><div class="v">{u.username.clone()}</div></div></div>
                        <div class="kv-row"><div class="grow"><div class="k">{t!("account.email")}</div><div class="v">{m.email.clone().unwrap_or_else(|| t!("account.none").to_string())}</div></div></div>
                        <div class="kv-row"><div class="grow"><div class="k">"Two-factor"</div><div class="v">{if m.mfa_totp { "Enabled" } else { "Off" }}</div></div>
                            <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| ctx.ui.settings.set(Some(SettingsSection::Privacy))>"Manage"</Button>
                        </div>
                    </div>
                </div>
            }
        })}
        <PasswordForm/>
        <AccountsList ctx=ctx/>
    }
}

#[component]
fn PasswordForm() -> impl IntoView {
    let ctx = use_app();
    let current = RwSignal::new(String::new());
    let new = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let new_err = Signal::derive(move || {
        let p = new.get();
        (!p.is_empty())
            .then(|| {
                miackalvin_proto::validate::password(&p)
                    .err()
                    .map(str::to_string)
            })
            .flatten()
    });
    let submit = move || {
        if busy.get_untracked() || new_err.get_untracked().is_some() {
            return;
        }
        let req = ChangePasswordRequest {
            current_password: current.get_untracked(),
            new_password: new.get_untracked(),
            logout_others: true,
        };
        let Some(c) = ctx.client() else { return };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match c.http().change_password(&req).await {
                Ok(()) => {
                    current.set(String::new());
                    new.set(String::new());
                    error.set(None);
                    ctx.toaster.success(t!("account.password_changed"));
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };
    view! {
        <form class="settings-section" on:submit=move |ev| { ev.prevent_default(); submit(); }>
            <h3>{t!("account.change_password")}</h3>
            <p>"Changing your password signs out your other devices."</p>
            <div class="card col" style="gap:12px">
                <Input value=current label=t!("account.current_password") kind="password" autocomplete="current-password"/>
                <Input value=new label=t!("account.new_password") kind="password" autocomplete="new-password" error=new_err hint=t!("auth.password.hint")/>
                {move || error.get().map(|e| view! { <div class="form-error">{e}</div> })}
                <div><Button submit=true loading=busy disabled=Signal::derive(move || current.get().is_empty() || new.get().is_empty())>{t!("account.change_password")}</Button></div>
            </div>
        </form>
    }
}

#[component]
fn AccountsList(ctx: AppCtx) -> impl IntoView {
    let accounts = ctx.accounts.get_value().list();
    let active = ctx.account.get_untracked().map(|a| a.id);
    view! {
        <div class="settings-section">
            <h3>"Accounts"</h3>
            <p>"Stay signed in to several instances and switch between them."</p>
            {accounts.into_iter().map(|a| {
                let is_active = Some(&a.id) == active.as_ref();
                let a2 = a.clone();
                let host = if a.instance_url.is_empty() { crate::platform::origin() } else { a.instance_url.clone() };
                view! {
                    <div class="session-row">
                        <Avatar name=a.shown_name().to_string() size=40 hue=hue_of(&a.user_id.0)/>
                        <div class="grow">
                            <div style="font-weight:650;color:var(--text-heading)">{a.shown_name().to_string()}</div>
                            <div class="faint" style="font-size:.8rem">{format!("@{} · {host}", a.username)}</div>
                        </div>
                        {if is_active {
                            view! { <span class="pill-tag">"Active"</span> }.into_any()
                        } else {
                            view! { <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| {
                                let a = a2.clone();
                                leptos::task::spawn_local(async move {
                                    match ctx.accounts.get_value().credentials(&a.id).await {
                                        Ok(creds) => {
                                            ctx.accounts.get_value().set_active(Some(&a.id));
                                            start_session(ctx, a.instance_url.clone(), creds, Some(a));
                                        }
                                        Err(e) => ctx.toaster.error("Can't switch account", e.user_message()),
                                    }
                                });
                            }>"Switch"</Button> }.into_any()
                        }}
                    </div>
                }
            }).collect_view()}
            <div>
                <Button variant=Variant::Secondary icon=IconName::Plus on_click=move |_| {
                    ctx.ui.settings.set(None);
                    ctx.accounts.get_value().set_active(None);
                    ctx.set_client(None, None);
                    ctx.phase.set(crate::state::Phase::Auth);
                }>"Add an account"</Button>
            </div>
        </div>
    }
}
