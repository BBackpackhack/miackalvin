//! PKCE (RFC 7636, S256) for desktop sign-in through the system browser.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use sha2::{Digest, Sha256};

/// A fresh `(verifier, challenge)` pair: 32 random bytes, base64url.
pub fn pair() -> (String, String) {
    let mut b = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut b);
    let verifier = URL_SAFE_NO_PAD.encode(b);
    let challenge = challenge(&verifier);
    (verifier, challenge)
}

pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn pair_is_random_and_matches() {
        let (v1, c1) = super::pair();
        let (v2, _) = super::pair();
        assert_ne!(v1, v2);
        assert_eq!(c1.len(), 43);
        assert_eq!(super::challenge(&v1), c1);
    }
}
