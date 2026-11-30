//! Bridge to the Tauri 2 desktop shell (wasm only).
//!
//! The shell runs with `withGlobalTauri = false`, so we talk to
//! `window.__TAURI_INTERNALS__` directly:
//! * `invoke(cmd, args)` → Promise
//! * events: `transformCallback(fn)` + `invoke("plugin:event|listen", …)`
//!
//! Commands provided by `apps/desktop`: `secret_get {key}`, `secret_set {key,
//! value}`, `secret_delete {key}`, `keychain_status` (→ `{backend, persistent,
//! warning?}`; `warning` is set when tokens won't survive a reboot), `set_ptt_shortcut {accelerator}`,
//! `open_external {url}`, `set_tray_status {unread, mentions}`,
//! `deep_link_take` (→ deep links received before the UI listened).
//! Events: `ptt` (bool), `tray-action` ("toggle-mute" | "toggle-deafen"),
//! `deep-link` ("miackalvin://invite/<code>").

use crate::error::{ClientError, Result};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

fn internals() -> Option<JsValue> {
    let w = web_sys::window()?;
    let v = js_sys::Reflect::get(&w, &JsValue::from_str("__TAURI_INTERNALS__")).ok()?;
    (!v.is_undefined() && !v.is_null()).then_some(v)
}

/// Running inside the desktop shell?
pub fn is_tauri() -> bool {
    internals().is_some()
}

fn err(e: JsValue) -> ClientError {
    ClientError::State(
        e.as_string()
            .or_else(|| js_sys::JSON::stringify(&e).ok().and_then(|s| s.as_string()))
            .unwrap_or_else(|| "tauri call failed".into()),
    )
}

fn to_js(v: &serde_json::Value) -> Result<JsValue> {
    let s = serde_json::to_string(v).map_err(|e| ClientError::Encode(e.to_string()))?;
    js_sys::JSON::parse(&s).map_err(err)
}

fn from_js(v: JsValue) -> Result<serde_json::Value> {
    if v.is_undefined() || v.is_null() {
        return Ok(serde_json::Value::Null);
    }
    let s = js_sys::JSON::stringify(&v)
        .map_err(err)?
        .as_string()
        .unwrap_or_default();
    serde_json::from_str(&s).map_err(|e| ClientError::Decode(e.to_string()))
}

/// Invoke a Tauri command.
pub async fn invoke(cmd: &str, args: &serde_json::Value) -> Result<serde_json::Value> {
    let tauri = internals().ok_or_else(|| ClientError::State("not running in Tauri".into()))?;
    let f: js_sys::Function = js_sys::Reflect::get(&tauri, &JsValue::from_str("invoke"))
        .map_err(err)?
        .dyn_into()
        .map_err(err)?;
    let ret = f
        .call2(&tauri, &JsValue::from_str(cmd), &to_js(args)?)
        .map_err(err)?;
    let promise: js_sys::Promise = ret.dyn_into().map_err(err)?;
    from_js(JsFuture::from(promise).await.map_err(err)?)
}

/// Listen to a shell event for the lifetime of the page. The handler gets
/// the event's `payload`.
pub fn listen_forever(event: &str, mut handler: impl FnMut(serde_json::Value) + 'static) -> bool {
    let Some(tauri) = internals() else {
        return false;
    };
    let cb = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
        let payload = js_sys::Reflect::get(&ev, &JsValue::from_str("payload"))
            .ok()
            .and_then(|p| from_js(p).ok())
            .unwrap_or(serde_json::Value::Null);
        handler(payload);
    });
    let Ok(transform) = js_sys::Reflect::get(&tauri, &JsValue::from_str("transformCallback"))
        .and_then(|f| f.dyn_into::<js_sys::Function>())
    else {
        return false;
    };
    let Ok(id) = transform.call2(&tauri, cb.as_ref(), &JsValue::FALSE) else {
        return false;
    };
    cb.forget();
    let id = id.as_f64().unwrap_or_default();
    let event = event.to_string();
    wasm_bindgen_futures::spawn_local(async move {
        let args = serde_json::json!({
            "event": event,
            "target": { "kind": "Any" },
            "handler": id,
        });
        if let Err(e) = invoke("plugin:event|listen", &args).await {
            tracing::warn!(%e, "tauri listen failed");
        }
    });
    true
}
