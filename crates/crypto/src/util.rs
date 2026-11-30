//! Small internal helpers: randomness, constant-time comparison, base64.

use crate::error::{CryptoError, Result};
use base64::Engine as _;
use rand::RngCore as _;
use subtle::ConstantTimeEq as _;

/// Fill a fixed-size array from the OS CSPRNG (WebCrypto on wasm).
pub(crate) fn random_array<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0u8; N];
    rand::rngs::OsRng
        .try_fill_bytes(&mut out)
        .map_err(|e| CryptoError::Internal(format!("OS randomness unavailable: {e}")))?;
    Ok(out)
}

/// Constant-time equality (length is not secret).
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(crate) fn unb64(s: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(s.as_bytes())
        .map_err(|e| CryptoError::Malformed(format!("base64: {e}")))
}

/// Convert a byte slice to a fixed-size array or fail with `what`.
pub(crate) fn to_array<const N: usize>(bytes: &[u8], what: &'static str) -> Result<[u8; N]> {
    <[u8; N]>::try_from(bytes).map_err(|_| CryptoError::InvalidKey(what))
}
