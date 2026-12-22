//! End-to-end encryption UI: settings (devices, security key, recovery),
//! user verification (safety numbers + QR), trust shields, key-change
//! notices, per-conversation status and encrypted attachments.
//!
//! The MLS work happens in `miackalvin_client_core::e2ee::E2eeManager`; this
//! module only renders its [`E2eeView`] (store slice `Slices::E2EE`) and
//! calls its methods. Other screens mount these pieces through small hooks:
//! `EncryptionSettings` (privacy settings), `E2eeOverlays` (overlay host),
//! `VerifyButton` (profile card), `E2eeHeaderBadge` / `E2eeChannelBanner`
//! (chat view), `E2eeAttachments` (message body), `DmShield` / `MemberShield`
//! (sidebar / member list) and `E2eeToggle` (create dialogs).

mod attachments;
mod settings;
mod setup;
mod unlock_link;
mod verify;
mod widgets;

pub use attachments::E2eeAttachments;
pub use settings::EncryptionSettings;
pub use setup::{DeviceSetupBanner, open_device_setup};
pub use unlock_link::capture as capture_unlock_link;
pub use verify::VerifyModal;
pub use widgets::{
    DmShield, E2eeChannelBanner, E2eeHeaderBadge, E2eeShield, E2eeToggle, MemberShield,
    VerifyButton,
};

use crate::state::AppCtx;
use leptos::prelude::*;
use miackalvin_client_core::e2ee::{CryptoStore, E2ee, E2eeConfig, E2eeManager, E2eeView};
use miackalvin_client_core::store::Slices;
use miackalvin_proto::UserId;
use std::sync::Arc;

/// The E2EE implementation for a new session. Keys are namespaced by
/// instance so several accounts / instances can share one browser profile.
pub fn make_e2ee(base_url: &str) -> Arc<dyn E2ee> {
    let namespace = if base_url.is_empty() {
        crate::platform::origin()
    } else {
        base_url.to_string()
    };
    let cfg = E2eeConfig {
        device_name: device_name(),
        ..Default::default()
    };
    Arc::new(E2eeManager::new(crypto_store(&namespace), cfg))
}

fn crypto_store(namespace: &str) -> Arc<dyn CryptoStore> {
    #[cfg(target_arch = "wasm32")]
    {
        Arc::new(miackalvin_client_core::e2ee::web::IndexedDbCryptoStore::for_platform(namespace))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = namespace;
        Arc::new(miackalvin_client_core::e2ee::MemoryCryptoStore::new())
    }
}

/// "Firefox on Linux", "Desktop app on macOS", …
fn device_name() -> String {
    let ua = crate::platform::window()
        .and_then(|w| w.navigator().user_agent().ok())
        .unwrap_or_default();
    let os = if ua.contains("Android") {
        "Android"
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        "iOS"
    } else if ua.contains("Mac OS") {
        "macOS"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Linux") {
        "Linux"
    } else {
        "unknown OS"
    };
    let app = if crate::platform::is_desktop() {
        "Desktop app"
    } else if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("Firefox/") {
        "Firefox"
    } else if ua.contains("Chrome/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else {
        "Browser"
    };
    format!("{app} on {os}")
}

/// The session's E2EE manager.
pub fn manager(ctx: &AppCtx) -> Option<E2eeManager> {
    ctx.client().and_then(|c| E2eeManager::of(c.e2ee()))
}

/// Reactive snapshot of the E2EE state.
pub fn view(ctx: &AppCtx) -> E2eeView {
    ctx.store(Slices::E2EE, |s| s.e2ee().clone())
}

thread_local! {
    // Owner-independent: an arena `RwSignal` created here belonged to the
    // first shell and was disposed on sign-out, so signing in again in the
    // same page panicked when the overlay host read it.
    static VERIFY: ArcRwSignal<Option<UserId>> = ArcRwSignal::new(None);
}

/// A handle owned by the calling component, sharing the global state.
fn verify_target() -> RwSignal<Option<UserId>> {
    VERIFY.with(|v| RwSignal::from(v.clone()))
}

/// Open the verification dialog for `user`.
pub fn open_verify(ctx: &AppCtx, user: UserId) {
    ctx.ui.popout.set(None);
    ctx.ui.modal.set(None);
    verify_target().set(Some(user));
}

/// Mounted once in the overlay host.
#[component]
pub fn E2eeOverlays() -> impl IntoView {
    let target = verify_target();
    let close = Callback::new(move |_| target.set(None));
    // Escape closes the dialog even when focus left it (e.g. the button that
    // was clicked re-rendered). Capture phase on `window` runs before the
    // global shortcut handler, so only this dialog closes.
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        use wasm_bindgen::closure::Closure;
        let cb =
            Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |ev: web_sys::KeyboardEvent| {
                if ev.key() == "Escape" && target.get_untracked().is_some() {
                    ev.stop_propagation();
                    target.set(None);
                }
            });
        if let Some(w) = crate::platform::window() {
            let _ = w.add_event_listener_with_callback_and_bool(
                "keydown",
                cb.as_ref().unchecked_ref(),
                true,
            );
            // The JS closure must outlive the listener; arena-held, removed on unmount.
            let held = StoredValue::new_local(Some(cb));
            on_cleanup(move || {
                if let Some(Some(cb)) = held.try_update_value(|v| v.take())
                    && let Some(w) = crate::platform::window()
                {
                    let _ = w.remove_event_listener_with_callback_and_bool(
                        "keydown",
                        cb.as_ref().unchecked_ref(),
                        true,
                    );
                }
            });
        }
    }
    view! {
        {move || target.get().map(|u| view! { <VerifyModal user=u on_close=close/> })}
        <setup::DeviceSetupOverlay/>
    }
}

/// Open the user's mail app with an unlock link for `key` (see `unlock_link`).
fn email_unlock_link(ctx: &AppCtx, key: &str) {
    let base = ctx
        .client()
        .map(|c| c.http().base_url().to_string())
        .filter(|b| b.starts_with("http"))
        .unwrap_or_else(crate::platform::origin);
    let to = ctx.peek(|s| s.me().and_then(|u| u.email.clone()));
    unlock_link::send(to.as_deref(), &base, key);
}

/// Display name for notices / dialogs.
fn name_of(ctx: &AppCtx, user: UserId) -> String {
    ctx.peek(|s| s.user(user).map(|u| u.shown_name().to_string()))
        .unwrap_or_else(|| "Someone".into())
}

/// `"1234 5678 …"` fingerprints read better in groups that wrap.
fn fingerprint_view(fp: &str) -> impl IntoView + use<> {
    let groups: Vec<String> = fp.split(' ').map(str::to_string).collect();
    view! {
        <code class="e2ee-fp" aria-label=fp.to_string()>
            {groups.into_iter().map(|g| view! { <span>{g}</span> }).collect_view()}
        </code>
    }
}
