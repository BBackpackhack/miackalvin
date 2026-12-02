//! Instance picker, login (password or passkey), registration and
//! two-factor (authenticator code, recovery code or passkey) screens.

use crate::app::start_session;
use crate::components::*;
use crate::platform;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::accounts::{AccountRecord, AuthKind};
use miackalvin_client_core::{Credentials, Http, normalize_base_url};
use miackalvin_proto::models::{InstanceInfo, RegistrationMode};
use miackalvin_proto::rest::*;

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Instance,
    Login,
    Register,
    Mfa {
        ticket: String,
        /// The account has an authenticator app (codes / recovery codes).
        totp: bool,
        /// The account has passkeys.
        webauthn: bool,
        /// Show the recovery-code input instead of the 6-digit one.
        recovery: bool,
    },
}

#[derive(Clone, Copy)]
struct AuthState {
    step: RwSignal<Step>,
    base: RwSignal<String>,
    info: RwSignal<Option<InstanceInfo>>,
    error: RwSignal<Option<String>>,
    busy: RwSignal<bool>,
}

impl AuthState {
    fn instance_name(&self) -> String {
        self.info
            .get()
            .map(|i| i.name)
            .unwrap_or_else(|| "your instance".into())
    }
    fn http(&self) -> Http {
        Http::new(self.base.get_untracked(), Credentials::None)
    }
    /// Passkeys can be used for this instance from this page.
    fn passkeys_here(&self) -> bool {
        crate::webauthn::available_for(&self.base.get())
    }
}

/// Sign in with a passkey: passwordless (discoverable credential) without a
/// `ticket`, or as the second factor after the password step with one.
fn passkey_login(
    ctx: crate::state::AppCtx,
    st: AuthState,
    ticket: Option<String>,
    pending: RwSignal<bool>,
) {
    if st.busy.get_untracked() {
        return;
    }
    st.busy.set(true);
    pending.set(true);
    st.error.set(None);
    let http = st.http();
    leptos::task::spawn_local(async move {
        let fail = move |msg: String| {
            st.busy.set(false);
            pending.set(false);
            st.error.set(Some(msg));
        };
        let start = match http.webauthn_login_start(ticket.clone()).await {
            Ok(s) => s,
            Err(e) => return fail(e.user_message()),
        };
        let credential = match crate::webauthn::get(start.options).await {
            Ok(c) => c,
            // Dismissed / timed out: say so calmly, nothing else to do.
            Err(e) => return fail(e.message()),
        };
        let req = WebauthnFinishRequest {
            ceremony_id: start.ceremony_id,
            credential,
            name: None,
            ticket,
            device_name: device_name(),
        };
        match http.webauthn_login_finish(&req).await {
            Ok(auth) => finish(ctx, st, auth),
            Err(e) => fail(e.user_message()),
        }
    });
}

/// Finish authentication: build credentials, persist the account, start.
fn finish(ctx: crate::state::AppCtx, st: AuthState, auth: AuthResponse) {
    let base = st.base.get_untracked();
    // The served web client authenticates its own origin with the cookie
    // the server just set; everything else uses the bearer token.
    let cookie = base.is_empty() && !platform::is_desktop();
    let creds = if cookie {
        Credentials::Cookie
    } else {
        Credentials::Bearer(auth.token.clone())
    };
    let info = st.info.get_untracked();
    leptos::task::spawn_local(async move {
        let http = Http::new(base.clone(), creds.clone());
        let me = match http.me().await {
            Ok(m) => m,
            Err(e) => {
                st.busy.set(false);
                st.error.set(Some(e.user_message()));
                return;
            }
        };
        let rec = AccountRecord {
            id: AccountRecord::make_id(&base, me.profile.user.id),
            instance_url: base.clone(),
            instance_name: info.map(|i| i.name).unwrap_or_default(),
            user_id: me.profile.user.id,
            username: me.profile.user.username.clone(),
            display_name: me.profile.user.display_name.clone(),
            avatar: me.profile.user.avatar.clone(),
            auth: if cookie {
                AuthKind::Cookie
            } else {
                AuthKind::Token
            },
            last_used: miackalvin_client_core::platform::now(),
        };
        let token = (!cookie).then_some(auth.token);
        if let Err(e) = ctx
            .accounts
            .get_value()
            .add(rec.clone(), token.as_deref())
            .await
        {
            ctx.toaster
                .warning("Signed in for this session only", e.user_message());
        }
        st.busy.set(false);
        start_session(ctx, base, creds, Some(rec));
    });
}

