//! Attachment encryption for E2EE channels.
//!
//! Files are encrypted client-side with a fresh random AES-256-GCM key and
//! nonce, uploaded as `UploadKind::EncryptedAttachment`, and the key material
//! travels inside the MLS-encrypted [`E2eeMessageBody`](miackalvin_proto::models::E2eeMessageBody)
//! as an [`E2eeAttachment`]. `sha256` is over the *ciphertext*, so a download
//! can be integrity-checked before decryption. The server never sees keys.
//!
//! Flow: [`encrypt_attachment`] → upload `ciphertext` → build the
//! [`E2eeAttachment`] with [`EncryptedFile::to_attachment`] using the upload's
//! `key` → send. Receiving: download `media/{key}` → [`decrypt_attachment`].

use crate::error::{CryptoError, Result};
use crate::util::{ct_eq, random_array, to_array};
use aes_gcm::aead::{Aead as _, KeyInit as _, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::models::E2eeAttachment;
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

/// Fixed associated data binding ciphertexts to this use.
const AAD: &[u8] = b"miackalvin/v1/attachment";

/// Output of [`encrypt_attachment`].
pub struct EncryptedFile {
    /// Upload this.
    pub ciphertext: Vec<u8>,
    pub aes_key: Zeroizing<[u8; 32]>,
    pub nonce: [u8; 12],
    /// SHA-256 of `ciphertext`.
    pub sha256: [u8; 32],
    /// Size of the original plaintext.
    pub plaintext_size: u64,
}

impl std::fmt::Debug for EncryptedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptedFile")
            .field("ciphertext_len", &self.ciphertext.len())
            .field("plaintext_size", &self.plaintext_size)
            .finish_non_exhaustive()
    }
}

impl EncryptedFile {
    /// Build the attachment record for the message body once the ciphertext
    /// has been uploaded under `key` (`UploadResponse::key`). `size` is the
    /// plaintext size.
    pub fn to_attachment(
        &self,
        key: impl Into<String>,
        filename: impl Into<String>,
        content_type: impl Into<String>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> E2eeAttachment {
        E2eeAttachment {
            key: key.into(),
            filename: filename.into(),
            content_type: content_type.into(),
            size: self.plaintext_size,
            aes_key: Bytes(self.aes_key.to_vec()),
            nonce: Bytes(self.nonce.to_vec()),
            sha256: Bytes(self.sha256.to_vec()),
            width,
            height,
        }
    }
}

/// Encrypt a file with a fresh key.
pub fn encrypt_attachment(plaintext: &[u8]) -> Result<EncryptedFile> {
    let aes_key = Zeroizing::new(random_array::<32>()?);
    let nonce = random_array::<12>()?;
    let cipher = Aes256Gcm::new_from_slice(aes_key.as_ref())
        .map_err(|_| CryptoError::Internal("AES key length".into()))?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad: AAD,
            },
        )
        .map_err(|_| CryptoError::Internal("AES-GCM encryption failed".into()))?;
    let sha256: [u8; 32] = Sha256::digest(&ciphertext).into();
    Ok(EncryptedFile {
        ciphertext,
        aes_key,
        nonce,
        sha256,
        plaintext_size: plaintext.len() as u64,
    })
}

/// Check only the ciphertext hash (e.g. to reject a corrupted download early).
pub fn verify_attachment_hash(ciphertext: &[u8], meta: &E2eeAttachment) -> Result<()> {
    let digest = Sha256::digest(ciphertext);
    if ct_eq(digest.as_slice(), meta.sha256.as_slice()) {
        Ok(())
    } else {
        Err(CryptoError::Integrity)
    }
}

/// Verify the ciphertext hash and the GCM tag, then return the plaintext.
pub fn decrypt_attachment(ciphertext: &[u8], meta: &E2eeAttachment) -> Result<Zeroizing<Vec<u8>>> {
    verify_attachment_hash(ciphertext, meta)?;
    let key: Zeroizing<[u8; 32]> = Zeroizing::new(to_array(
        meta.aes_key.as_slice(),
        "attachment key must be 32 bytes",
    )?);
    let nonce: [u8; 12] = to_array(meta.nonce.as_slice(), "attachment nonce must be 12 bytes")?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref())
        .map_err(|_| CryptoError::Internal("AES key length".into()))?;
    cipher
        .decrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: ciphertext,
                aad: AAD,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| CryptoError::Integrity)
}
