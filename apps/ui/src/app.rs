//! Root component: boot, session lifecycle, appearance, global shortcuts.

use crate::components::{ContextMenuHost, LogoMark, Spinner, ToastHost};
use crate::platform;
use crate::screens::auth::AuthScreen;
use crate::screens::shell::Shell;
use crate::state::{AppCtx, ModalKind, Phase, SettingsSection};
use crate::theme::Appearance;
use leptos::prelude::*;
use miackalvin_client_core::accounts::{AccountRecord, Accounts, AuthKind};
use miackalvin_client_core::store::Slices;
use miackalvin_client_core::{Client, ClientConfig, Credentials, Http};
use std::sync::Arc;
use std::time::Duration;

const APPEARANCE_KEY: &str = "appearance";

fn cached_appearance() -> Option<Appearance> {
    platform::kv()
        .get(APPEARANCE_KEY)
        .and_then(|s| serde_json::from_str::<Appearance>(&s).ok())
        .map(|mut a| {
            a.theme = crate::theme::complete(a.theme);
            a
        })
}

/// Start a session for an account and switch to the app.
pub fn start_session(
    ctx: AppCtx,
    base: String,
    creds: Credentials,
    account: Option<AccountRecord>,
) {
    let mut cfg = ClientConfig::new(base.clone(), creds);
    // e2ee: MLS manager with IndexedDB / keychain-backed key storage.
    cfg.e2ee = crate::screens::e2ee::make_e2ee(&base);
    let client = Client::new(cfg);
    ctx.set_client(Some(client), account);
    ctx.phase.set(Phase::App);
}

/// Sign out of the active account and return to the login screen.
pub fn sign_out(ctx: AppCtx) {
    let account = ctx.account.get_untracked();
    let client = ctx.client();
    leptos::task::spawn_local(async move {
        if let Some(c) = client {
            let _ = c.logout().await;
        }
        if let Some(a) = account {
            let _ = ctx.accounts.get_value().remove(&a.id).await;
        }
        ctx.set_client(None, None);
        ctx.phase.set(Phase::Auth);
    });
}

async fn boot(ctx: AppCtx) {
    let accounts = ctx.accounts.get_value();
    if let Some(active) = accounts.active()
        && let Ok(creds) = accounts.credentials(&active.id).await
    {
        start_session(ctx, active.instance_url.clone(), creds, Some(active));
        return;
    }
    // Served web client: an existing cookie session for this instance?
    if !platform::is_desktop() {
        let http = Http::new("", Credentials::Cookie);
        if let Ok(me) = http.me().await {
            let info = http.instance().await.ok();
            let rec = AccountRecord {
                id: AccountRecord::make_id("", me.profile.user.id),
                instance_url: String::new(),
                instance_name: info.map(|i| i.name).unwrap_or_default(),
                user_id: me.profile.user.id,
                username: me.profile.user.username.clone(),
                display_name: me.profile.user.display_name.clone(),
                avatar: me.profile.user.avatar.clone(),
                auth: AuthKind::Cookie,
                last_used: miackalvin_client_core::platform::now(),
            };
            let _ = accounts.add(rec.clone(), None).await;
            start_session(ctx, String::new(), Credentials::Cookie, Some(rec));
            return;
        }
    }
    ctx.phase.set(Phase::Auth);
}

