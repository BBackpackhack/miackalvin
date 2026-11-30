//! RFC 6238 TOTP (SHA-1, 6 digits, 30s) + recovery codes.

use totp_rs::{Algorithm, Secret, TOTP};

pub fn new_secret() -> Vec<u8> {
    crate::util::random_bytes(20)
}

pub fn build(secret: &[u8], account: &str, issuer: &str) -> anyhow::Result<TOTP> {
    TOTP::new(
        Algorithm::SHA1,
        6,
        1,
        30,
        secret.to_vec(),
        Some(issuer.to_string()),
        account.to_string(),
    )
    .map_err(|e| anyhow::anyhow!("totp: {e}"))
}

pub fn base32(secret: &[u8]) -> String {
    Secret::Raw(secret.to_vec()).to_encoded().to_string()
}

/// Verify allowing ±1 step of clock skew.
pub fn verify(secret: &[u8], code: &str) -> bool {
    let code = code.trim().replace(' ', "");
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    build(secret, "x", "x").is_ok_and(|t| t.check_current(&code).unwrap_or(false))
}

/// Generate 10 recovery codes `xxxx-xxxx`; returns (plaintext, sha256-hex).
pub fn recovery_codes() -> (Vec<String>, Vec<String>) {
    let plain: Vec<String> = (0..10)
        .map(|_| {
            let c = crate::util::random_code(8).to_lowercase();
            format!("{}-{}", &c[..4], &c[4..])
        })
        .collect();
    let hashed = plain.iter().map(|c| hash_recovery(c)).collect();
    (plain, hashed)
}

pub fn hash_recovery(code: &str) -> String {
    hex::encode(crate::util::sha256(code.trim().to_lowercase().as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totp_verifies_current_code() {
        let s = new_secret();
        let t = build(&s, "alice", "Miackalvin").unwrap();
        let code = t.generate_current().unwrap();
        assert!(verify(&s, &code));
        assert!(!verify(&s, "000000") || code == "000000");
        assert!(!verify(&s, "abc"));
    }
}
