//! End-to-end encryption (MLS, RFC 9420) transport types. The server treats all
//! of these as opaque blobs; it only orders handshake messages per group.

use super::Timestamp;
use crate::bytes::Bytes;
use crate::ids::*;
use serde::{Deserialize, Serialize};

/// Ciphertext body of an E2EE message (an MLS `PrivateMessage`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EncryptedPayload {
    /// MLS group id (we use the channel id bytes).
    pub group_id: Bytes,
    pub epoch: u64,
    /// TLS-serialised `MlsMessageOut`.
    pub ciphertext: Bytes,
    /// Sending device (lets recipients pick the right credential quickly).
    pub sender_device: DeviceId,
}

/// The decrypted plaintext structure inside an [`EncryptedPayload`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct E2eeMessageBody {
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<E2eeAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<UserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker: Option<StickerId>,
    /// For edits: id of the message being replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_of: Option<MessageId>,
}

/// Attachment uploaded as AES-256-GCM ciphertext; key travels inside the MLS message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct E2eeAttachment {
    pub key: String,
    pub filename: String,
    pub content_type: String,
    pub size: u64,
    pub aes_key: Bytes,
    pub nonce: Bytes,
    pub sha256: Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// A registered device with its long-term identity key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: DeviceId,
    pub user_id: UserId,
    pub name: String,
    /// Ed25519 public signing key of the device (MLS credential key).
    pub identity_key: Bytes,
    /// Signature over `identity_key` by the user's master cross-signing key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cross_signature: Option<Bytes>,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<Timestamp>,
}

/// User's cross-signing master public key (all trusted devices are signed by it).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CrossSigningKey {
    pub user_id: UserId,
    pub master_key: Bytes,
    pub updated_at: Timestamp,
}

/// MLS handshake / application message relayed by the server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MlsEnvelope {
    /// Server-assigned monotonically increasing sequence within the group.
    pub seq: u64,
    pub group_id: Bytes,
    pub sender_device: DeviceId,
    pub kind: MlsEnvelopeKind,
    pub payload: Bytes,
    pub created_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MlsEnvelopeKind {
    /// Proposal or Commit — must be applied in `seq` order.
    Handshake,
    /// Welcome addressed to specific devices.
    Welcome,
    /// GroupInfo for external joins.
    GroupInfo,
}

/// Encrypted secret-storage backup (recovery-key protected).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyBackup {
    pub version: u32,
    /// Argon2id/HKDF parameters + salt, client-defined JSON.
    pub kdf_params: serde_json::Value,
    pub ciphertext: Bytes,
    pub updated_at: Timestamp,
}
