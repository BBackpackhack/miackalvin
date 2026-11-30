//! Browser / desktop-webview persistence for E2EE secrets.
//!
//! Layout: IndexedDB database `miackalvin-e2ee` with two object stores,
//! `blobs` (`"{namespace}|{key}"` → `0x01 || iv(12) || AES-256-GCM ciphertext`,
//! AAD = the full key, so blobs can't be swapped between slots) and `keys`
//! (the wrapping key).
//!
//! Wrapping key:
//! * **browser** — an AES-GCM `CryptoKey` generated with
//!   `extractable = false` and stored *as a CryptoKey object* in IndexedDB.
//!   Page script can use it to encrypt/decrypt but can never read its bytes,
//!   so a copied profile directory or a dump of the database yields only
//!   ciphertext tied to this browser's key storage.
//! * **desktop** (Tauri) — a random 32-byte secret kept in the OS keychain
//!   (`secret_get` / `secret_set` IPC), imported as a non-extractable
//!   CryptoKey on every start. The webview profile alone is useless.
//!
//! JS handles are cached in thread-locals (wasm is single-threaded), which
//! keeps [`IndexedDbCryptoStore`] plain data and therefore `Send + Sync`.
//!
//! Also here: a cross-tab lock (Web Locks API) so only one tab runs the MLS
//! state machine for an account, and `Blob` → bytes for attachment uploads.

use super::storage::CryptoStore;
use crate::error::{ClientError, Result};
use crate::storage::{SecretStore, TauriSecrets};
use base64::Engine as _;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{CryptoKey, IdbDatabase, IdbRequest, IdbTransactionMode};

const DB_NAME: &str = "miackalvin-e2ee";
const BLOBS: &str = "blobs";
const KEYS: &str = "keys";
const WRAP_KEY: &str = "wrap-v1";
const KEYCHAIN_ENTRY: &str = "miackalvin.e2ee.wrap-key.v1";
const BLOB_VERSION: u8 = 1;

thread_local! {
    static DB: RefCell<Option<IdbDatabase>> = const { RefCell::new(None) };
    static WRAP: RefCell<Option<CryptoKey>> = const { RefCell::new(None) };
    static KEY_INIT: Rc<futures::lock::Mutex<()>> = Rc::new(futures::lock::Mutex::new(()));
    static HELD_LOCKS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

fn js_err(e: JsValue) -> ClientError {
    let msg = e
        .as_string()
        .or_else(|| {
            js_sys::Reflect::get(&e, &JsValue::from_str("message"))
                .ok()
                .and_then(|m| m.as_string())
        })
        .unwrap_or_else(|| "browser storage error".into());
    ClientError::Storage(msg)
}

fn window() -> Result<web_sys::Window> {
    web_sys::window().ok_or_else(|| ClientError::Storage("no window".into()))
}

fn subtle() -> Result<web_sys::SubtleCrypto> {
    Ok(window()?.crypto().map_err(js_err)?.subtle())
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0u8; N];
    window()?
        .crypto()
        .map_err(js_err)?
        .get_random_values_with_u8_array(&mut out)
        .map_err(js_err)?;
    Ok(out)
}

/// Resolve when an IndexedDB request finishes.
fn request_promise(req: &IdbRequest) -> js_sys::Promise {
    let req = req.clone();
    js_sys::Promise::new(&mut |resolve: js_sys::Function, reject: js_sys::Function| {
        let r = req.clone();
        let ok = Closure::once_into_js(move |_e: web_sys::Event| {
            let v = r.result().unwrap_or(JsValue::UNDEFINED);
            let _ = resolve.call1(&JsValue::NULL, &v);
        });
        let r = req.clone();
        let fail = Closure::once_into_js(move |_e: web_sys::Event| {
            let err = r
                .error()
                .ok()
                .flatten()
                .map(JsValue::from)
                .unwrap_or_else(|| JsValue::from_str("IndexedDB request failed"));
            let _ = reject.call1(&JsValue::NULL, &err);
        });
        req.set_onsuccess(Some(ok.unchecked_ref()));
        req.set_onerror(Some(fail.unchecked_ref()));
    })
}

