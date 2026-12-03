//! Browser / desktop-shell helpers. Everything here touches the DOM and only
//! runs in a browser or the Tauri webview; it compiles natively so that
//! `cargo test` can exercise the pure modules.

use miackalvin_client_core::storage::{KeyValueStore, MemorySecrets, NoSecrets, SecretStore};
use std::sync::Arc;
use wasm_bindgen::JsCast;

pub fn window() -> Option<web_sys::Window> {
    web_sys::window()
}

pub fn document() -> Option<web_sys::Document> {
    window()?.document()
}

fn media_matches(q: &str) -> bool {
    window()
        .and_then(|w| w.match_media(q).ok().flatten())
        .is_some_and(|m| m.matches())
}

pub fn prefers_light() -> bool {
    media_matches("(prefers-color-scheme: light)")
}

/// Touch-first device (phone / tablet): no hover, coarse pointer.
pub fn is_touch() -> bool {
    media_matches("(hover: none) and (pointer: coarse)")
}

/// Phone-sized layout (matches the CSS breakpoint for the drawer).
pub fn is_narrow() -> bool {
    media_matches("(max-width: 760px)")
}

pub fn prefers_reduced_motion() -> bool {
    media_matches("(prefers-reduced-motion: reduce)")
}

/// Running inside the Tauri desktop shell?
pub fn is_desktop() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        miackalvin_client_core::tauri::is_tauri()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Non-secret preferences (localStorage on the web).
pub fn kv() -> Arc<dyn KeyValueStore> {
    #[cfg(target_arch = "wasm32")]
    {
        Arc::new(miackalvin_client_core::storage::LocalStorageKv::new("mk."))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Arc::new(miackalvin_client_core::storage::MemoryKv::new())
    }
}

/// Token storage: OS keychain on desktop. The web client authenticates its
/// own instance with the HttpOnly cookie; tokens for *other* instances are
/// kept in memory only (never in localStorage).
pub fn secrets() -> Arc<dyn SecretStore> {
    #[cfg(target_arch = "wasm32")]
    {
        if is_desktop() {
            return Arc::new(miackalvin_client_core::storage::TauriSecrets);
        }
    }
    let _ = NoSecrets;
    Arc::new(MemorySecrets::new())
}

/// Origin the web client was served from.
pub fn origin() -> String {
    window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_default()
}

pub fn set_title(title: &str) {
    if let Some(d) = document() {
        d.set_title(title);
    }
}

