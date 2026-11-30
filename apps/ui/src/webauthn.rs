//! Browser side of passkeys: `navigator.credentials.create()` / `.get()`.
//!
//! Options arrive as `webauthn-rs` JSON; binary members (see
//! [`crate::logic::webauthn::is_binary`]) are turned into `Uint8Array`s, the
//! resulting credential is read back with `Reflect` and encoded as the JSON
//! the server expects. No script is injected anywhere (strict CSP).

use crate::logic::webauthn::{
    Assertion, Attestation, Ceremony, PasskeyError, assertion_json, attestation_json, from_b64url,
    is_binary, prepare_options,
};
use js_sys::{Array, Object, Reflect, Uint8Array};
use serde_json::Value;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

/// WebAuthn exists in this browser and the page is a secure context.
pub fn supported() -> bool {
    let Some(w) = crate::platform::window() else {
        return false;
    };
    w.is_secure_context()
        && Reflect::has(&w, &"PublicKeyCredential".into()).unwrap_or(false)
        && Reflect::get(&w.navigator(), &"credentials".into())
            .is_ok_and(|c| !c.is_undefined() && !c.is_null())
}

/// Passkeys for the instance at `base` can be used from this page: the
/// relying party is the instance's domain, so the page must be served by
/// the instance itself (`base` empty = same origin). A desktop webview or a
/// browser tab on another origin can't use them.
pub fn available_for(base: &str) -> bool {
    supported() && (base.is_empty() || base.trim_end_matches('/') == crate::platform::origin())
}

fn dom_error(e: JsValue) -> PasskeyError {
    let get = |k: &str| {
        Reflect::get(&e, &k.into())
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default()
    };
    let name = get("name");
    if name.is_empty() {
        return PasskeyError::Other(e.as_string().unwrap_or_else(|| "unknown error".into()));
    }
    PasskeyError::from_dom(&name, &get("message"))
}

fn to_js(c: Ceremony, v: &Value, path: &mut Vec<String>) -> Result<JsValue, PasskeyError> {
    Ok(match v {
        Value::Null => JsValue::UNDEFINED,
        Value::Bool(b) => JsValue::from_bool(*b),
        Value::Number(n) => JsValue::from_f64(n.as_f64().unwrap_or_default()),
        Value::String(s) => {
            let p: Vec<&str> = path.iter().map(String::as_str).collect();
            if is_binary(c, &p) {
                let bytes = from_b64url(s).ok_or_else(|| {
                    PasskeyError::Other(format!("invalid binary value at {}", p.join(".")))
                })?;
                Uint8Array::from(bytes.as_slice()).into()
            } else {
                JsValue::from_str(s)
            }
        }
        Value::Array(items) => {
            let arr = Array::new();
            path.push("*".into());
            for it in items {
                arr.push(&to_js(c, it, path)?);
            }
            path.pop();
            arr.into()
        }
        Value::Object(map) => {
            let obj = Object::new();
            for (k, it) in map {
                // `null` members would be coerced (e.g. to the string "null"
                // for enums); leave them out instead.
                if it.is_null() {
                    continue;
                }
                path.push(k.clone());
                let js = to_js(c, it, path)?;
                path.pop();
                let _ = Reflect::set(&obj, &JsValue::from_str(k), &js);
            }
            obj.into()
        }
    })
}

fn bytes_of(v: &JsValue) -> Vec<u8> {
    if v.is_undefined() || v.is_null() {
        return Vec::new();
    }
    Uint8Array::new(v).to_vec()
}

fn field(obj: &JsValue, key: &str) -> JsValue {
    Reflect::get(obj, &key.into()).unwrap_or(JsValue::UNDEFINED)
}

/// Call a zero-argument method if it exists.
fn call0(obj: &JsValue, method: &str) -> Option<JsValue> {
    let f = field(obj, method).dyn_into::<js_sys::Function>().ok()?;
    f.call0(obj).ok()
}

async fn run(c: Ceremony, options: Value) -> Result<JsValue, PasskeyError> {
    if !supported() {
        return Err(PasskeyError::Unsupported);
    }
    let options = prepare_options(c, options);
    let js = to_js(c, &options, &mut Vec::new())?;
    let window = crate::platform::window().ok_or(PasskeyError::Unsupported)?;
    let creds = window.navigator().credentials();
    let promise = match c {
        Ceremony::Create => creds.create_with_options(js.unchecked_ref()),
        Ceremony::Get => creds.get_with_options(js.unchecked_ref()),
    }
    .map_err(dom_error)?;
    let cred = JsFuture::from(promise).await.map_err(dom_error)?;
    if cred.is_null() || cred.is_undefined() {
        return Err(PasskeyError::Cancelled);
    }
    Ok(cred)
}

/// Create a passkey from `/auth/webauthn/register/start` options; returns
/// the `credential` for `/auth/webauthn/register/finish`.
pub async fn create(options: Value) -> Result<Value, PasskeyError> {
    let cred = run(Ceremony::Create, options).await?;
    let resp = field(&cred, "response");
    let transports = call0(&resp, "getTransports")
        .map(|t| {
            Array::from(&t)
                .iter()
                .filter_map(|v| v.as_string())
                .collect()
        })
        .unwrap_or_default();
    let cred_props_rk = call0(&cred, "getClientExtensionResults")
        .map(|ext| field(&field(&ext, "credProps"), "rk"))
        .and_then(|rk| rk.as_bool());
    Ok(attestation_json(&Attestation {
        id: field(&cred, "id").as_string().unwrap_or_default(),
        raw_id: bytes_of(&field(&cred, "rawId")),
        client_data_json: bytes_of(&field(&resp, "clientDataJSON")),
        attestation_object: bytes_of(&field(&resp, "attestationObject")),
        transports,
        cred_props_rk,
    }))
}

/// Sign with a passkey for `/auth/webauthn/login/start` options; returns
/// the `credential` for `/auth/webauthn/login/finish`.
pub async fn get(options: Value) -> Result<Value, PasskeyError> {
    let cred = run(Ceremony::Get, options).await?;
    let resp = field(&cred, "response");
    let handle = field(&resp, "userHandle");
    Ok(assertion_json(&Assertion {
        id: field(&cred, "id").as_string().unwrap_or_default(),
        raw_id: bytes_of(&field(&cred, "rawId")),
        client_data_json: bytes_of(&field(&resp, "clientDataJSON")),
        authenticator_data: bytes_of(&field(&resp, "authenticatorData")),
        signature: bytes_of(&field(&resp, "signature")),
        user_handle: (!handle.is_null() && !handle.is_undefined()).then(|| bytes_of(&handle)),
    }))
}