/// Debounced write of the appearance into the synced settings blob.
pub fn persist_appearance(ctx: AppCtx) {
    thread_local! {
        static GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    let generation = GEN.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    set_timeout(
        move || {
            if GEN.with(|g| g.get()) != generation {
                return;
            }
            let a = ctx.appearance.get_untracked();
            ctx.spawn("Couldn't save appearance", move |c| async move {
                c.update_settings(|s| a.write_settings(s)).await.map(|_| ())
            });
        },
        Duration::from_millis(700),
    );
}

fn install_shortcuts(ctx: AppCtx) {
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        if ctx.phase.get_untracked() != Phase::App {
            return;
        }
        let key = ev.key();
        let primary = ev.ctrl_key() || ev.meta_key();
        match key.as_str() {
            "k" | "K" if primary => {
                ev.prevent_default();
                ctx.ui.palette.update(|p| *p = !*p);
            }
            "/" if primary => {
                ev.prevent_default();
                ctx.ui.modal.set(Some(ModalKind::Shortcuts));
            }
            "," if primary => {
                ev.prevent_default();
                ctx.ui.settings.set(Some(SettingsSection::Account));
            }
            "Escape" => {
                if !ctx.ui.close_top() {
                    ctx.ack_current();
                }
            }
            "ArrowUp" | "ArrowDown" if ev.alt_key() => {
                ev.prevent_default();
                let d = if key == "ArrowUp" { -1 } else { 1 };
                ctx.step_channel(d, ev.shift_key());
            }
            "m" | "M" if primary && ev.shift_key() => {
                ev.prevent_default();
                ctx.voice.toggle_mute(&ctx);
            }
            "d" | "D" if primary && ev.shift_key() => {
                ev.prevent_default();
                ctx.voice.toggle_deaf(&ctx);
            }
            _ => {}
        }
    });
    on_cleanup(move || handle.remove());
}

/// Tooltips for every `[data-tooltip]` element, drawn in one fixed-position
/// layer on `<body>` so no scroll container or `overflow: hidden` ancestor can
/// clip them, and kept inside the viewport. The label is set as text, never
/// HTML.
fn install_tooltip_placement() {
    use wasm_bindgen::JsCast;
    const GAP: f64 = 8.0;
    fn layer() -> Option<web_sys::HtmlElement> {
        let doc = platform::window()?.document()?;
        if let Some(el) = doc.get_element_by_id("tooltip-layer") {
            return el.dyn_into().ok();
        }
        let el: web_sys::HtmlElement = doc.create_element("div").ok()?.dyn_into().ok()?;
        el.set_id("tooltip-layer");
        el.set_class_name("tooltip-layer");
        let _ = el.set_attribute("role", "tooltip");
        let _ = el.set_attribute("aria-hidden", "true");
        doc.body()?.append_child(&el).ok()?;
        Some(el)
    }
    fn hide() {
        if let Some(l) = layer() {
            let _ = l.class_list().remove_1("show");
        }
    }
    fn show(target: Option<web_sys::EventTarget>) {
        let Some(el) = target
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|e| e.closest("[data-tooltip]").ok().flatten())
        else {
            return;
        };
        let label = el.get_attribute("data-tooltip").unwrap_or_default();
        let (Some(l), Some(w)) = (layer(), platform::window()) else {
            return;
        };
        // no tooltips while dragging servers around the rail
        if platform::document()
            .and_then(|d| d.body())
            .is_some_and(|b| b.class_list().contains("rail-dragging"))
        {
            return;
        }
        if label.trim().is_empty() {
            hide();
            return;
        }
        let vw = w
            .inner_width()
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(1024.0);
        let vh = w
            .inner_height()
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(768.0);
        l.set_text_content(Some(&label));
        let pos = el.get_attribute("data-tooltip-pos").unwrap_or_default();
        let _ = l.class_list().toggle_with_force("instant", pos == "right");
        let r = el.get_bounding_client_rect();
        let t = l.get_bounding_client_rect();
        let (tw, th) = (t.width(), t.height());
        let (mut x, mut y) = match pos.as_str() {
            "right" => (r.right() + 12.0, r.top() + r.height() / 2.0 - th / 2.0),
            "bottom" => (r.left() + r.width() / 2.0 - tw / 2.0, r.bottom() + GAP),
            _ => {
                let above = r.top() - th - GAP;
                let y = if above < GAP { r.bottom() + GAP } else { above };
                (r.left() + r.width() / 2.0 - tw / 2.0, y)
            }
        };
        x = x.clamp(GAP, (vw - tw - GAP).max(GAP));
        y = y.clamp(GAP, (vh - th - GAP).max(GAP));
        let st = l.style();
        let _ = st.set_property("left", &format!("{x:.0}px"));
        let _ = st.set_property("top", &format!("{y:.0}px"));
        let _ = l.class_list().add_1("show");
    }
    fn leaving(ev: &web_sys::Event, related: Option<web_sys::EventTarget>) -> bool {
        let from = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|e| e.closest("[data-tooltip]").ok().flatten());
        let Some(from) = from else { return false };
        let to = related.and_then(|t| t.dyn_into::<web_sys::Node>().ok());
        !to.is_some_and(|n| from.contains(Some(&n)))
    }
    // Touch has no hover: a tap would leave the tooltip stuck on screen.
    let over = window_event_listener(leptos::ev::pointerover, |ev| {
        if ev.pointer_type() == "mouse" || ev.pointer_type() == "pen" {
            show(ev.target())
        }
    });
    let out = window_event_listener(leptos::ev::pointerout, |ev| {
        if leaving(&ev, ev.related_target()) {
            hide()
        }
    });
    // Keyboard focus only (a tap also focuses the button it hits).
    let focus = window_event_listener(leptos::ev::focusin, |ev| {
        let keyboard = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|e| e.matches(":focus-visible").unwrap_or(false));
        if keyboard {
            show(ev.target())
        }
    });
    let blur = window_event_listener(leptos::ev::focusout, |_| hide());
    let down = window_event_listener(leptos::ev::pointerdown, |_| hide());
    let keys = window_event_listener(leptos::ev::keydown, |ev| {
        if ev.key() == "Escape" {
            hide()
        }
    });
    // Scrolling moves the anchor; just hide (capture phase sees every
    // scroller). Lives as long as the app root, so the closure is leaked.
    if let Some(w) = platform::window() {
        let cb = wasm_bindgen::closure::Closure::<dyn Fn()>::new(hide);
        let opts = web_sys::AddEventListenerOptions::new();
        opts.set_capture(true);
        opts.set_passive(true);
        let _ = w.add_event_listener_with_callback_and_add_event_listener_options(
            "scroll",
            cb.as_ref().unchecked_ref(),
            &opts,
        );
        cb.forget();
    }
    on_cleanup(move || {
        over.remove();
        out.remove();
        focus.remove();
        blur.remove();
        down.remove();
        keys.remove();
    });
}

