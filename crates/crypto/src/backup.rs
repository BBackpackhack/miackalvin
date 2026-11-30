//! Secret-storage backup (`PUT/GET /e2ee/backup`), protected by a recovery key
//! (shown to the user once) or, alternatively, a passphrase.
//!
//! * **Recovery key:** 32 random bytes rendered as base58 in groups of 4
//!   (`"EsTj 3yST ..."`), with a 2-byte `"MK"` prefix and a 2-byte SHA-256
//!   checksum inside the encoding so typos are caught before any decryption.
//!   Key derivation: HKDF-SHA256(salt) → AES-256-GCM key + key-check key.
//! * **Passphrase:** Argon2id (default 64 MiB, t=3, p=1) → the same HKDF step.
//!
//! `kdf_params` (opaque JSON on the server) is versioned and carries the KDF,
//! salt, nonce and a key-check value (HMAC under a derived key) so a wrong
//! key is reported as [`CryptoError::WrongKey`] while a tampered ciphertext
//! is [`CryptoError::Integrity`]. The params and the backup `version` are
//! bound into the AEAD associated data.

use crate::error::{CryptoError, Result};
use crate::identity::MasterKey;
use crate::util::{b64, ct_eq, random_array, to_array, unb64};
use aes_gcm::aead::{Aead as _, KeyInit as _, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::ids::{ChannelId, DeviceId, MessageId};
use miackalvin_proto::models::{E2eeMessageBody, KeyBackup};
use miackalvin_proto::rest::PutKeyBackupRequest;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use zeroize::{Zeroize as _, Zeroizing};

const FORMAT_VERSION: u32 = 1;
const AEAD_NAME: &str = "aes-256-gcm";
const AAD_DOMAIN: &[u8] = b"miackalvin/v1/key-backup";
const INFO_ENC: &[u8] = b"miackalvin/v1/key-backup/enc";
const INFO_CHECK: &[u8] = b"miackalvin/v1/key-backup/check";
const CHECK_MESSAGE: &[u8] = b"miackalvin/v1/key-backup/check-value";
const RECOVERY_PREFIX: [u8; 2] = *b"MK";
const RECOVERY_RAW_LEN: usize = 2 + 32 + 2;

// ─── recovery key ──────────────────────────────────────────────────────────

/// 256-bit recovery key.
pub struct RecoveryKey(Zeroizing<[u8; 32]>);

impl RecoveryKey {
    pub fn generate() -> Result<Self> {
        Ok(Self(Zeroizing::new(random_array::<32>()?)))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(Self(Zeroizing::new(to_array(
            bytes,
            "recovery key must be 32 bytes",
        )?)))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn checksum(prefix_and_key: &[u8]) -> [u8; 2] {
        let d = Sha256::digest(prefix_and_key);
        [d[0], d[1]]
    }

    /// Human-friendly form: base58, groups of 4 separated by spaces.
    pub fn to_display_string(&self) -> Zeroizing<String> {
        let mut raw = Zeroizing::new(Vec::with_capacity(RECOVERY_RAW_LEN));
        raw.extend_from_slice(&RECOVERY_PREFIX);
        raw.extend_from_slice(self.0.as_ref());
        let sum = Self::checksum(&raw);
        raw.extend_from_slice(&sum);
        let encoded = Zeroizing::new(bs58::encode(raw.as_slice()).into_string());
        let mut out = Zeroizing::new(String::with_capacity(encoded.len() + encoded.len() / 4));
        for (i, c) in encoded.chars().enumerate() {
            if i > 0 && i % 4 == 0 {
                out.push(' ');
            }
            out.push(c);
        }
        out
    }

    /// Parse the display form. Whitespace and `-` are ignored; a typo is
    /// reported as [`CryptoError::Malformed`] (checksum mismatch).
    pub fn parse(input: &str) -> Result<Self> {
        let compact: Zeroizing<String> = Zeroizing::new(
            input
                .chars()
                .filter(|c| !c.is_whitespace() && *c != '-')
                .collect(),
        );
        let raw = Zeroizing::new(bs58::decode(compact.as_str()).into_vec().map_err(|_| {
            CryptoError::Malformed("recovery key contains invalid characters".into())
        })?);
        if raw.len() != RECOVERY_RAW_LEN || raw[..2] != RECOVERY_PREFIX {
            return Err(CryptoError::Malformed("not a recovery key".into()));
        }
        let expected = Self::checksum(&raw[..34]);
        if !ct_eq(&raw[34..], &expected) {
            return Err(CryptoError::Malformed(
                "recovery key checksum mismatch (typo?)".into(),
            ));
        }
        Self::from_bytes(&raw[2..34])
    }
}

impl std::fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryKey(***)")
    }
}