#[component]
pub fn AuthScreen() -> impl IntoView {
    let desktop = platform::is_desktop();
    let st = AuthState {
        step: RwSignal::new(if desktop { Step::Instance } else { Step::Login }),
        base: RwSignal::new(String::new()),
        info: RwSignal::new(None),
        error: RwSignal::new(None),
        busy: RwSignal::new(false),
    };
    // Web: default to the instance that served us.
    if !desktop {
        leptos::task::spawn_local(async move {
            match Http::new("", Credentials::None).instance().await {
                Ok(i) => st.info.set(Some(i)),
                Err(_) => st.step.set(Step::Instance),
            }
        });
    }
    Effect::new(move |_| {
        st.step.track();
        st.error.set(None);
    });
    view! {
        <div class="auth">
            <AuthArt/>
            <main class="auth-panel">
                {move || {
                    match st.step.get() {
                        Step::Instance => view! { <InstanceStep st=st/> }.into_any(),
                        Step::Login => view! { <LoginStep st=st/> }.into_any(),
                        Step::Register => view! { <RegisterStep st=st/> }.into_any(),
                        Step::Mfa { ticket, totp, webauthn, recovery } => view! {
                            <MfaStep st=st ticket=ticket totp=totp webauthn=webauthn recovery=recovery/>
                        }.into_any(),
                    }
                }}
            </main>
        </div>
    }
}

#[component]
fn AuthArt() -> impl IntoView {
    view! {
        <aside class="auth-art" aria-hidden="true">
            <div class="auth-brand"><Logo size=36/></div>
            <div class="auth-hero">
                <h1>"Chat on a server you run."</h1>
                <p>{t!("app.tagline")} " Text, voice and end-to-end encrypted DMs, on infrastructure you control."</p>
                <div class="auth-bubbles">
                    <div class="auth-bubble"><Avatar name="Robin" hue=262u16 size=26/>"Voice in 5?"</div>
                    <div class="auth-bubble"><Avatar name="Kai" hue=170u16 size=26/>"Sure, joining the lounge."</div>
                    <div class="auth-bubble"><Avatar name="Sam" hue=20u16 size=26/>"Pushed the new theme, take a look."</div>
                </div>
            </div>
            <div class="auth-features">
                <span><Icon name=IconName::Server class="icon-sm"/>"Self-hosted"</span>
                <span><Icon name=IconName::Lock class="icon-sm"/>"E2EE DMs"</span>
                <span><Icon name=IconName::Palette class="icon-sm"/>"Fully themeable"</span>
            </div>
        </aside>
    }
}

#[component]
fn FormError(st: AuthState) -> impl IntoView {
    move || {
        st.error.get().map(|e| view! {
            <div class="form-error" role="alert"><Icon name=IconName::Alert class="icon-sm"/><span>{e}</span></div>
        })
    }
}

