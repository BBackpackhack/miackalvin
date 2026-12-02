//! Desktop sign-in through the system browser (for passkeys, which can't run
//! in the app's own webview because it isn't on the instance's origin).
//!
//! * Desktop ([`start`]): PKCE pair → `POST /auth/desktop/start` → open the
//!   returned page in the system browser and show the user code → wait for the
//!   `miackalvin://auth?…` deep link → `POST /auth/desktop/exchange`.
//! * Browser ([`ApprovePage`], shown at `/desktop-login?request=…` once signed
//!   in): the user types the code the app shows → approve → hand the one-time
//!   code back to the app through the deep link.

use crate::components::*;
use crate::platform;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::http::{Credentials, Http};
use miackalvin_proto::rest::*;
use std::cell::RefCell;

type Done = Box<dyn FnOnce(Result<AuthResponse, String>)>;

struct Pending {
    request_id: String,
    verifier: String,
    base: String,
    done: Done,
}

thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
    static LISTENING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Query parameters of a `miackalvin://auth?…` link (already validated and
/// normalised by the desktop shell).
fn auth_link(link: &str) -> Option<(String, String)> {
    let q = link.strip_prefix("miackalvin://auth?")?;
    let mut request = None;
    let mut code = None;
    for kv in q.split('&') {
        match kv.split_once('=') {
            Some(("request", v)) => request = Some(v.to_string()),
            Some(("code", v)) => code = Some(v.to_string()),
            _ => {}
        }
    }
    Some((request?, code?))
}

fn on_link(v: serde_json::Value) {
    let Some((request, code)) = v.as_str().and_then(auth_link) else {
        return;
    };
    let Some(p) = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        if p.as_ref().is_some_and(|x| x.request_id == request) {
            p.take()
        } else {
            None
        }
    }) else {
        return;
    };
    leptos::task::spawn_local(async move {
        let http = Http::new(p.base, Credentials::None);
        let res = http
            .desktop_login_exchange(&DesktopLoginExchange {
                request_id: request,
                code,
                code_verifier: p.verifier,
            })
            .await
            .map_err(|e| e.user_message());
        (p.done)(res);
    });
}

/// Desktop: begin signing in through the browser. Returns the user code to
/// display; `done` runs when the browser hands the sign-in back.
pub async fn start(base: String, device_name: String, done: Done) -> Result<String, String> {
    if !LISTENING.with(|l| l.replace(true)) {
        platform::on_desktop_event("deep-link", on_link);
    }
    let (verifier, challenge) = miackalvin_client_core::pkce::pair();
    let http = Http::new(base.clone(), Credentials::None);
    let started = http
        .desktop_login_start(&DesktopLoginStart {
            code_challenge: challenge,
            device_name,
        })
        .await
        .map_err(|e| e.user_message())?;
    PENDING.with(|p| {
        *p.borrow_mut() = Some(Pending {
            request_id: started.request_id.clone(),
            verifier,
            base,
            done,
        })
    });
    platform::open_external(&started.url);
    Ok(started.user_code)
}

/// Forget a pending browser sign-in (user cancelled).
pub fn cancel() {
    PENDING.with(|p| p.borrow_mut().take());
}

/// `request` query parameter when the page is `/desktop-login?request=…`.
pub fn requested() -> Option<String> {
    let loc = platform::window()?.location();
    if loc.pathname().ok()?.trim_end_matches('/') != "/desktop-login" {
        return None;
    }
    let search = loc.search().ok()?;
    search
        .trim_start_matches('?')
        .split('&')
        .find_map(|kv| kv.strip_prefix("request="))
        .filter(|r| {
            !r.is_empty()
                && r.len() <= 64
                && r.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .map(str::to_string)
}

fn leave_page() {
    if let Some(h) = platform::window().and_then(|w| w.history().ok()) {
        let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some("/"));
    }
}

/// Browser: approve a desktop sign-in request (signed in on the instance).
#[component]
pub fn ApprovePage(request_id: String) -> impl IntoView {
    let ctx = use_app();
    let code = RwSignal::new(String::new());
    let info = RwSignal::new(None::<DesktopLoginInfo>);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let done = RwSignal::new(false);
    let open = RwSignal::new(true);
    let rid = StoredValue::new(request_id);
    if let Some(client) = ctx.client() {
        let http = client.http().clone();
        let r = rid.get_value();
        leptos::task::spawn_local(async move {
            match http.desktop_login_info(&r).await {
                Ok(i) => info.set(Some(i)),
                Err(e) => error.set(Some(e.user_message())),
            }
        });
    }
    let approve = move || {
        if busy.get_untracked() {
            return;
        }
        let Some(client) = ctx.client() else { return };
        busy.set(true);
        error.set(None);
        let http = client.http().clone();
        let req = DesktopLoginApprove {
            user_code: code.get_untracked(),
        };
        let r = rid.get_value();
        leptos::task::spawn_local(async move {
            match http.desktop_login_approve(&r, &req).await {
                Ok(ok) => {
                    done.set(true);
                    busy.set(false);
                    if let Some(w) = platform::window() {
                        let _ = w.location().set_href(&ok.redirect);
                    }
                }
                Err(e) => {
                    busy.set(false);
                    error.set(Some(e.user_message()));
                }
            }
        });
    };
    let close = move || {
        open.set(false);
        leave_page();
    };
    view! {
        <Show when=move || open.get()>
            <Modal title=t!("dl.title").to_string() on_close=Callback::new(move |_| close())>
                <div class="desktop-login">
                    <Show when=move || !done.get() fallback=move || view! {
                        <p>{t!("dl.done")}</p>
                        <div class="row-end"><Button on_click=move |_| close()>{t!("common.close")}</Button></div>
                    }>
                        <p>{move || info.get().map(|i| t!("dl.body", device = i.device_name)).unwrap_or_default()}</p>
                        <p class="muted">{t!("dl.warning")}</p>
                        <form on:submit=move |ev| { ev.prevent_default(); approve(); }>
                            <Input value=code label=t!("dl.code") autocomplete="one-time-code" required=true autofocus=true/>
                            {move || error.get().map(|e| view! { <p class="form-error" role="alert">{e}</p> })}
                            <div class="row-end">
                                <Button variant=Variant::Ghost on_click=move |_| close()>{t!("common.cancel")}</Button>
                                <Button submit=true loading=Signal::derive(move || busy.get())>{t!("dl.approve")}</Button>
                            </div>
                        </form>
                    </Show>
                </div>
            </Modal>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_auth_links() {
        assert_eq!(
            super::auth_link("miackalvin://auth?request=abc&code=xyz&instance=https%3A%2F%2Fh.com"),
            Some(("abc".into(), "xyz".into()))
        );
        assert_eq!(super::auth_link("miackalvin://invite/abc"), None);
        assert_eq!(super::auth_link("miackalvin://auth?request=abc"), None);
    }
}
