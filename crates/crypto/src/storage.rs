//! In-memory openmls provider whose whole state can be exported as bytes.
//!
//! openmls keeps *all* group state (trees, epoch secrets, pending commits,
//! key-package private keys, ...) in its storage provider. [`MlsProvider`]
//! uses `openmls_memory_storage::MemoryStorage` and adds
//! [`MlsProvider::to_bytes`] / [`MlsProvider::from_bytes`], so the client can
//! persist the snapshot however it likes (encrypted SQLite on desktop,
//! IndexedDB + non-extractable WebCrypto key on web). This crate performs no
//! I/O itself.
//!
//! Snapshot format (`v1`): `b"MKST" || 0x01 || u32 count || (u32 klen || key || u32 vlen || value)*`,
//! all integers big-endian, entries sorted by key (deterministic output).
//!
//! The snapshot contains secret key material: always encrypt it at rest.

use crate::error::{CryptoError, Result};
use openmls_memory_storage::MemoryStorage;
use openmls_rust_crypto::RustCrypto;
use openmls_traits::OpenMlsProvider;
use std::collections::HashMap;
use zeroize::{Zeroize as _, Zeroizing};

const MAGIC: &[u8; 4] = b"MKST";
const VERSION: u8 = 1;
/// Refuse absurd sizes when importing (defence against corrupted input).
const MAX_ENTRY_LEN: usize = 64 * 1024 * 1024;

/// openmls provider: RustCrypto primitives + snapshot-able in-memory storage.
#[derive(Default)]
pub struct MlsProvider {
    crypto: RustCrypto,
    storage: MemoryStorage,
}

impl OpenMlsProvider for MlsProvider {
    type CryptoProvider = RustCrypto;
    type RandProvider = RustCrypto;
    type StorageProvider = MemoryStorage;

    fn storage(&self) -> &Self::StorageProvider {
        &self.storage
    }

    fn crypto(&self) -> &Self::CryptoProvider {
        &self.crypto
    }

    fn rand(&self) -> &Self::RandProvider {
        &self.crypto
    }
}

fn poisoned() -> CryptoError {
    CryptoError::Storage("storage lock poisoned".into())
}

fn write_u32(out: &mut Vec<u8>, n: usize) -> Result<()> {
    let n = u32::try_from(n).map_err(|_| CryptoError::Storage("entry too large".into()))?;
    out.extend_from_slice(&n.to_be_bytes());
    Ok(())
}

struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.buf.len() < n {
            return Err(CryptoError::Malformed("truncated storage snapshot".into()));
        }
        let (head, tail) = self.buf.split_at(n);
        self.buf = tail;
        Ok(head)
    }

    fn u32(&mut self) -> Result<usize> {
        let b = self.take(4)?;
        let n = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
        Ok(n)
    }
}

impl MlsProvider {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of key/value entries held (diagnostics).
    pub fn entry_count(&self) -> Result<usize> {
        Ok(self.storage.values.read().map_err(|_| poisoned())?.len())
    }

    /// Export the full storage state.
    pub fn to_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        let values = self.storage.values.read().map_err(|_| poisoned())?;
        let mut entries: Vec<(&Vec<u8>, &Vec<u8>)> = values.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        let size = 9 + entries
            .iter()
            .map(|(k, v)| 8 + k.len() + v.len())
            .sum::<usize>();
        let mut out = Zeroizing::new(Vec::with_capacity(size));
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        write_u32(&mut out, entries.len())?;
        for (k, v) in entries {
            write_u32(&mut out, k.len())?;
            out.extend_from_slice(k);
            write_u32(&mut out, v.len())?;
            out.extend_from_slice(v);
        }
        Ok(out)
    }

    /// Restore a provider from [`MlsProvider::to_bytes`] output.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader { buf: bytes };
        if r.take(4)? != MAGIC {
            return Err(CryptoError::Malformed("not a storage snapshot".into()));
        }
        let version = r.take(1)?[0];
        if version != VERSION {
            return Err(CryptoError::Unsupported(format!(
                "storage snapshot version {version}"
            )));
        }
        let count = r.u32()?;
        let mut map = HashMap::with_capacity(count.min(1 << 16));
        for _ in 0..count {
            let klen = r.u32()?;
            if klen > MAX_ENTRY_LEN {
                return Err(CryptoError::Malformed("storage key too large".into()));
            }
            let k = r.take(klen)?.to_vec();
            let vlen = r.u32()?;
            if vlen > MAX_ENTRY_LEN {
                return Err(CryptoError::Malformed("storage value too large".into()));
            }
            let v = r.take(vlen)?.to_vec();
            if map.insert(k, v).is_some() {
                return Err(CryptoError::Malformed("duplicate storage key".into()));
            }
        }
        if !r.buf.is_empty() {
            return Err(CryptoError::Malformed(
                "trailing bytes after storage snapshot".into(),
            ));
        }
        let provider = Self::default();
        *provider.storage.values.write().map_err(|_| poisoned())? = map;
        Ok(provider)
    }
}

impl Drop for MlsProvider {
    fn drop(&mut self) {
        // Best effort: wipe secret values still held in the map. (Copies made
        // by reallocations inside openmls / serde_json cannot be reached.)
        let values = match self.storage.values.get_mut() {
            Ok(v) => v,
            Err(poison) => poison.into_inner(),
        };
        for v in values.values_mut() {
            v.zeroize();
        }
    }
}

impl std::fmt::Debug for MlsProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MlsProvider")
            .field("entries", &self.entry_count().unwrap_or(0))
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_roundtrip() {
        let p = MlsProvider::new();
        {
            let mut v = p.storage.values.write().unwrap();
            v.insert(b"a".to_vec(), b"1".to_vec());
            v.insert(b"bb".to_vec(), vec![0u8; 300]);
            v.insert(vec![], vec![]);
        }
        let bytes = p.to_bytes().unwrap();
        // deterministic
        assert_eq!(bytes.as_slice(), p.to_bytes().unwrap().as_slice());
        let q = MlsProvider::from_bytes(&bytes).unwrap();
        assert_eq!(
            *q.storage.values.read().unwrap(),
            *p.storage.values.read().unwrap()
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(MlsProvider::from_bytes(b"").is_err());
        assert!(MlsProvider::from_bytes(b"XXXX\x01\0\0\0\0").is_err());
        assert!(MlsProvider::from_bytes(b"MKST\x02\0\0\0\0").is_err());
        assert!(MlsProvider::from_bytes(b"MKST\x01\0\0\0\x01\0\0\0\x05ab").is_err());
        let ok = MlsProvider::new().to_bytes().unwrap();
        let mut trailing = ok.to_vec();
        trailing.push(0);
        assert!(MlsProvider::from_bytes(&trailing).is_err());
        assert!(MlsProvider::from_bytes(&ok).is_ok());
    }
}
