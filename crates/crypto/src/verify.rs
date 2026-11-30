//! User verification: safety numbers and QR payloads over cross-signing master keys.
//!
//! Each party's fingerprint is Signal-style iterated hashing:
//! `h = SHA-512(version || master_key || user_id)`, then 5200 rounds of
//! `h = SHA-512(h || master_key)`. The first 30 bytes give 30 digits (six
//! 5-byte chunks, each `mod 100000`). The safety number is both parties'
//! 30 digits concatenated in a canonical order (sorted by user id), so both
//! sides see **the same 60 digits** (12 groups of 5). It changes whenever
//! either master key changes.
//!
//! The QR payload (`b"MKV" || 0x01 || user_a || fp_a || user_b || fp_b`,
//! canonical order, 32-byte fingerprints) is identical on both sides too:
//! the scanner compares it with its own computation via
//! [`SafetyNumber::verify_qr`].

use crate::error::{CryptoError, Result};
use crate::identity::PUBLIC_KEY_LEN;
use crate::util::ct_eq;
use miackalvin_proto::ids::UserId;
use miackalvin_proto::models::CrossSigningKey;
use sha2::{Digest as _, Sha512};

const FINGERPRINT_VERSION: [u8; 2] = [0, 1];
const ITERATIONS: usize = 5200;
const QR_MAGIC: &[u8; 3] = b"MKV";
const QR_VERSION: u8 = 1;
/// Length of [`SafetyNumber::qr_payload`].
pub const QR_PAYLOAD_LEN: usize = 4 + 2 * (16 + 32);

#[derive(Clone, PartialEq, Eq)]
struct Party {
    user_id: UserId,
    fingerprint: [u8; 64],
}

fn party(user_id: UserId, master_key: &[u8]) -> Result<Party> {
    if master_key.len() != PUBLIC_KEY_LEN {
        return Err(CryptoError::InvalidKey("master key must be 32 bytes"));
    }
    let mut h = Sha512::new();
    h.update(FINGERPRINT_VERSION);
    h.update(master_key);
    h.update(user_id.0.as_bytes());
    let mut digest: [u8; 64] = h.finalize().into();
    for _ in 0..ITERATIONS {
        let mut h = Sha512::new();
        h.update(digest);
        h.update(master_key);
        digest = h.finalize().into();
    }
    Ok(Party {
        user_id,
        fingerprint: digest,
    })
}

fn thirty_digits(fp: &[u8; 64]) -> String {
    let mut out = String::with_capacity(30);
    for chunk in fp[..30].chunks(5) {
        let n = chunk.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
        out.push_str(&format!("{:05}", n % 100_000));
    }
    out
}

/// A safety number between two users (order-independent).
#[derive(Clone, PartialEq, Eq)]
pub struct SafetyNumber {
    digits: String,
    first: Party,
    second: Party,
}

impl SafetyNumber {
    /// Compute from both users' ids and cross-signing master public keys.
    /// Argument order does not matter.
    pub fn compute(
        user_a: UserId,
        master_key_a: &[u8],
        user_b: UserId,
        master_key_b: &[u8],
    ) -> Result<Self> {
        let a = party(user_a, master_key_a)?;
        let b = party(user_b, master_key_b)?;
        let (first, second) = if (a.user_id, a.fingerprint) <= (b.user_id, b.fingerprint) {
            (a, b)
        } else {
            (b, a)
        };
        let mut digits = thirty_digits(&first.fingerprint);
        digits.push_str(&thirty_digits(&second.fingerprint));
        Ok(Self {
            digits,
            first,
            second,
        })
    }

    /// Convenience over two `GET /users/{id}/cross-signing` responses.
    pub fn from_keys(a: &CrossSigningKey, b: &CrossSigningKey) -> Result<Self> {
        Self::compute(
            a.user_id,
            a.master_key.as_slice(),
            b.user_id,
            b.master_key.as_slice(),
        )
    }

    /// The 60 digits without separators.
    pub fn digits(&self) -> &str {
        &self.digits
    }

    /// 12 groups of 5 digits (for display, e.g. in a 3×4 grid).
    pub fn groups(&self) -> Vec<&str> {
        (0..12).map(|i| &self.digits[i * 5..i * 5 + 5]).collect()
    }

    /// Compare against a number typed / read out by the user. Whitespace and
    /// other separators are ignored.
    pub fn matches(&self, input: &str) -> bool {
        let typed: String = input.chars().filter(char::is_ascii_digit).collect();
        ct_eq(typed.as_bytes(), self.digits.as_bytes())
    }

    /// Bytes to render as a QR code.
    pub fn qr_payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(QR_PAYLOAD_LEN);
        out.extend_from_slice(QR_MAGIC);
        out.push(QR_VERSION);
        for p in [&self.first, &self.second] {
            out.extend_from_slice(p.user_id.0.as_bytes());
            out.extend_from_slice(&p.fingerprint[..32]);
        }
        out
    }

    /// Verify a scanned QR payload against our own computation of the same
    /// pair. Succeeds only if both parties' keys match on both sides.
    pub fn verify_qr(&self, scanned: &[u8]) -> Result<()> {
        if scanned.len() != QR_PAYLOAD_LEN || &scanned[..3] != QR_MAGIC {
            return Err(CryptoError::Malformed("not a verification QR code".into()));
        }
        if scanned[3] != QR_VERSION {
            return Err(CryptoError::Unsupported(format!(
                "verification QR version {}",
                scanned[3]
            )));
        }
        if ct_eq(scanned, &self.qr_payload()) {
            Ok(())
        } else {
            Err(CryptoError::BadSignature)
        }
    }
}

impl std::fmt::Display for SafetyNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.groups().join(" "))
    }
}

impl std::fmt::Debug for SafetyNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SafetyNumber({self})")
    }
}