#[component]
fn InstanceStep(st: AuthState) -> impl IntoView {
    let ctx = use_app();
    let address = RwSignal::new(String::new());
    let desktop = platform::is_desktop();
    let known = ctx.accounts.get_value().known_instances();
    let accounts = ctx.accounts.get_value().list();
    let connect = move |raw: String| {
        let base = match normalize_base_url(&raw) {
            Ok(b) => b,
            Err(e) => {
                st.error.set(Some(e.user_message()));
                return;
            }
        };
        // The serving origin is "same-origin" (cookie auth).
        let base = if !desktop && base == platform::origin() {
            String::new()
        } else {
            base
        };
        st.busy.set(true);
        st.error.set(None);
        leptos::task::spawn_local(async move {
            match Http::new(base.clone(), Credentials::None).instance().await {
                Ok(info) => {
                    st.base.set(base);
                    st.info.set(Some(info));
                    st.busy.set(false);
                    st.step.set(Step::Login);
                }
                Err(_) => {
                    st.busy.set(false);
                    st.error.set(Some(t!("auth.instance.unreachable").into()));
                }
            }
        });
    };
    let submit = move || connect(address.get_untracked());
    view! {
        <form class="auth-card" on:submit=move |ev| { ev.prevent_default(); submit(); }>
            <header>
                <h1>{t!("auth.instance.title")}</h1>
                <p>{t!("auth.instance.subtitle")}</p>
            </header>
            {(!accounts.is_empty()).then(|| view! {
                <div class="col">
                    <h4>"Accounts"</h4>
                    {accounts.into_iter().map(|a| {
                        let a2 = a.clone();
                        let host = if a.instance_url.is_empty() { platform::origin() } else { a.instance_url.clone() };
                        view! {
                            <button type="button" class="instance-chip" on:click=move |_| {
                                let a = a2.clone();
                                leptos::task::spawn_local(async move {
                                    match ctx.accounts.get_value().credentials(&a.id).await {
                                        Ok(creds) => {
                                            ctx.accounts.get_value().set_active(Some(&a.id));
                                            start_session(ctx, a.instance_url.clone(), creds, Some(a));
                                        }
                                        Err(_) => {
                                            st.base.set(a.instance_url.clone());
                                            st.step.set(Step::Login);
                                        }
                                    }
                                });
                            }>
                                <Avatar name=a.shown_name().to_string() size=36 hue=crate::logic::format::hue_of(&a.user_id.0)/>
                                <div class="grow">
                                    <div class="inst-name">{a.shown_name().to_string()}</div>
                                    <div class="inst-url">{format!("{} · {host}", a.username)}</div>
                                </div>
                                <Icon name=IconName::ChevronRight class="icon-sm"/>
                            </button>
                        }
                    }).collect_view()}
                </div>
            })}
            {(!desktop).then(|| view! {
                <button type="button" class="instance-chip" on:click=move |_| {
                    st.base.set(String::new());
                    st.step.set(Step::Login);
                }>
                    <span class="inst-icon"><Icon name=IconName::Server/></span>
                    <div class="grow">
                        <div class="inst-name">{move || st.info.get().map(|i| i.name).unwrap_or_else(|| t!("auth.instance.this").into())}</div>
                        <div class="inst-url">{platform::origin()}</div>
                    </div>
                    <Icon name=IconName::ChevronRight class="icon-sm"/>
                </button>
                <Divider label="or".to_string()/>
            })}
            <Input
                value=address
                label=t!("auth.instance.address")
                placeholder=t!("auth.instance.placeholder")
                icon=IconName::Globe
                autocomplete="url"
                autofocus=desktop
            />
            <FormError st=st/>
            <Button submit=true block=true size=Size::Lg loading=st.busy>{t!("auth.instance.connect")}</Button>
            {(!known.is_empty()).then(|| view! {
                <div class="col">
                    <h4>{t!("auth.instance.recent")}</h4>
                    {known.into_iter().filter(|k| !k.url.is_empty()).map(|k| {
                        let url = k.url.clone();
                        view! {
                            <button type="button" class="instance-chip" on:click=move |_| connect(url.clone())>
                                <span class="inst-icon"><Icon name=IconName::Server/></span>
                                <div class="grow">
                                    <div class="inst-name">{if k.name.is_empty() { k.url.clone() } else { k.name.clone() }}</div>
                                    <div class="inst-url">{k.url.clone()}</div>
                                </div>
                            </button>
                        }
                    }).collect_view()}
                </div>
            })}
        </form>
    }
}

#[component]
fn InstanceBadge(st: AuthState) -> impl IntoView {
    view! {
        <div class="instance-chip">
            <span class="inst-icon"><Icon name=IconName::Server/></span>
            <div class="grow">
                <div class="inst-name">{move || st.instance_name()}</div>
                <div class="inst-url">{move || { let b = st.base.get(); if b.is_empty() { platform::origin() } else { b } }}</div>
            </div>
            <button type="button" class="btn btn-link" on:click=move |_| st.step.set(Step::Instance)>{t!("auth.switch_instance")}</button>
        </div>
    }
}