// ─── bundle ────────────────────────────────────────────────────────────────

/// A device's exported [`E2eeClient`](crate::session::E2eeClient) snapshot.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceSnapshot {
    pub device_id: DeviceId,
    pub snapshot: Bytes,
}

/// One cached plaintext message (so history survives a device change even
/// though MLS keys for old epochs are gone).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub channel_id: ChannelId,
    pub message_id: MessageId,
    pub body: E2eeMessageBody,
}

/// Everything stored in the encrypted backup.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SecretBundle {
    /// Cross-signing master key seed (32 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_key: Option<Bytes>,
    #[serde(default)]
    pub device_snapshots: Vec<DeviceSnapshot>,
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
}

impl SecretBundle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_master_key(&mut self, key: &MasterKey) {
        self.master_key = Some(Bytes(key.to_bytes().to_vec()));
    }

    /// Restore the master key, if present.
    pub fn master_key(&self) -> Result<Option<MasterKey>> {
        self.master_key
            .as_ref()
            .map(|b| MasterKey::from_bytes(b.as_slice()))
            .transpose()
    }
}

impl Drop for SecretBundle {
    fn drop(&mut self) {
        if let Some(k) = self.master_key.as_mut() {
            k.0.zeroize();
        }
        for s in &mut self.device_snapshots {
            s.snapshot.0.zeroize();
        }
        for h in &mut self.history {
            h.body.content.zeroize();
            for a in &mut h.body.attachments {
                a.aes_key.0.zeroize();
            }
        }
    }
}

impl std::fmt::Debug for SecretBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretBundle")
            .field("master_key", &self.master_key.is_some())
            .field("device_snapshots", &self.device_snapshots.len())
            .field("history", &self.history.len())
            .finish()
    }
}

// ─── KDF parameters ────────────────────────────────────────────────────────

/// Argon2id cost parameters for passphrase-protected backups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Argon2Params {
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl Argon2Params {
    /// 64 MiB, 3 passes, 1 lane (works in browsers too).
    pub const MODERATE: Self = Self {
        m_cost_kib: 64 * 1024,
        t_cost: 3,
        p_cost: 1,
    };
    /// Lowest parameters accepted when *creating* a backup.
    pub const MIN: Self = Self {
        m_cost_kib: 8 * 1024,
        t_cost: 1,
        p_cost: 1,
    };
    /// Highest parameters accepted when *opening* one (a hostile server must
    /// not be able to make us allocate unbounded memory).
    pub const MAX: Self = Self {
        m_cost_kib: 1024 * 1024,
        t_cost: 16,
        p_cost: 16,
    };

    fn within(&self, lo: &Self, hi: &Self) -> bool {
        (lo.m_cost_kib..=hi.m_cost_kib).contains(&self.m_cost_kib)
            && (lo.t_cost..=hi.t_cost).contains(&self.t_cost)
            && (lo.p_cost..=hi.p_cost).contains(&self.p_cost)
    }
}

impl Default for Argon2Params {
    fn default() -> Self {
        Self::MODERATE
    }
}

/// The secret protecting a backup.
#[derive(Clone, Copy, Debug)]
pub enum BackupSecret<'a> {
    RecoveryKey(&'a RecoveryKey),
    Passphrase(&'a str),
}

/// Which kind of secret a stored backup needs (to pick the right prompt).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupKind {
    RecoveryKey,
    Passphrase,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kdf")]
enum KdfParams {
    #[serde(rename = "hkdf-sha256")]
    Hkdf {
        v: u32,
        aead: String,
        salt: String,
        nonce: String,
        check: String,
    },
    #[serde(rename = "argon2id")]
    Argon2id {
        v: u32,
        aead: String,
        m_cost: u32,
        t_cost: u32,
        p_cost: u32,
        salt: String,
        nonce: String,
        check: String,
    },
}

impl KdfParams {
    fn common(&self) -> (u32, &str, &str, &str, &str) {
        match self {
            KdfParams::Hkdf {
                v,
                aead,
                salt,
                nonce,
                check,
            }
            | KdfParams::Argon2id {
                v,
                aead,
                salt,
                nonce,
                check,
                ..
            } => (*v, aead, salt, nonce, check),
        }
    }
}

struct DerivedKeys {
    enc: Zeroizing<[u8; 32]>,
    check_value: [u8; 32],
}

fn derive(ikm: &[u8], salt: &[u8]) -> Result<DerivedKeys> {
    let hk = Hkdf::<Sha256>::new(Some(salt), ikm);
    let mut enc = Zeroizing::new([0u8; 32]);
    let mut check_key = Zeroizing::new([0u8; 32]);
    hk.expand(INFO_ENC, enc.as_mut())
        .and_then(|_| hk.expand(INFO_CHECK, check_key.as_mut()))
        .map_err(|_| CryptoError::Internal("HKDF expand".into()))?;
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(check_key.as_ref())
        .map_err(|_| CryptoError::Internal("HMAC key".into()))?;
    mac.update(CHECK_MESSAGE);
    Ok(DerivedKeys {
        enc,
        check_value: mac.finalize().into_bytes().into(),
    })
}

fn argon2_ikm(passphrase: &str, salt: &[u8], params: Argon2Params) -> Result<Zeroizing<[u8; 32]>> {
    let p = argon2::Params::new(params.m_cost_kib, params.t_cost, params.p_cost, Some(32))
        .map_err(|e| CryptoError::Unsupported(format!("argon2 params: {e}")))?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, p);
    let mut out = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(passphrase.as_bytes(), salt, out.as_mut())
        .map_err(|e| CryptoError::Internal(format!("argon2: {e}")))?;
    Ok(out)
}

