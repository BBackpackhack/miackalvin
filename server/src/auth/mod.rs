//! Authentication primitives: passwords, session tokens, TOTP, at-rest secret
//! encryption, and the [`Auth`] request extractor.

mod extract;
pub mod password;
pub mod session;
pub mod totp;

pub use extract::{Auth, CSRF_COOKIE, CSRF_HEADER, MaybeAuth, SESSION_COOKIE};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use sha2::{Digest, Sha256};

/// AES-256-GCM box keyed from the instance secret. Output = nonce ‖ ciphertext.
pub struct SecretBox {
    cipher: Aes256Gcm,
    /// Raw derived key material for other HMAC uses (TURN credentials, …).
    hmac_key: [u8; 32],
}

impl SecretBox {
    pub fn from_secret(secret: &[u8]) -> Self {
        let enc_key = Sha256::new()
            .chain_update(b"miackalvin:enc:v1")
            .chain_update(secret)
            .finalize();
        let mac_key = Sha256::new()
            .chain_update(b"miackalvin:mac:v1")
            .chain_update(secret)
            .finalize();
        let mut hmac_key = [0u8; 32];
        hmac_key.copy_from_slice(&mac_key);
        Self {
            cipher: Aes256Gcm::new_from_slice(&enc_key).expect("32-byte key"),
            hmac_key,
        }
    }

    pub fn seal(&self, plaintext: &[u8]) -> Vec<u8> {
        let nonce_bytes = crate::util::random_bytes(12);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let mut out = nonce_bytes.clone();
        out.extend(
            self.cipher
                .encrypt(nonce, plaintext)
                .expect("encryption cannot fail"),
        );
        out
    }

    pub fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        if sealed.len() < 12 + 16 {
            return None;
        }
        let (n, ct) = sealed.split_at(12);
        self.cipher.decrypt(Nonce::from_slice(n), ct).ok()
    }

    pub fn hmac_sha256(&self, data: &[u8]) -> Vec<u8> {
        use hmac::{Hmac, Mac};
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&self.hmac_key).expect("hmac key");
        m.update(data);
        m.finalize().into_bytes().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_box_roundtrip_and_tamper() {
        let b = SecretBox::from_secret(b"k");
        let s = b.seal(b"hello");
        assert_eq!(b.open(&s).unwrap(), b"hello");
        let mut t = s.clone();
        *t.last_mut().unwrap() ^= 1;
        assert!(b.open(&t).is_none());
        assert!(SecretBox::from_secret(b"other").open(&s).is_none());
    }
}