async fn db() -> Result<IdbDatabase> {
    if let Some(d) = DB.with(|d| d.borrow().clone()) {
        return Ok(d);
    }
    let factory = window()?
        .indexed_db()
        .map_err(js_err)?
        .ok_or_else(|| ClientError::Storage("IndexedDB is not available".into()))?;
    let open = factory.open_with_u32(DB_NAME, 1).map_err(js_err)?;
    let o = open.clone();
    let upgrade = Closure::once_into_js(move |_e: web_sys::Event| {
        if let Ok(db) = o.result().and_then(|r| r.dyn_into::<IdbDatabase>()) {
            let _ = db.create_object_store(BLOBS);
            let _ = db.create_object_store(KEYS);
        }
    });
    open.set_onupgradeneeded(Some(upgrade.unchecked_ref()));
    let req: &IdbRequest = open.as_ref();
    let db: IdbDatabase = JsFuture::from(request_promise(req))
        .await
        .map_err(js_err)?
        .dyn_into()
        .map_err(js_err)?;
    DB.with(|d| *d.borrow_mut() = Some(db.clone()));
    Ok(db)
}

async fn idb_get(store: &str, key: &str) -> Result<JsValue> {
    let db = db().await?;
    let tx = db
        .transaction_with_str_and_mode(store, IdbTransactionMode::Readonly)
        .map_err(js_err)?;
    let req = tx
        .object_store(store)
        .map_err(js_err)?
        .get(&JsValue::from_str(key))
        .map_err(js_err)?;
    JsFuture::from(request_promise(&req)).await.map_err(js_err)
}

async fn idb_put(store: &str, key: &str, value: &JsValue) -> Result<()> {
    let db = db().await?;
    let tx = db
        .transaction_with_str_and_mode(store, IdbTransactionMode::Readwrite)
        .map_err(js_err)?;
    let req = tx
        .object_store(store)
        .map_err(js_err)?
        .put_with_key(value, &JsValue::from_str(key))
        .map_err(js_err)?;
    JsFuture::from(request_promise(&req))
        .await
        .map_err(js_err)?;
    Ok(())
}

async fn idb_delete(store: &str, key: &str) -> Result<()> {
    let db = db().await?;
    let tx = db
        .transaction_with_str_and_mode(store, IdbTransactionMode::Readwrite)
        .map_err(js_err)?;
    let req = tx
        .object_store(store)
        .map_err(js_err)?
        .delete(&JsValue::from_str(key))
        .map_err(js_err)?;
    JsFuture::from(request_promise(&req))
        .await
        .map_err(js_err)?;
    Ok(())
}

fn obj(pairs: &[(&str, &JsValue)]) -> Result<js_sys::Object> {
    let o = js_sys::Object::new();
    for (k, v) in pairs {
        js_sys::Reflect::set(&o, &JsValue::from_str(k), v).map_err(js_err)?;
    }
    Ok(o)
}

fn usages() -> js_sys::Array {
    js_sys::Array::of2(&JsValue::from_str("encrypt"), &JsValue::from_str("decrypt"))
}

async fn browser_key() -> Result<CryptoKey> {
    let existing = idb_get(KEYS, WRAP_KEY).await?;
    if let Ok(k) = existing.dyn_into::<CryptoKey>() {
        return Ok(k);
    }
    let alg = obj(&[
        ("name", &JsValue::from_str("AES-GCM")),
        ("length", &JsValue::from_f64(256.0)),
    ])?;
    let key: CryptoKey = JsFuture::from(
        subtle()?
            .generate_key_with_object(&alg, false, &usages())
            .map_err(js_err)?,
    )
    .await
    .map_err(js_err)?
    .dyn_into()
    .map_err(js_err)?;
    idb_put(KEYS, WRAP_KEY, &key).await?;
    Ok(key)
}

