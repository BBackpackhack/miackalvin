//! Persistence abstractions.
//!
//! * [`KeyValueStore`] — small non-secret preferences (account list, theme
//!   cache, drafts). Web: `localStorage`; native: a JSON file; tests: memory.
//! * [`SecretStore`] — session tokens. Desktop: the OS keychain via the Tauri
//!   shell (`secret_get` / `secret_set` / `secret_delete` IPC commands); web
//!   uses the HttpOnly cookie, so there is nothing to store ([`NoSecrets`]).

use crate::error::{ClientError, Result};
use std::collections::BTreeMap;
use std::sync::Mutex;

pub trait KeyValueStore: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str);
    fn remove(&self, key: &str);
}

/// In-memory store (tests, private windows).
#[derive(Default)]
pub struct MemoryKv {
    map: Mutex<BTreeMap<String, String>>,
}

impl MemoryKv {
    pub fn new() -> Self {
        Self::default()
    }
}

impl KeyValueStore for MemoryKv {
    fn get(&self, key: &str) -> Option<String> {
        self.map.lock().ok()?.get(key).cloned()
    }
    fn set(&self, key: &str, value: &str) {
        if let Ok(mut m) = self.map.lock() {
            m.insert(key.to_string(), value.to_string());
        }
    }
    fn remove(&self, key: &str) {
        if let Ok(mut m) = self.map.lock() {
            m.remove(key);
        }
    }
}

/// JSON-file backed store for native clients.
#[cfg(not(target_arch = "wasm32"))]
pub struct FileKv {
    path: std::path::PathBuf,
    map: Mutex<BTreeMap<String, String>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileKv {
    pub fn open(path: impl Into<std::path::PathBuf>) -> Self {
        let path = path.into();
        let map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            map: Mutex::new(map),
        }
    }

    fn flush(&self, map: &BTreeMap<String, String>) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string_pretty(map) {
            let tmp = self.path.with_extension("tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl KeyValueStore for FileKv {
    fn get(&self, key: &str) -> Option<String> {
        self.map.lock().ok()?.get(key).cloned()
    }
    fn set(&self, key: &str, value: &str) {
        if let Ok(mut m) = self.map.lock() {
            m.insert(key.to_string(), value.to_string());
            self.flush(&m);
        }
    }
    fn remove(&self, key: &str) {
        if let Ok(mut m) = self.map.lock() {
            m.remove(key);
            self.flush(&m);
        }
    }
}

/// `window.localStorage` with a key prefix.
#[cfg(target_arch = "wasm32")]
pub struct LocalStorageKv {
    prefix: String,
}

#[cfg(target_arch = "wasm32")]
impl LocalStorageKv {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }
    fn storage() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok().flatten()
    }
}

#[cfg(target_arch = "wasm32")]
impl KeyValueStore for LocalStorageKv {
    fn get(&self, key: &str) -> Option<String> {
        Self::storage()?
            .get_item(&format!("{}{key}", self.prefix))
            .ok()
            .flatten()
    }
    fn set(&self, key: &str, value: &str) {
        if let Some(s) = Self::storage() {
            let _ = s.set_item(&format!("{}{key}", self.prefix), value);
        }
    }
    fn remove(&self, key: &str) {
        if let Some(s) = Self::storage() {
            let _ = s.remove_item(&format!("{}{key}", self.prefix));
        }
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait SecretStore: Send + Sync {
    async fn get(&self, key: &str) -> Result<Option<String>>;
    async fn set(&self, key: &str, value: &str) -> Result<()>;
    async fn delete(&self, key: &str) -> Result<()>;
    /// Whether secrets survive a restart.
    fn persistent(&self) -> bool;
}

/// Keeps secrets for the lifetime of the process only.
#[derive(Default)]
pub struct MemorySecrets {
    map: Mutex<BTreeMap<String, String>>,
}

impl MemorySecrets {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl SecretStore for MemorySecrets {
    async fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.map.lock().ok().and_then(|m| m.get(key).cloned()))
    }
    async fn set(&self, key: &str, value: &str) -> Result<()> {
        self.map
            .lock()
            .map_err(|_| ClientError::Storage("poisoned".into()))?
            .insert(key.into(), value.into());
        Ok(())
    }
    async fn delete(&self, key: &str) -> Result<()> {
        if let Ok(mut m) = self.map.lock() {
            m.remove(key);
        }
        Ok(())
    }
    fn persistent(&self) -> bool {
        false
    }
}

/// Browser sessions authenticate with the HttpOnly cookie; no token storage.
#[derive(Default, Clone, Copy)]
pub struct NoSecrets;

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl SecretStore for NoSecrets {
    async fn get(&self, _key: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn set(&self, _key: &str, _value: &str) -> Result<()> {
        Err(ClientError::Storage(
            "secret storage is not available on this platform".into(),
        ))
    }
    async fn delete(&self, _key: &str) -> Result<()> {
        Ok(())
    }
    fn persistent(&self) -> bool {
        false
    }
}

/// OS keychain through the Tauri desktop shell.
#[cfg(target_arch = "wasm32")]
#[derive(Default, Clone, Copy)]
pub struct TauriSecrets;

#[cfg(target_arch = "wasm32")]
#[async_trait::async_trait(?Send)]
impl SecretStore for TauriSecrets {
    async fn get(&self, key: &str) -> Result<Option<String>> {
        let v = crate::tauri::invoke("secret_get", &serde_json::json!({ "key": key })).await?;
        Ok(v.as_str().map(str::to_string))
    }
    async fn set(&self, key: &str, value: &str) -> Result<()> {
        crate::tauri::invoke(
            "secret_set",
            &serde_json::json!({ "key": key, "value": value }),
        )
        .await?;
        Ok(())
    }
    async fn delete(&self, key: &str) -> Result<()> {
        crate::tauri::invoke("secret_delete", &serde_json::json!({ "key": key })).await?;
        Ok(())
    }
    fn persistent(&self) -> bool {
        true
    }
}
