//! Device identities (MLS credential keys) and cross-signing master keys.
//!
//! * A device owns one Ed25519 signing key. Its public half is the
//!   `identity_key` registered with the server (`RegisterDeviceRequest`) and is
//!   also the MLS leaf signature key, so "the device the server told me about"
//!   and "the MLS member" are cryptographically the same thing.
//! * The MLS `BasicCredential` identity encodes `(user_id, device_id)`
//!   ([`CredentialIdentity`]), so every MLS sender is attributable.
//! * Each user has one Ed25519 **master key** that signs their device identity
//!   keys (`cross_signature`). Verifying a user (safety number / QR) means
//!   verifying their master key; every device it signed is then trusted.
//!
//! Because the server assigns the `DeviceId` *after* registration, key
//! generation is two-step: [`DeviceKey::generate`] → register →
//! [`DeviceKey::bind`] with the returned id.

use crate::error::{CryptoError, Result};
use crate::util::{random_array, to_array};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::ids::{DeviceId, UserId};
use miackalvin_proto::models::{CrossSigningKey, Device};
use miackalvin_proto::rest::{RegisterDeviceRequest, SetCrossSigningRequest};
use openmls::prelude::{BasicCredential, Credential, CredentialType, CredentialWithKey};
use openmls_traits::signatures::{Signer, SignerError};
use openmls_traits::types::SignatureScheme;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;
use zeroize::{Zeroize as _, Zeroizing};

/// Length of an Ed25519 public key.
pub const PUBLIC_KEY_LEN: usize = 32;
/// Length of an Ed25519 signature.
pub const SIGNATURE_LEN: usize = 64;

/// Domain separator for device cross-signatures.
const CROSS_SIGN_DOMAIN: &[u8] = b"miackalvin/v1/cross-sign/device";
/// Version byte of the credential identity encoding.
const CREDENTIAL_VERSION: u8 = 1;
/// Version byte of [`DeviceIdentity::to_bytes`].
const DEVICE_IDENTITY_VERSION: u8 = 1;

fn signing_key_from_seed(seed: &[u8]) -> Result<SigningKey> {
    let mut arr: [u8; 32] = to_array(seed, "Ed25519 secret key must be 32 bytes")?;
    let key = SigningKey::from_bytes(&arr);
    arr.zeroize();
    Ok(key)
}

fn generate_signing_key() -> Result<SigningKey> {
    let seed = Zeroizing::new(random_array::<32>()?);
    Ok(SigningKey::from_bytes(&seed))
}

fn verifying_key(bytes: &[u8]) -> Result<VerifyingKey> {
    let arr: [u8; PUBLIC_KEY_LEN] = to_array(bytes, "Ed25519 public key must be 32 bytes")?;
    VerifyingKey::from_bytes(&arr).map_err(|_| CryptoError::InvalidKey("invalid Ed25519 point"))
}

/// Verify an Ed25519 signature (strict: rejects malleable / small-order forms).
pub(crate) fn verify_ed25519(public: &[u8], message: &[u8], signature: &[u8]) -> Result<()> {
    let vk = verifying_key(public)?;
    let sig: [u8; SIGNATURE_LEN] = to_array(signature, "Ed25519 signature must be 64 bytes")
        .map_err(|_| CryptoError::BadSignature)?;
    vk.verify_strict(message, &Signature::from_bytes(&sig))
        .map_err(|_| CryptoError::BadSignature)
}

/// Short human-readable fingerprint of a public key (for device lists):
/// first 16 bytes of SHA-256, hex, in groups of 4.
pub fn key_fingerprint(public_key: &[u8]) -> String {
    let digest = Sha256::digest(public_key);
    let hex: Vec<String> = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    hex.chunks(2)
        .map(|c| c.concat())
        .collect::<Vec<_>>()
        .join(" ")
}

// ─── credential identity ───────────────────────────────────────────────────

/// The `(user, device)` pair carried in every MLS `BasicCredential`.
///
/// Encoding: `0x01 || user_id (16 bytes) || device_id (16 bytes)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CredentialIdentity {
    pub user_id: UserId,
    pub device_id: DeviceId,
}

impl CredentialIdentity {
    /// Encoded length in bytes.
    pub const ENCODED_LEN: usize = 33;

    pub fn new(user_id: UserId, device_id: DeviceId) -> Self {
        Self { user_id, device_id }
    }