fn install_desktop_bridge(ctx: AppCtx) {
    if !platform::is_desktop() {
        return;
    }
    platform::on_desktop_event("tray-action", move |v| match v.as_str() {
        Some("toggle-mute") => ctx.voice.toggle_mute(&ctx),
        Some("toggle-deafen") => ctx.voice.toggle_deaf(&ctx),
        _ => {}
    });
    platform::on_desktop_event("ptt", move |v| {
        ctx.voice.set_ptt(v.as_bool().unwrap_or(false))
    });
    let open_invite = move |v: serde_json::Value| {
        if let Some(code) = v
            .as_str()
            .and_then(|u| u.strip_prefix("miackalvin://invite/"))
            .map(|c| c.trim_matches('/').to_string())
            .filter(|c| !c.is_empty())
        {
            ctx.ui.modal.set(Some(ModalKind::JoinGuild(Some(code))));
        }
    };
    platform::on_desktop_event("deep-link", open_invite);
    // The link the app was launched with arrived before this listener existed.
    platform::desktop_call("deep_link_take", move |links| {
        for link in links.as_array().into_iter().flatten() {
            open_invite(link.clone());
        }
    });
    // Linux without a Secret Service: tokens only last until a reboot.
    platform::desktop_call("keychain_status", move |status| {
        const SEEN: &str = "keychain_warning_seen";
        if let Some(text) = status.get("warning").and_then(|w| w.as_str())
            && platform::kv().get(SEEN).is_none()
        {
            platform::kv().set(SEEN, "1");
            ctx.toaster
                .warning("You'll be signed out when the computer restarts", text);
        }
    });
}

