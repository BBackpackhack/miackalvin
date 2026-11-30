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
pub fn dummy_hash(argon: &Argon2<'_>) -> String {
    hash(argon, "dummy-password-for-timing").unwrap_or_default()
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
}