    pub fn to_bytes(&self) -> [u8; Self::ENCODED_LEN] {
        let mut out = [0u8; Self::ENCODED_LEN];
        out[0] = CREDENTIAL_VERSION;
        out[1..17].copy_from_slice(self.user_id.0.as_bytes());
        out[17..33].copy_from_slice(self.device_id.0.as_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != Self::ENCODED_LEN {
            return Err(CryptoError::InvalidCredential(format!(
                "identity must be {} bytes, got {}",
                Self::ENCODED_LEN,
                bytes.len()
            )));
        }
        if bytes[0] != CREDENTIAL_VERSION {
            return Err(CryptoError::InvalidCredential(format!(
                "unsupported identity version {}",
                bytes[0]
            )));
        }
        let user = Uuid::from_slice(&bytes[1..17])
            .map_err(|e| CryptoError::InvalidCredential(e.to_string()))?;
        let device = Uuid::from_slice(&bytes[17..33])
            .map_err(|e| CryptoError::InvalidCredential(e.to_string()))?;
        Ok(Self {
            user_id: UserId(user),
            device_id: DeviceId(device),
        })
    }

    /// Parse an MLS credential (must be a `Basic` credential in our format).
    pub(crate) fn from_credential(credential: &Credential) -> Result<Self> {
        if credential.credential_type() != CredentialType::Basic {
            return Err(CryptoError::InvalidCredential(
                "only basic credentials are accepted".into(),
            ));
        }
        Self::from_bytes(credential.serialized_content())
    }

    pub(crate) fn to_credential(self) -> Credential {
        BasicCredential::new(self.to_bytes().to_vec()).into()
    }
}

impl std::fmt::Display for CredentialIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.user_id, self.device_id)
    }
}

// ─── device keys ───────────────────────────────────────────────────────────

/// A device signing key not yet bound to a server-assigned [`DeviceId`].
pub struct DeviceKey {
    key: SigningKey,
}

impl DeviceKey {
    /// Generate a fresh Ed25519 device key.
    pub fn generate() -> Result<Self> {
        Ok(Self {
            key: generate_signing_key()?,
        })
    }

    /// Restore from the 32-byte secret seed.
    pub fn from_secret_bytes(seed: &[u8]) -> Result<Self> {
        Ok(Self {
            key: signing_key_from_seed(seed)?,
        })
    }

    /// The 32-byte secret seed (handle with care).
    pub fn secret_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.key.to_bytes())
    }

    /// Public identity key (`RegisterDeviceRequest::identity_key`).
    pub fn public_key(&self) -> [u8; PUBLIC_KEY_LEN] {
        self.key.verifying_key().to_bytes()
    }

    /// Build the registration request, cross-signed by `master` if given.
    pub fn register_request(
        &self,
        name: impl Into<String>,
        user_id: UserId,
        master: Option<&MasterKey>,
    ) -> RegisterDeviceRequest {
        let identity_key = self.public_key();
        RegisterDeviceRequest {
            name: name.into(),
            identity_key: Bytes(identity_key.to_vec()),
            cross_signature: master
                .map(|m| Bytes(m.sign_device_key(user_id, &identity_key).to_vec())),
        }
    }

    /// Bind to the ids the server assigned on registration.
    pub fn bind(self, user_id: UserId, device_id: DeviceId) -> DeviceIdentity {
        DeviceIdentity {
            user_id,
            device_id,
            key: self.key,
        }
    }
}

impl std::fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceKey")
            .field("public", &key_fingerprint(&self.public_key()))
            .finish_non_exhaustive()
    }
}

/// A device's long-term identity: `(user, device)` plus its Ed25519 signing key.
///
/// Implements openmls' [`Signer`], so it is used directly as the MLS signer.
pub struct DeviceIdentity {
    user_id: UserId,
    device_id: DeviceId,
    key: SigningKey,
}

impl DeviceIdentity {
    /// Wrap an existing key (equivalent to [`DeviceKey::bind`]).
    pub fn new(user_id: UserId, device_id: DeviceId, key: DeviceKey) -> Self {
        key.bind(user_id, device_id)
    }

    /// Generate a fresh identity for already-known ids (mostly for tests).
    pub fn generate(user_id: UserId, device_id: DeviceId) -> Result<Self> {
        Ok(DeviceKey::generate()?.bind(user_id, device_id))
    }

    pub fn user_id(&self) -> UserId {
        self.user_id
    }