#[component]
fn LoginStep(st: AuthState) -> impl IntoView {
    let ctx = use_app();
    let username = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let passkey_pending = RwSignal::new(false);
    let browser_code = RwSignal::new(None::<String>);
    let browser_sign_in = move || {
        if st.busy.get_untracked() {
            return;
        }
        st.busy.set(true);
        st.error.set(None);
        let base = st.base.get_untracked();
        leptos::task::spawn_local(async move {
            let done: Box<dyn FnOnce(Result<AuthResponse, String>)> = Box::new(move |r| {
                let _ = browser_code.try_set(None);
                match r {
                    Ok(auth) => finish(ctx, st, auth),
                    Err(e) => {
                        let _ = st.busy.try_set(false);
                        let _ = st.error.try_set(Some(e));
                    }
                }
            });
            match crate::screens::desktop_login::start(base, device_name(), done).await {
                Ok(code) => browser_code.set(Some(code)),
                Err(e) => {
                    st.busy.set(false);
                    st.error.set(Some(e));
                }
            }
        });
    };
    let cancel_browser = move || {
        crate::screens::desktop_login::cancel();
        browser_code.set(None);
        st.busy.set(false);
    };
    let submit = move || {
        if st.busy.get_untracked() {
            return;
        }
        st.busy.set(true);
        passkey_pending.set(false);
        st.error.set(None);
        let req = LoginRequest {
            username: username.get_untracked().trim().to_lowercase(),
            password: password.get_untracked(),
            device_name: device_name(),
        };
        let http = st.http();
        leptos::task::spawn_local(async move {
            match http.login(&req).await {
                Ok(LoginResponse::Success(auth)) => finish(ctx, st, auth),
                Ok(LoginResponse::Mfa { mfa }) => {
                    st.busy.set(false);
                    st.step.set(Step::Mfa {
                        ticket: mfa.ticket,
                        totp: mfa.totp,
                        webauthn: mfa.webauthn,
                        recovery: !mfa.totp && !mfa.webauthn,
                    });
                }
                Err(e) => {
                    st.busy.set(false);
                    st.error.set(Some(e.user_message()));
                }
            }
        });
    };
    let can_register = move || {
        st.info
            .get()
            .is_none_or(|i| i.registration != RegistrationMode::Closed)
    };
    view! {
        <form class="auth-card" on:submit=move |ev| { ev.prevent_default(); submit(); }>
            <header>
                <h1>{t!("auth.login.title")}</h1>
                <p>{move || t!("auth.login.subtitle", instance = st.instance_name())}</p>
            </header>
            <InstanceBadge st=st/>
            <Input value=username label=t!("auth.username") autocomplete="username" icon=IconName::User required=true autofocus=true/>
            <Input value=password label=t!("auth.password") kind="password" autocomplete="current-password" icon=IconName::Key required=true/>
            <FormError st=st/>
            <Button submit=true block=true size=Size::Lg loading=Signal::derive(move || st.busy.get() && !passkey_pending.get())>{t!("auth.login")}</Button>
            <Show when=move || st.passkeys_here()>
                <Divider label=t!("auth.or").to_string()/>
                <Button
                    variant=Variant::Secondary
                    block=true
                    size=Size::Lg
                    icon=IconName::Key
                    class="passkey-btn"
                    loading=Signal::derive(move || st.busy.get() && passkey_pending.get())
                    on_click=move |_| passkey_login(ctx, st, None, passkey_pending)
                >
                    {t!("auth.passkey.sign_in")}
                </Button>
            </Show>
            // Desktop app: passkeys run in the system browser instead.
            <Show when=move || platform::is_desktop() && !st.passkeys_here()>
                <Divider label=t!("auth.or").to_string()/>
                {move || match browser_code.get() {
                    None => view! {
                        <Button variant=Variant::Secondary block=true size=Size::Lg icon=IconName::Key
                            class="passkey-btn" on_click=move |_| browser_sign_in()>
                            {t!("auth.browser.sign_in")}
                        </Button>
                        <p class="auth-hint muted">{t!("auth.browser.hint")}</p>
                    }.into_any(),
                    Some(code) => view! {
                        <div class="browser-signin" role="status">
                            <p>{t!("auth.browser.code")}</p>
                            <code class="user-code">{code}</code>
                            <p class="muted">{t!("auth.browser.waiting")}</p>
                            <Button variant=Variant::Ghost on_click=move |_| cancel_browser()>{t!("common.cancel")}</Button>
                        </div>
                    }.into_any(),
                }}
            </Show>
            <Show when=can_register>
                <p class="auth-alt">
                    {t!("auth.no_account")} " "
                    <button type="button" class="btn btn-link" on:click=move |_| st.step.set(Step::Register)>{t!("auth.register")}</button>
                </p>
            </Show>
        </form>
    }
}

