//! Persistence for E2EE secrets: the MLS snapshot (device identity key, all
//! group secrets), the cross-signing master key, the plaintext history cache
//! and trust state.
//!
//! [`CryptoStore`] is a tiny blob store. Implementations are responsible for
//! **encryption at rest**:
//! * web: [`super::web::IndexedDbCryptoStore`] — IndexedDB, every blob sealed
//!   with AES-256-GCM under a *non-extractable* WebCrypto key that itself
//!   lives in IndexedDB (script can use it, never read it);
//! * desktop (Tauri webview): the same IndexedDB layout, but the wrapping key
//!   is imported from a random secret kept in the OS keychain
//!   (`secret_get` / `secret_set`), so the webview profile alone is useless;
//! * native: [`MemoryCryptoStore`] (tests) and [`FileCryptoStore`] (dev
//!   tools; **not** encrypted at rest — use OS disk encryption).

use crate::error::{ClientError, Result};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait CryptoStore: Send + Sync {
    async fn load(&self, key: &str) -> Result<Option<Vec<u8>>>;
    async fn save(&self, key: &str, value: &[u8]) -> Result<()>;
    async fn delete(&self, key: &str) -> Result<()>;
    /// Whether data survives a restart.
    fn persistent(&self) -> bool;
}

/// Process-lifetime store. Cloning shares the contents, which lets tests
/// "restart" a client with the same storage.
#[derive(Clone, Default)]
pub struct MemoryCryptoStore {
    map: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
}

impl MemoryCryptoStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keys currently stored (diagnostics / tests).
    pub fn keys(&self) -> Vec<String> {
        self.map
            .lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }
}

fn poisoned() -> ClientError {
    ClientError::Storage("crypto store lock poisoned".into())
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl CryptoStore for MemoryCryptoStore {
    async fn load(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.map.lock().map_err(|_| poisoned())?.get(key).cloned())
    }
    async fn save(&self, key: &str, value: &[u8]) -> Result<()> {
        self.map
            .lock()
            .map_err(|_| poisoned())?
            .insert(key.to_string(), value.to_vec());
        Ok(())
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.map.lock().map_err(|_| poisoned())?.remove(key);
        Ok(())
    }
    fn persistent(&self) -> bool {
        false
    }
}

/// One file per key in a directory (native dev tools). Writes are atomic
/// (temp file + rename). Not encrypted at rest.
#[cfg(not(target_arch = "wasm32"))]
pub struct FileCryptoStore {
    dir: std::path::PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileCryptoStore {
    pub fn open(dir: impl Into<std::path::PathBuf>) -> Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(|e| ClientError::Storage(e.to_string()))?;
        Ok(Self { dir })
    }

    fn path(&self, key: &str) -> std::path::PathBuf {
        // Keys are internal (`{uuid}:{name}`); escape anything unusual anyway.
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{safe}.bin"))
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[async_trait::async_trait]
impl CryptoStore for FileCryptoStore {
    async fn load(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match std::fs::read(self.path(key)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(ClientError::Storage(e.to_string())),
        }
    }
    async fn save(&self, key: &str, value: &[u8]) -> Result<()> {
        let path = self.path(key);
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, value).map_err(|e| ClientError::Storage(e.to_string()))?;
        std::fs::rename(&tmp, &path).map_err(|e| ClientError::Storage(e.to_string()))
    }
    async fn delete(&self, key: &str) -> Result<()> {
        match std::fs::remove_file(self.path(key)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(ClientError::Storage(e.to_string())),
        }
    }
    fn persistent(&self) -> bool {
        true
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn memory_and_file_stores_roundtrip() {
        let m = MemoryCryptoStore::new();
        assert_eq!(m.load("a").await.unwrap(), None);
        m.save("a", b"1").await.unwrap();
        let shared = m.clone();
        assert_eq!(shared.load("a").await.unwrap().as_deref(), Some(&b"1"[..]));
        m.delete("a").await.unwrap();
        assert!(shared.keys().is_empty());

        let dir = std::env::temp_dir().join(format!("mk-cs-{}", uuid::Uuid::now_v7().simple()));
        let f = FileCryptoStore::open(&dir).unwrap();
        f.save("u:snap/../x", b"secret").await.unwrap();
        assert_eq!(
            f.load("u:snap/../x").await.unwrap().as_deref(),
            Some(&b"secret"[..])
        );
        f.delete("u:snap/../x").await.unwrap();
        assert_eq!(f.load("u:snap/../x").await.unwrap(), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