    pub fn device_id(&self) -> DeviceId {
        self.device_id
    }

    pub fn credential_identity(&self) -> CredentialIdentity {
        CredentialIdentity::new(self.user_id, self.device_id)
    }

    /// Public identity key (= MLS leaf signature key).
    pub fn public_key(&self) -> [u8; PUBLIC_KEY_LEN] {
        self.key.verifying_key().to_bytes()
    }

    /// Serialise for persistence: `0x01 || user (16) || device (16) || seed (32)`.
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(65));
        out.push(DEVICE_IDENTITY_VERSION);
        out.extend_from_slice(self.user_id.0.as_bytes());
        out.extend_from_slice(self.device_id.0.as_bytes());
        out.extend_from_slice(self.key.as_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != 65 {
            return Err(CryptoError::InvalidKey(
                "device identity blob must be 65 bytes",
            ));
        }
        if bytes[0] != DEVICE_IDENTITY_VERSION {
            return Err(CryptoError::Unsupported(format!(
                "device identity version {}",
                bytes[0]
            )));
        }
        let user =
            Uuid::from_slice(&bytes[1..17]).map_err(|e| CryptoError::Malformed(e.to_string()))?;
        let device =
            Uuid::from_slice(&bytes[17..33]).map_err(|e| CryptoError::Malformed(e.to_string()))?;
        Ok(Self {
            user_id: UserId(user),
            device_id: DeviceId(device),
            key: signing_key_from_seed(&bytes[33..65])?,
        })
    }

    pub(crate) fn credential_with_key(&self) -> CredentialWithKey {
        CredentialWithKey {
            credential: self.credential_identity().to_credential(),
            signature_key: self.public_key().to_vec().into(),
        }
    }
}

impl Signer for DeviceIdentity {
    fn sign(&self, payload: &[u8]) -> std::result::Result<Vec<u8>, SignerError> {
        Ok(self.key.sign(payload).to_bytes().to_vec())
    }

    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}

impl std::fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .field("public", &key_fingerprint(&self.public_key()))
            .finish_non_exhaustive()
    }
}

// ─── cross-signing ─────────────────────────────────────────────────────────

fn cross_sign_message(user_id: UserId, identity_key: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(CROSS_SIGN_DOMAIN.len() + 16 + identity_key.len());
    msg.extend_from_slice(CROSS_SIGN_DOMAIN);
    msg.extend_from_slice(user_id.0.as_bytes());
    msg.extend_from_slice(identity_key);
    msg
}

/// A user's cross-signing master key (Ed25519).
///
/// Signs `"miackalvin/v1/cross-sign/device" || user_id || identity_key`. The
/// device id is not covered because it is assigned by the server *after* the
/// signature is produced; binding to the user id stops a signature for one
/// user's device being replayed onto another user.
pub struct MasterKey {
    key: SigningKey,
}

impl MasterKey {
    pub fn generate() -> Result<Self> {
        Ok(Self {
            key: generate_signing_key()?,
        })
    }

    /// Restore from the 32-byte secret seed.
    pub fn from_bytes(seed: &[u8]) -> Result<Self> {
        Ok(Self {
            key: signing_key_from_seed(seed)?,
        })
    }