pub(crate) fn device_name() -> String {
    let ua = platform::window()
        .and_then(|w| w.navigator().user_agent().ok())
        .unwrap_or_default();
    let browser = if ua.contains("Firefox") {
        "Firefox"
    } else if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("Chrome") {
        "Chrome"
    } else if ua.contains("Safari") {
        "Safari"
    } else {
        "Browser"
    };
    let os = if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Mac OS") {
        "macOS"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("Linux") {
        "Linux"
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        "iOS"
    } else {
        "Unknown OS"
    };
    if platform::is_desktop() {
        format!("Miackalvin Desktop on {os}")
    } else {
        format!("{browser} on {os}")
    }
}

#[component]
fn RegisterStep(st: AuthState) -> impl IntoView {
    let ctx = use_app();
    let username = RwSignal::new(String::new());
    let display = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let email = RwSignal::new(String::new());
    let invite = RwSignal::new(String::new());
    let field_errors = RwSignal::new(Vec::<(String, String)>::new());
    let field = move |name: &'static str| {
        Signal::derive(move || {
            field_errors
                .get()
                .into_iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v)
        })
    };
    let user_err = Signal::derive(move || {
        let u = username.get();
        if u.is_empty() {
            return field("username").get();
        }
        miackalvin_proto::validate::username(&u.trim().to_lowercase())
            .err()
            .map(str::to_string)
            .or_else(|| field("username").get())
    });
    let pass_err = Signal::derive(move || {
        let p = password.get();
        if p.is_empty() {
            return field("password").get();
        }
        miackalvin_proto::validate::password(&p)
            .err()
            .map(str::to_string)
            .or_else(|| field("password").get())
    });
    let invite_only = move || {
        st.info
            .get()
            .is_some_and(|i| i.registration == RegistrationMode::InviteOnly)
    };
    let closed = move || {
        st.info
            .get()
            .is_some_and(|i| i.registration == RegistrationMode::Closed)
    };
    let submit = move || {
        if st.busy.get_untracked()
            || user_err.get_untracked().is_some()
            || pass_err.get_untracked().is_some()
        {
            return;
        }
        st.busy.set(true);
        st.error.set(None);
        field_errors.set(vec![]);
        let nonempty = |s: String| {
            let t = s.trim().to_string();
            (!t.is_empty()).then_some(t)
        };
        let req = RegisterRequest {
            username: username.get_untracked().trim().to_lowercase(),
            password: password.get_untracked(),
            email: nonempty(email.get_untracked()),
            display_name: nonempty(display.get_untracked()),
            invite_code: nonempty(invite.get_untracked()),
            device_name: device_name(),
        };
        let http = st.http();
        leptos::task::spawn_local(async move {
            match http.register(&req).await {
                Ok(auth) => finish(ctx, st, auth),
                Err(e) => {
                    st.busy.set(false);
                    field_errors.set(e.field_errors());
                    st.error.set(Some(e.user_message()));
                }
            }
        });
    };
    view! {
        <form class="auth-card" on:submit=move |ev| { ev.prevent_default(); submit(); }>
            <header>
                <h1>{t!("auth.register.title")}</h1>
                <p>{move || t!("auth.register.subtitle", instance = st.instance_name())}</p>
            </header>
            <InstanceBadge st=st/>
            <Show when=closed>
                <div class="form-error"><Icon name=IconName::Lock class="icon-sm"/>{t!("auth.registration_closed")}</div>
            </Show>
            <Input value=username label=t!("auth.username") autocomplete="username" icon=IconName::User required=true autofocus=true error=user_err maxlength=32usize/>
            <Input value=display label=t!("auth.display_name") autocomplete="nickname" maxlength=32usize error=field("display_name")/>
            <Input value=email label=t!("auth.email") kind="email" autocomplete="email" error=field("email")/>
            <Input value=password label=t!("auth.password") kind="password" autocomplete="new-password" icon=IconName::Key required=true hint=t!("auth.password.hint") error=pass_err/>
            <Show when=invite_only>
                <Input value=invite label=t!("auth.invite") required=true hint=t!("auth.invite.hint") error=field("invite_code")/>
            </Show>
            <FormError st=st/>
            <Button submit=true block=true size=Size::Lg loading=st.busy disabled=Signal::derive(closed)>{t!("auth.register")}</Button>
            <p class="auth-alt">
                {t!("auth.have_account")} " "
                <button type="button" class="btn btn-link" on:click=move |_| st.step.set(Step::Login)>{t!("auth.login")}</button>
            </p>
        </form>
    }
}