async fn desktop_key() -> Result<CryptoKey> {
    let secrets = TauriSecrets;
    let raw = match secrets.get(KEYCHAIN_ENTRY).await? {
        Some(s) => base64::engine::general_purpose::STANDARD
            .decode(s.trim())
            .map_err(|_| ClientError::Storage("corrupt keychain entry".into()))?,
        None => {
            let fresh = random_bytes::<32>()?;
            secrets
                .set(
                    KEYCHAIN_ENTRY,
                    &base64::engine::general_purpose::STANDARD.encode(fresh),
                )
                .await?;
            fresh.to_vec()
        }
    };
    if raw.len() != 32 {
        return Err(ClientError::Storage("corrupt keychain entry".into()));
    }
    let bytes = js_sys::Uint8Array::from(raw.as_slice());
    let alg = obj(&[("name", &JsValue::from_str("AES-GCM"))])?;
    let key = JsFuture::from(
        subtle()?
            .import_key_with_object("raw", &bytes, &alg, false, &usages())
            .map_err(js_err)?,
    )
    .await
    .map_err(js_err)?
    .dyn_into()
    .map_err(js_err)?;
    // Best effort: wipe the copy in JS memory.
    bytes.fill(0, 0, 32);
    Ok(key)
}

async fn wrapping_key(desktop: bool) -> Result<CryptoKey> {
    if let Some(k) = WRAP.with(|k| k.borrow().clone()) {
        return Ok(k);
    }
    let guard = KEY_INIT.with(|l| l.clone());
    let _g = guard.lock().await;
    if let Some(k) = WRAP.with(|k| k.borrow().clone()) {
        return Ok(k);
    }
    let key = if desktop {
        desktop_key().await?
    } else {
        browser_key().await?
    };
    WRAP.with(|k| *k.borrow_mut() = Some(key.clone()));
    Ok(key)
}

/// IndexedDB-backed [`CryptoStore`] sealing every blob with a
/// non-extractable WebCrypto key.
#[derive(Clone, Debug)]
pub struct IndexedDbCryptoStore {
    namespace: String,
    desktop: bool,
}

impl IndexedDbCryptoStore {
    /// Web client: wrapping key generated and kept by the browser.
    pub fn browser(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            desktop: false,
        }
    }

    /// Desktop shell: wrapping key derived from a secret in the OS keychain.
    pub fn desktop(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            desktop: true,
        }
    }

    /// Browser or desktop, whichever we are running in.
    pub fn for_platform(namespace: impl Into<String>) -> Self {
        if crate::tauri::is_tauri() {
            Self::desktop(namespace)
        } else {
            Self::browser(namespace)
        }
    }

    fn full_key(&self, key: &str) -> String {
        format!("{}|{key}", self.namespace)
    }
}

#[async_trait::async_trait(?Send)]
impl CryptoStore for IndexedDbCryptoStore {
    async fn load(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let full = self.full_key(key);
        let v = idb_get(BLOBS, &full).await?;
        if v.is_undefined() || v.is_null() {
            return Ok(None);
        }
        let sealed = js_sys::Uint8Array::new(&v).to_vec();
        if sealed.len() < 1 + 12 + 16 || sealed[0] != BLOB_VERSION {
            return Err(ClientError::Storage("corrupt E2EE blob".into()));
        }
        let wrap = wrapping_key(self.desktop).await?;
        let iv = js_sys::Uint8Array::from(&sealed[1..13]);
        let aad = js_sys::Uint8Array::from(full.as_bytes());
        let alg = obj(&[
            ("name", &JsValue::from_str("AES-GCM")),
            ("iv", &iv),
            ("additionalData", &aad),
        ])?;
        let ct = js_sys::Uint8Array::from(&sealed[13..]);
        match JsFuture::from(
            subtle()?
                .decrypt_with_object_and_buffer_source(&alg, &wrap, &ct)
                .map_err(js_err)?,
        )
        .await
        {
            Ok(buf) => Ok(Some(js_sys::Uint8Array::new(&buf).to_vec())),
            Err(_) => {
                // Wrapping key lost / replaced: the data is unrecoverable.
                tracing::warn!(key, "E2EE blob could not be unsealed; ignoring it");
                Ok(None)
            }
        }
    }