#[component]
pub fn App() -> impl IntoView {
    // e2ee: a `#unlock=…` link from the user's own email (new device setup)
    crate::screens::e2ee::capture_unlock_link();
    let accounts = Arc::new(Accounts::load(platform::kv(), platform::secrets()));
    let appearance = cached_appearance().unwrap_or_else(|| {
        Appearance::first_run(
            platform::prefers_light(),
            platform::prefers_reduced_motion(),
        )
    });
    let ctx = AppCtx::new(accounts, appearance);
    provide_context(ctx);

    // Theme + appearance → <html>, cached for instant boot.
    Effect::new(move |_| {
        let a = ctx.appearance.get();
        platform::apply_root(&a.root_style(), &a.root_attrs());
        if let Ok(s) = serde_json::to_string(&a) {
            platform::kv().set(APPEARANCE_KEY, &s);
        }
    });

    // Adopt synced appearance from the server (READY / other devices).
    Effect::new(move |_| {
        let ready = ctx.store(Slices::ME, |s| s.is_ready());
        if !ready {
            return;
        }
        match ctx.store(Slices::SETTINGS, |s| {
            Appearance::from_settings(s.settings())
        }) {
            Some(remote) => {
                if remote != ctx.appearance.get_untracked() {
                    ctx.appearance.set(remote);
                }
            }
            // First sign-in on this account: upload the local choice.
            None => persist_appearance(ctx),
        }
    });

    // Restore the last view once per session.
    let restored = RwSignal::new(false);
    Effect::new(move |_| {
        let ready = ctx.store(Slices::ME | Slices::GUILDS, |s| s.is_ready());
        ctx.client.track();
        if !ready {
            restored.set(false);
            return;
        }
        if !restored.get_untracked() {
            restored.set(true);
            ctx.restore_view();
            // keep the account card fresh
            if let (Some(a), Some(me)) =
                (ctx.account.get_untracked(), ctx.peek(|s| s.me().cloned()))
            {
                ctx.accounts
                    .get_value()
                    .update_profile(&a.id, &me.profile.user);
            }
        }
    });

    ctx.badge_effect();
    ctx.voice.install(ctx);
    install_shortcuts(ctx);
    install_tooltip_placement();
    install_desktop_bridge(ctx);
    // desktop auto-updates (no-op in the browser)
    crate::screens::update::install();
    // community: state, navigation effects, links in the address bar
    crate::screens::community::install(ctx);

    // Coarse clock: typing expiry, relative times.
    let tick = set_interval_with_handle(
        move || {
            ctx.clock.update(|n| *n += 1);
            if let Some(c) = ctx.client() {
                c.store()
                    .mutate(|s| s.prune_typing(miackalvin_client_core::platform::now()));
            }
        },
        Duration::from_secs(3),
    );
    on_cleanup(move || {
        if let Ok(h) = tick {
            h.clear();
        }
    });

    leptos::task::spawn_local(boot(ctx));

    view! {
        {move || match ctx.phase.get() {
            Phase::Boot => view! { <BootSplash/> }.into_any(),
            Phase::Auth => view! { <AuthScreen/> }.into_any(),
            Phase::App => view! { <Shell/> }.into_any(),
        }}
        // Browser half of desktop sign-in (`/desktop-login?request=…`).
        {move || (ctx.phase.get() == Phase::App)
            .then(crate::screens::desktop_login::requested)
            .flatten()
            .map(|r| view! { <crate::screens::desktop_login::ApprovePage request_id=r/> })}
        <ToastHost toaster=ctx.toaster/>
        <crate::screens::update::UpdatePill/>
        <ContextMenuHost state=ctx.ui.context_menu/>
    }
}

#[component]
fn BootSplash() -> impl IntoView {
    view! {
        <div class="boot-splash" role="status" aria-label=crate::t!("app.loading")>
            <div class="col" style="align-items:center;gap:18px">
                <LogoMark size=64/>
                <Spinner/>
            </div>
        </div>
    }
}