#[component]
fn MfaStep(
    st: AuthState,
    ticket: String,
    totp: bool,
    webauthn: bool,
    recovery: bool,
) -> impl IntoView {
    let ctx = use_app();
    let code = RwSignal::new(String::new());
    let ticket = StoredValue::new(ticket);
    let passkey_pending = RwSignal::new(false);
    // A code (or recovery code) can be typed: authenticator app enabled, or
    // nothing else is available for this account.
    let codes = totp || recovery || !webauthn;
    let submit = move || {
        let c: String = code.get_untracked().split_whitespace().collect();
        if !codes || c.is_empty() || st.busy.get_untracked() {
            return;
        }
        st.busy.set(true);
        passkey_pending.set(false);
        st.error.set(None);
        let req = MfaTotpRequest {
            ticket: ticket.get_value(),
            code: c,
        };
        let http = st.http();
        leptos::task::spawn_local(async move {
            match http.mfa_totp(&req).await {
                Ok(auth) => finish(ctx, st, auth),
                Err(e) => {
                    st.busy.set(false);
                    code.set(String::new());
                    st.error.set(Some(e.user_message()));
                }
            }
        });
    };
    // Auto-submit when six digits are typed.
    Effect::new(move |_| {
        let c = code.get();
        if !recovery && c.len() == 6 && c.chars().all(|ch| ch.is_ascii_digit()) {
            submit();
        }
    });
    let subtitle = if recovery {
        t!("auth.mfa.recovery_subtitle")
    } else if webauthn && totp {
        t!("auth.mfa.passkey_or_code")
    } else if webauthn {
        t!("auth.mfa.passkey_subtitle")
    } else {
        t!("auth.mfa.subtitle")
    };
    view! {
        <form class="auth-card" on:submit=move |ev| { ev.prevent_default(); submit(); }>
            <header>
                <div class="hs-icon" style="width:56px;height:56px;border-radius:18px;display:grid;place-items:center;background:var(--accent);color:var(--text-on-accent)">
                    <Icon name=IconName::Shield class="icon-lg"/>
                </div>
                <h1>{t!("auth.mfa.title")}</h1>
                <p>{subtitle}</p>
            </header>
            {webauthn.then(|| view! {
                <Show
                    when=move || st.passkeys_here()
                    fallback=|| view! { <p class="field-hint">{t!("passkey.err.unsupported")}</p> }
                >
                    <Button
                        variant=if codes { Variant::Secondary } else { Variant::Primary }
                        block=true
                        size=Size::Lg
                        icon=IconName::Key
                        class="passkey-btn"
                        loading=Signal::derive(move || st.busy.get() && passkey_pending.get())
                        on_click=move |_| passkey_login(ctx, st, Some(ticket.get_value()), passkey_pending)
                    >
                        {t!("auth.passkey.use")}
                    </Button>
                </Show>
            })}
            {(webauthn && codes).then(|| view! { <Divider label=t!("auth.or").to_string()/> })}
            {codes.then(|| view! {
                {if recovery {
                    view! { <Input value=code label=t!("auth.mfa.recovery") autocomplete="one-time-code" autofocus=true input_class="code-input" maxlength=32usize/> }.into_any()
                } else {
                    view! { <Input value=code label=t!("auth.mfa.code") kind="text" autocomplete="one-time-code" autofocus=true input_class="code-input" maxlength=6usize/> }.into_any()
                }}
            })}
            <FormError st=st/>
            {codes.then(|| view! {
                <Button submit=true block=true size=Size::Lg loading=Signal::derive(move || st.busy.get() && !passkey_pending.get())>{t!("auth.mfa.verify")}</Button>
            })}
            <div class="row" style="justify-content:space-between">
                <button type="button" class="btn btn-link" on:click=move |_| st.step.set(Step::Login)>{t!("auth.back")}</button>
                {totp.then(|| view! {
                    <button type="button" class="btn btn-link" on:click=move |_| st.step.set(Step::Mfa { ticket: ticket.get_value(), totp, webauthn, recovery: !recovery })>
                        {if recovery { t!("auth.mfa.use_totp") } else { t!("auth.mfa.use_recovery") }}
                    </button>
                })}
            </div>
        </form>
    }
}
