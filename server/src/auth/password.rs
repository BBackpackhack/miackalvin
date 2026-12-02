//! Argon2id password hashing.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};

pub fn hasher(memory_kib: u32, iterations: u32) -> Argon2<'static> {
    let params = Params::new(memory_kib, iterations, 1, None).expect("valid argon2 params");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

pub fn hash(argon: &Argon2<'_>, password: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut rand::rngs::OsRng);
    Ok(argon
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("argon2: {e}"))?
        .to_string())
}

pub fn verify(argon: &Argon2<'_>, password: &str, phc: &str) -> bool {
    PasswordHash::new(phc).is_ok_and(|h| argon.verify_password(password.as_bytes(), &h).is_ok())
}

/// A precomputed hash used to equalise timing when the user doesn't exist.
///
/// The result is cached process-wide so the unknown-user login path costs
/// exactly one Argon2 *verification* — the same as a real user. Computing a
/// fresh hash on every call (hash + verify = two Argon2 operations) made the
/// unknown-user response measurably *slower* than a real one, which is itself a
/// username-enumeration timing oracle. See docs/security/pentest-2026-12.md
/// (MK-02). The first stored hash's parameters win; in practice every call
/// passes the same configured parameters, and [`warm_dummy_hash`] primes it at
/// startup so even the first login is equalised.
pub fn dummy_hash(argon: &Argon2<'_>) -> String {
    use std::sync::OnceLock;
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY
        .get_or_init(|| hash(argon, "dummy-password-for-timing").unwrap_or_default())
        .clone()
}

/// Prime the cached dummy hash so the very first unknown-user login is already
/// timing-equalised. Called once at startup.
pub fn warm_dummy_hash(memory_kib: u32, iterations: u32) {
    let _ = dummy_hash(&hasher(memory_kib, iterations));
}

/// Hash off the async runtime (argon2 is deliberately slow).
pub async fn hash_async(mem: u32, iters: u32, password: String) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || hash(&hasher(mem, iters), &password)).await?
}

pub async fn verify_async(mem: u32, iters: u32, password: String, phc: String) -> bool {
    tokio::task::spawn_blocking(move || verify(&hasher(mem, iters), &password, &phc))
        .await
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let a = hasher(1024, 1);
        let h = hash(&a, "correct horse").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify(&a, "correct horse", &h));
        assert!(!verify(&a, "wrong", &h));
        assert!(!verify(&a, "x", "not-a-hash"));
    }

    /// MK-02: the dummy hash must be precomputed once (so the unknown-user login
    /// path is a single verify), not recomputed on every call.
    #[test]
    fn dummy_hash_is_cached_and_valid() {
        let a = hasher(1024, 1);
        let first = dummy_hash(&a);
        let second = dummy_hash(&a);
        assert!(first.starts_with("$argon2id$"), "dummy hash must be a PHC");
        assert_eq!(first, second, "dummy hash must be cached, not recomputed");
        // It is a real hash that verifies — so verifying an arbitrary password
        // against it costs one full Argon2 verification (matching a real user).
        assert!(!verify(&a, "whatever", &first));
    }
}
