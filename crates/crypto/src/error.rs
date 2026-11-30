//! Error type shared by every module of the crate.

use miackalvin_proto::ids::{ChannelId, DeviceId, UserId};

/// Result alias used throughout the crate.
pub type Result<T, E = CryptoError> = std::result::Result<T, E>;

/// Everything that can go wrong in `miackalvin-crypto`.
///
/// Variants are deliberately coarse for raw cryptographic failures (we never
/// want to leak *why* a MAC failed), but fine-grained for protocol-state
/// problems the client has to react to (e.g. [`CryptoError::FutureEpoch`]
/// means "fetch handshakes and retry").
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CryptoError {
    /// Key bytes have the wrong length / encoding.
    #[error("invalid key material: {0}")]
    InvalidKey(&'static str),

    /// A signature (cross-signing, QR payload, ...) did not verify.
    #[error("signature verification failed")]
    BadSignature,

    /// Input could not be parsed.
    #[error("malformed input: {0}")]
    Malformed(String),

    /// An MLS credential is not a valid Miackalvin `(user, device)` credential.
    #[error("invalid credential: {0}")]
    InvalidCredential(String),

    /// A key package's credential does not match the identity it was claimed for.
    #[error(
        "key package identity mismatch: claimed {claimed_user}/{claimed_device}, \
         credential says {actual_user}/{actual_device}"
    )]
    IdentityMismatch {
        claimed_user: UserId,
        claimed_device: DeviceId,
        actual_user: UserId,
        actual_device: DeviceId,
    },

    /// A key package's signature key differs from the device's registered identity key.
    #[error("identity key of device {0} does not match its registered key")]
    IdentityKeyMismatch(DeviceId),

    /// The claimed device is not in the provided (trusted) device list.
    #[error("device {0} is not in the trusted device list")]
    UnknownDevice(DeviceId),

    /// The sender recorded in the envelope does not match the authenticated MLS sender.
    #[error("sender device mismatch: envelope says {claimed}, MLS credential says {actual}")]
    SenderMismatch { claimed: DeviceId, actual: DeviceId },

    /// No local MLS group for this channel.
    #[error("no E2EE group for channel {0}")]
    UnknownGroup(ChannelId),

    /// `create_group` on a channel that already has local group state.
    #[error("E2EE group for channel {0} already exists")]
    GroupExists(ChannelId),

    /// We were removed from the group (or never fully joined it).
    #[error("this device is no longer a member of the E2EE group for channel {0}")]
    NotMember(ChannelId),

    /// The device is already a member of the group.
    #[error("device {0} is already a member of the group")]
    AlreadyMember(DeviceId),

    /// A commit created by this device is awaiting the server's verdict.
    #[error("channel {0} has a commit pending server acceptance")]
    PendingCommit(ChannelId),

    /// `on_commit_accepted` without a pending commit.
    #[error("channel {0} has no pending commit")]
    NoPendingCommit(ChannelId),

    /// Nothing matched the removal request.
    #[error("no matching members to remove")]
    NothingToRemove,

    /// MLS does not let a member remove itself via commit; use `forget_group`.
    #[error("a device cannot remove itself from a group by commit")]
    CannotRemoveSelf,

    /// The message belongs to an epoch this device has not reached yet:
    /// fetch and apply pending handshakes, then retry.
    #[error("message for epoch {message} but group {channel_id} is at epoch {current}")]
    FutureEpoch {
        channel_id: ChannelId,
        current: u64,
        message: u64,
    },

    /// The key for this message no longer exists: it is from an epoch before
    /// we joined, older than the retained past-epoch window, or too far out
    /// of order within its epoch. This is forward secrecy at work.
    #[error("keys for epoch {epoch} of channel {channel_id} are not available")]
    EpochUnavailable { channel_id: ChannelId, epoch: u64 },

    /// This exact ciphertext was already decrypted (its key was deleted
    /// afterwards). Use the cached plaintext.
    #[error("message was already decrypted")]
    AlreadyDecrypted,

    /// MLS can't decrypt a device's own application messages; use the plaintext cache.
    #[error("cannot decrypt a message sent by this device")]
    OwnMessage,

    /// Local state no longer matches the server's ordered log; the group must be re-joined.
    #[error("group state out of sync: {0}")]
    Desync(String),

    /// MLS-level failure (validation, decryption, ...).
    #[error("MLS error: {0}")]
    Mls(String),

    /// Ciphertext failed authentication (attachments, backups).
    #[error("integrity check failed")]
    Integrity,

    /// Wrong recovery key or passphrase for a key backup.
    #[error("wrong recovery key or passphrase")]
    WrongKey,

    /// Encoded data has an unsupported version / algorithm.
    #[error("unsupported: {0}")]
    Unsupported(String),

    /// Ciphertext exceeds the server's size limit.
    #[error("ciphertext of {size} bytes exceeds limit of {max} bytes")]
    TooLarge { size: usize, max: usize },

    /// Storage provider / snapshot failure.
    #[error("storage error: {0}")]
    Storage(String),

    /// (De)serialisation failure.
    #[error("serialization error: {0}")]
    Serialization(String),

    /// Randomness / primitive failure (should not happen).
    #[error("internal crypto failure: {0}")]
    Internal(String),
}

/// Map any displayable error into [`CryptoError::Mls`] with context.
pub(crate) fn mls_err<E: std::fmt::Display>(
    context: &'static str,
) -> impl FnOnce(E) -> CryptoError {
    move |e| CryptoError::Mls(format!("{context}: {e}"))
}

impl From<serde_json::Error> for CryptoError {
    fn from(e: serde_json::Error) -> Self {
        CryptoError::Serialization(e.to_string())
    }
}

impl From<tls_codec::Error> for CryptoError {
    fn from(e: tls_codec::Error) -> Self {
        CryptoError::Malformed(format!("TLS codec: {e}"))
    }
}