fn aad(version: u32, params: &KdfParams) -> Result<Vec<u8>> {
    let mut out = AAD_DOMAIN.to_vec();
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&serde_json::to_vec(params)?);
    Ok(out)
}

// ─── encrypt / decrypt ─────────────────────────────────────────────────────

/// Encrypt `bundle` into a `PutKeyBackupRequest`. A passphrase uses
/// [`Argon2Params::MODERATE`].
pub fn encrypt_backup(
    bundle: &SecretBundle,
    secret: BackupSecret<'_>,
    version: u32,
) -> Result<PutKeyBackupRequest> {
    encrypt_backup_with_params(bundle, secret, version, Argon2Params::MODERATE)
}

/// Like [`encrypt_backup`] with explicit Argon2id parameters (ignored for
/// recovery keys). Must be within [`Argon2Params::MIN`]..=[`Argon2Params::MAX`].
pub fn encrypt_backup_with_params(
    bundle: &SecretBundle,
    secret: BackupSecret<'_>,
    version: u32,
    argon2: Argon2Params,
) -> Result<PutKeyBackupRequest> {
    let salt = random_array::<16>()?;
    let nonce = random_array::<12>()?;
    let (keys, mut params) = match secret {
        BackupSecret::RecoveryKey(rk) => (
            derive(rk.as_bytes(), &salt)?,
            KdfParams::Hkdf {
                v: FORMAT_VERSION,
                aead: AEAD_NAME.into(),
                salt: b64(&salt),
                nonce: b64(&nonce),
                check: String::new(),
            },
        ),
        BackupSecret::Passphrase(pass) => {
            if !argon2.within(&Argon2Params::MIN, &Argon2Params::MAX) {
                return Err(CryptoError::Unsupported(
                    "argon2 parameters out of range".into(),
                ));
            }
            let ikm = argon2_ikm(pass, &salt, argon2)?;
            (
                derive(ikm.as_ref(), &salt)?,
                KdfParams::Argon2id {
                    v: FORMAT_VERSION,
                    aead: AEAD_NAME.into(),
                    m_cost: argon2.m_cost_kib,
                    t_cost: argon2.t_cost,
                    p_cost: argon2.p_cost,
                    salt: b64(&salt),
                    nonce: b64(&nonce),
                    check: String::new(),
                },
            )
        }
    };
    match &mut params {
        KdfParams::Hkdf { check, .. } | KdfParams::Argon2id { check, .. } => {
            *check = b64(&keys.check_value)
        }
    }
    let plaintext = Zeroizing::new(serde_json::to_vec(bundle)?);
    let cipher = Aes256Gcm::new_from_slice(keys.enc.as_ref())
        .map_err(|_| CryptoError::Internal("AES key length".into()))?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &plaintext,
                aad: &aad(version, &params)?,
            },
        )
        .map_err(|_| CryptoError::Internal("AES-GCM encryption failed".into()))?;
    Ok(PutKeyBackupRequest {
        version,
        kdf_params: serde_json::to_value(&params)?,
        ciphertext: Bytes(ciphertext),
    })
}

fn parse_params(kdf_params: &serde_json::Value) -> Result<KdfParams> {
    let params: KdfParams = serde_json::from_value(kdf_params.clone())
        .map_err(|e| CryptoError::Unsupported(format!("backup kdf_params: {e}")))?;
    let (v, aead, ..) = params.common();
    if v != FORMAT_VERSION {
        return Err(CryptoError::Unsupported(format!(
            "backup format version {v}"
        )));
    }
    if aead != AEAD_NAME {
        return Err(CryptoError::Unsupported(format!("backup cipher {aead}")));
    }
    Ok(params)
}