/// Apply theme variables and data attributes to `<html>`.
pub fn apply_root(style: &str, attrs: &[(&'static str, String)]) {
    let Some(root) = document().and_then(|d| d.document_element()) else {
        return;
    };
    let _ = root.set_attribute("style", style);
    for (k, v) in attrs {
        let _ = root.set_attribute(k, v);
    }
}

pub fn copy_to_clipboard(text: &str) {
    if let Some(w) = window() {
        let _ = w.navigator().clipboard().write_text(text);
    }
}

/// Offer `content` as a file download.
pub fn download_text(filename: &str, content: &str, mime: &str) {
    let Some(doc) = document() else { return };
    let parts = js_sys::Array::of1(&wasm_bindgen::JsValue::from_str(content));
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type(mime);
    let Ok(blob) = web_sys::Blob::new_with_str_sequence_and_options(&parts, &bag) else {
        return;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return;
    };
    if let Ok(a) = doc.create_element("a")
        && let Ok(a) = a.dyn_into::<web_sys::HtmlAnchorElement>()
    {
        a.set_href(&url);
        a.set_download(filename);
        a.click();
    }
    let _ = web_sys::Url::revoke_object_url(&url);
}

/// Open an outbound link: via the shell on desktop (never inside the
/// webview), in a new tab without opener on the web.
pub fn open_external(url: &str) {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("mailto:"))
    {
        return;
    }
    #[cfg(target_arch = "wasm32")]
    if is_desktop() {
        let url = url.to_string();
        wasm_bindgen_futures::spawn_local(async move {
            let _ = miackalvin_client_core::tauri::invoke(
                "open_external",
                &serde_json::json!({ "url": url }),
            )
            .await;
        });
        return;
    }
    if let Some(w) = window() {
        let _ = w.open_with_url_and_target_and_features(url, "_blank", "noopener,noreferrer");
    }
}

/// Update the desktop tray badge.
pub fn set_tray_status(unread: bool, mentions: u32) {
    #[cfg(target_arch = "wasm32")]
    if is_desktop() {
        wasm_bindgen_futures::spawn_local(async move {
            let _ = miackalvin_client_core::tauri::invoke(
                "set_tray_status",
                &serde_json::json!({ "unread": unread, "mentions": mentions }),
            )
            .await;
        });
    }
    let _ = (unread, mentions);
}

/// Register the push-to-talk global shortcut (desktop only).
pub fn set_ptt_shortcut(accelerator: Option<String>) {
    #[cfg(target_arch = "wasm32")]
    if is_desktop() {
        wasm_bindgen_futures::spawn_local(async move {
            let _ = miackalvin_client_core::tauri::invoke(
                "set_ptt_shortcut",
                &serde_json::json!({ "accelerator": accelerator }),
            )
            .await;
        });
    }
    let _ = accelerator;
}

/// Call an argument-less desktop-shell command and hand its result to `f`
/// (desktop only; errors are ignored).
pub fn desktop_call(cmd: &'static str, f: impl FnOnce(serde_json::Value) + 'static) {
    #[cfg(target_arch = "wasm32")]
    if is_desktop() {
        wasm_bindgen_futures::spawn_local(async move {
            if let Ok(v) = miackalvin_client_core::tauri::invoke(cmd, &serde_json::json!({})).await
            {
                f(v);
            }
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (cmd, f);
}

/// Call a desktop-shell command with arguments; `done` gets the result
/// (outside the desktop app: an error). Calls are sent in the order they
/// are made.
pub fn desktop_invoke(
    cmd: &'static str,
    args: serde_json::Value,
    done: impl FnOnce(Result<serde_json::Value, String>) + 'static,
) {
    #[cfg(target_arch = "wasm32")]
    if is_desktop() {
        wasm_bindgen_futures::spawn_local(async move {
            let res = miackalvin_client_core::tauri::invoke(cmd, &args)
                .await
                .map_err(|e| e.to_string());
            done(res);
        });
        return;
    }
    let _ = (cmd, args);
    done(Err("not running in the desktop app".into()));
}

/// Does this browser / webview implement WebRTC (`RTCPeerConnection`)?
/// Some WebKitGTK builds don't (see `logic::voice_engine`).
pub fn has_webrtc() -> bool {
    window().is_some_and(|w| {
        js_sys::Reflect::get(&w, &wasm_bindgen::JsValue::from_str("RTCPeerConnection"))
            .is_ok_and(|v| v.is_function())
    })
}

/// Subscribe to a desktop-shell event for the page lifetime.
pub fn on_desktop_event(event: &str, f: impl FnMut(serde_json::Value) + 'static) {
    #[cfg(target_arch = "wasm32")]
    {
        miackalvin_client_core::tauri::listen_forever(event, f);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (event, f);
    }
}

/// Is the platform "mac-like" (⌘ instead of Ctrl)?
pub fn is_mac() -> bool {
    window()
        .and_then(|w| w.navigator().platform().ok())
        .is_some_and(|p| p.to_lowercase().contains("mac"))
}

/// Read a picked file into memory.
pub async fn read_file_text(file: &web_sys::File) -> Option<String> {
    let promise = file.text();
    wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .ok()
        .and_then(|v| v.as_string())
}

/// Object URL for previews of local files (revoke when done).
pub fn object_url(blob: &web_sys::Blob) -> Option<String> {
    web_sys::Url::create_object_url_with_blob(blob).ok()
}

pub fn revoke_object_url(url: &str) {
    let _ = web_sys::Url::revoke_object_url(url);
}

/// GET a URL and return its body (same-origin credentials).
pub async fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    let w = window()?;
    let resp: web_sys::Response = wasm_bindgen_futures::JsFuture::from(w.fetch_with_str(url))
        .await
        .ok()?
        .dyn_into()
        .ok()?;
    if !resp.ok() {
        return None;
    }
    let buf = wasm_bindgen_futures::JsFuture::from(resp.array_buffer().ok()?)
        .await
        .ok()?;
    Some(js_sys::Uint8Array::new(&buf).to_vec())
}

/// Current local time as a naive datetime.
pub fn local_now() -> chrono::NaiveDateTime {
    crate::logic::dates::local(miackalvin_client_core::platform::now())
}