    async fn save(&self, key: &str, value: &[u8]) -> Result<()> {
        let full = self.full_key(key);
        let wrap = wrapping_key(self.desktop).await?;
        let iv_bytes = random_bytes::<12>()?;
        let iv = js_sys::Uint8Array::from(iv_bytes.as_slice());
        let aad = js_sys::Uint8Array::from(full.as_bytes());
        let alg = obj(&[
            ("name", &JsValue::from_str("AES-GCM")),
            ("iv", &iv),
            ("additionalData", &aad),
        ])?;
        let pt = js_sys::Uint8Array::from(value);
        let buf = JsFuture::from(
            subtle()?
                .encrypt_with_object_and_buffer_source(&alg, &wrap, &pt)
                .map_err(js_err)?,
        )
        .await
        .map_err(js_err)?;
        pt.fill(0, 0, pt.length());
        let ct = js_sys::Uint8Array::new(&buf);
        let sealed = js_sys::Uint8Array::new_with_length(1 + 12 + ct.length());
        sealed.set_index(0, BLOB_VERSION);
        sealed.set(&iv, 1);
        sealed.set(&ct, 13);
        idb_put(BLOBS, &full, &sealed).await
    }

    async fn delete(&self, key: &str) -> Result<()> {
        idb_delete(BLOBS, &self.full_key(key)).await
    }

    fn persistent(&self) -> bool {
        true
    }
}

/// Hold an exclusive Web Lock named `name` for the rest of this page's life.
/// Returns `false` if another tab holds it. Browsers without the Web Locks
/// API get `true` (best effort).
pub async fn acquire_tab_lock(name: &str) -> bool {
    if HELD_LOCKS.with(|h| h.borrow().contains(name)) {
        return true;
    }
    let Ok(w) = window() else { return true };
    let locks = js_sys::Reflect::get(&w.navigator(), &JsValue::from_str("locks"))
        .unwrap_or(JsValue::UNDEFINED);
    if locks.is_undefined() || locks.is_null() {
        return true;
    }
    let Ok(request) = js_sys::Reflect::get(&locks, &JsValue::from_str("request"))
        .and_then(|f| f.dyn_into::<js_sys::Function>())
    else {
        return true;
    };
    let Ok(options) = obj(&[("ifAvailable", &JsValue::TRUE)]) else {
        return true;
    };
    let (tx, rx) = futures::channel::oneshot::channel::<bool>();
    let tx = RefCell::new(Some(tx));
    let callback = Closure::once_into_js(move |lock: JsValue| -> js_sys::Promise {
        let got = !lock.is_null() && !lock.is_undefined();
        if let Some(t) = tx.borrow_mut().take() {
            let _ = t.send(got);
        }
        if got {
            // Never resolves: the lock is held until the page goes away.
            js_sys::Promise::new(&mut |_resolve, _reject| {})
        } else {
            js_sys::Promise::resolve(&JsValue::UNDEFINED)
        }
    });
    if request
        .call3(&locks, &JsValue::from_str(name), &options, &callback)
        .is_err()
    {
        return true;
    }
    let got = rx.await.unwrap_or(true);
    if got {
        HELD_LOCKS.with(|h| h.borrow_mut().insert(name.to_string()));
    }
    got
}

/// Read a `Blob` / `File` into memory (attachments are encrypted whole).
pub async fn read_blob(blob: &web_sys::Blob) -> Result<Vec<u8>> {
    let buf = JsFuture::from(blob.array_buffer()).await.map_err(js_err)?;
    Ok(js_sys::Uint8Array::new(&buf).to_vec())
}