/// Which secret the stored backup needs.
pub fn backup_kind(kdf_params: &serde_json::Value) -> Result<BackupKind> {
    Ok(match parse_params(kdf_params)? {
        KdfParams::Hkdf { .. } => BackupKind::RecoveryKey,
        KdfParams::Argon2id { .. } => BackupKind::Passphrase,
    })
}

/// Decrypt a backup fetched from `GET /e2ee/backup`.
pub fn decrypt_backup(backup: &KeyBackup, secret: BackupSecret<'_>) -> Result<SecretBundle> {
    decrypt_backup_parts(
        backup.version,
        &backup.kdf_params,
        backup.ciphertext.as_slice(),
        secret,
    )
}

/// Decrypt from raw parts (e.g. a `PutKeyBackupRequest` kept locally).
pub fn decrypt_backup_parts(
    version: u32,
    kdf_params: &serde_json::Value,
    ciphertext: &[u8],
    secret: BackupSecret<'_>,
) -> Result<SecretBundle> {
    let params = parse_params(kdf_params)?;
    let (_, _, salt, nonce, check) = params.common();
    let salt = unb64(salt)?;
    let nonce: [u8; 12] = to_array(&unb64(nonce)?, "backup nonce must be 12 bytes")
        .map_err(|_| CryptoError::Malformed("backup nonce must be 12 bytes".into()))?;
    let check = unb64(check)?;
    let keys = match (&params, secret) {
        (KdfParams::Hkdf { .. }, BackupSecret::RecoveryKey(rk)) => derive(rk.as_bytes(), &salt)?,
        (
            KdfParams::Argon2id {
                m_cost,
                t_cost,
                p_cost,
                ..
            },
            BackupSecret::Passphrase(pass),
        ) => {
            let p = Argon2Params {
                m_cost_kib: *m_cost,
                t_cost: *t_cost,
                p_cost: *p_cost,
            };
            if !p.within(
                &Argon2Params {
                    m_cost_kib: 8,
                    t_cost: 1,
                    p_cost: 1,
                },
                &Argon2Params::MAX,
            ) {
                return Err(CryptoError::Unsupported(
                    "argon2 parameters out of range".into(),
                ));
            }
            derive(argon2_ikm(pass, &salt, p)?.as_ref(), &salt)?
        }
        (KdfParams::Hkdf { .. }, BackupSecret::Passphrase(_))
        | (KdfParams::Argon2id { .. }, BackupSecret::RecoveryKey(_)) => {
            return Err(CryptoError::WrongKey);
        }
    };
    if !ct_eq(&keys.check_value, &check) {
        return Err(CryptoError::WrongKey);
    }
    let cipher = Aes256Gcm::new_from_slice(keys.enc.as_ref())
        .map_err(|_| CryptoError::Internal("AES key length".into()))?;
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: ciphertext,
                    aad: &aad(version, &params)?,
                },
            )
            .map_err(|_| CryptoError::Integrity)?,
    );
    Ok(serde_json::from_slice(&plaintext)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_key_display_roundtrip() {
        let rk = RecoveryKey::generate().unwrap();
        let s = rk.to_display_string();
        assert!(s.split(' ').all(|g| (1..=4).contains(&g.len())));
        let parsed = RecoveryKey::parse(&s).unwrap();
        assert_eq!(parsed.as_bytes(), rk.as_bytes());
        // whitespace / dashes are ignored
        let squashed: String = s.chars().filter(|c| *c != ' ').collect();
        assert_eq!(
            RecoveryKey::parse(&squashed).unwrap().as_bytes(),
            rk.as_bytes()
        );
        let dashed = s.replace(' ', "-");
        assert_eq!(
            RecoveryKey::parse(&dashed).unwrap().as_bytes(),
            rk.as_bytes()
        );
    }

    #[test]
    fn recovery_key_typo_detected() {
        let rk = RecoveryKey::from_bytes(&[7u8; 32]).unwrap();
        let s = rk.to_display_string().replace(' ', "");
        let mut chars: Vec<char> = s.chars().collect();
        let i = chars.len() / 2;
        chars[i] = if chars[i] == 'a' { 'b' } else { 'a' };
        let typo: String = chars.into_iter().collect();
        assert!(matches!(
            RecoveryKey::parse(&typo),
            Err(CryptoError::Malformed(_))
        ));
        assert!(RecoveryKey::parse("0OIl").is_err());
        assert!(RecoveryKey::parse("").is_err());
    }
}