    /// The 32-byte secret seed (store only inside encrypted backups).
    pub fn to_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.key.to_bytes())
    }

    /// Public master key (`SetCrossSigningRequest::master_key`).
    pub fn public_key(&self) -> [u8; PUBLIC_KEY_LEN] {
        self.key.verifying_key().to_bytes()
    }

    fn sign_device_key(
        &self,
        user_id: UserId,
        identity_key: &[u8; PUBLIC_KEY_LEN],
    ) -> [u8; SIGNATURE_LEN] {
        self.key
            .sign(&cross_sign_message(user_id, identity_key))
            .to_bytes()
    }

    /// Cross-sign a device identity key belonging to `user_id`.
    pub fn sign_device(&self, user_id: UserId, identity_key: &[u8]) -> Result<[u8; SIGNATURE_LEN]> {
        let key: [u8; PUBLIC_KEY_LEN] = to_array(identity_key, "identity key must be 32 bytes")?;
        // Refuse to sign garbage that isn't a valid point.
        verifying_key(&key)?;
        Ok(self.sign_device_key(user_id, &key))
    }

    /// Verify a cross-signature against this master key.
    pub fn verify_device(
        &self,
        user_id: UserId,
        identity_key: &[u8],
        signature: &[u8],
    ) -> Result<()> {
        verify_device_signature(&self.public_key(), user_id, identity_key, signature)
    }

    /// Build a `SetCrossSigningRequest` publishing this master key and
    /// (re-)signing the given devices (which the caller has decided to trust).
    pub fn cross_signing_request(
        &self,
        user_id: UserId,
        devices: &[Device],
    ) -> Result<SetCrossSigningRequest> {
        let device_signatures = devices
            .iter()
            .map(|d| {
                if d.user_id != user_id {
                    return Err(CryptoError::Malformed(format!(
                        "device {} belongs to another user",
                        d.id
                    )));
                }
                Ok((
                    d.id,
                    Bytes(
                        self.sign_device(user_id, d.identity_key.as_slice())?
                            .to_vec(),
                    ),
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(SetCrossSigningRequest {
            master_key: Bytes(self.public_key().to_vec()),
            device_signatures,
        })
    }
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterKey")
            .field("public", &key_fingerprint(&self.public_key()))
            .finish_non_exhaustive()
    }
}

/// Verify that `signature` is `master_public`'s cross-signature over
/// `identity_key` for `user_id`.
pub fn verify_device_signature(
    master_public: &[u8],
    user_id: UserId,
    identity_key: &[u8],
    signature: &[u8],
) -> Result<()> {
    if identity_key.len() != PUBLIC_KEY_LEN {
        return Err(CryptoError::InvalidKey("identity key must be 32 bytes"));
    }
    verify_ed25519(
        master_public,
        &cross_sign_message(user_id, identity_key),
        signature,
    )
}

/// Verify a server-provided [`Device`] record against the owner's
/// [`CrossSigningKey`]. Fails with [`CryptoError::BadSignature`] if the
/// device is unsigned, belongs to another user, or the signature is invalid.
///
/// Note this only proves the device is signed by *the master key the server
/// returned*; the master key itself must be verified out of band (see
/// [`crate::verify`]) before the device is truly trusted.
pub fn verify_device(device: &Device, master: &CrossSigningKey) -> Result<()> {
    if device.user_id != master.user_id {
        return Err(CryptoError::BadSignature);
    }
    let sig = device
        .cross_signature
        .as_ref()
        .ok_or(CryptoError::BadSignature)?;
    verify_device_signature(
        master.master_key.as_slice(),
        device.user_id,
        device.identity_key.as_slice(),
        sig.as_slice(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_identity_roundtrip() {
        let id = CredentialIdentity::new(UserId::new(), DeviceId::new());
        let bytes = id.to_bytes();
        assert_eq!(CredentialIdentity::from_bytes(&bytes).unwrap(), id);
        let cred = id.to_credential();
        assert_eq!(CredentialIdentity::from_credential(&cred).unwrap(), id);
        assert!(CredentialIdentity::from_bytes(&bytes[..32]).is_err());
        let mut bad = bytes;
        bad[0] = 9;
        assert!(CredentialIdentity::from_bytes(&bad).is_err());
    }

    #[test]
    fn device_identity_roundtrip() {
        let id = DeviceIdentity::generate(UserId::new(), DeviceId::new()).unwrap();
        let restored = DeviceIdentity::from_bytes(&id.to_bytes()).unwrap();
        assert_eq!(restored.public_key(), id.public_key());
        assert_eq!(restored.user_id(), id.user_id());
        assert_eq!(restored.device_id(), id.device_id());
        let sig = id.sign(b"hello").unwrap();
        verify_ed25519(&restored.public_key(), b"hello", &sig).unwrap();
        assert!(DeviceIdentity::from_bytes(&[0u8; 10]).is_err());
    }

    #[test]
    fn master_key_roundtrip_and_debug_redacts() {
        let m = MasterKey::generate().unwrap();
        let m2 = MasterKey::from_bytes(m.to_bytes().as_ref()).unwrap();
        assert_eq!(m.public_key(), m2.public_key());
        let dbg = format!("{m:?}");
        assert!(!dbg.contains(&format!("{:?}", m.to_bytes().as_ref())));
    }

    #[test]
    fn fingerprint_format() {
        let fp = key_fingerprint(&[1u8; 32]);
        assert_eq!(fp.split(' ').count(), 8);
        assert!(fp.split(' ').all(|g| g.len() == 4));
    }
}
