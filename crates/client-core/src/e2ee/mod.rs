//! End-to-end encryption.
//!
//! [`E2ee`] is the seam between the generic [`crate::Client`] and an MLS
//! implementation. [`E2eeManager`] is the real one (built on
//! `miackalvin-crypto`); [`NoE2ee`] is the default for bots, tools and tests
//! that don't need encryption: encrypted messages render as
//! [`crate::store::E2EE_PLACEHOLDER`] and sending to E2EE channels is refused.
//!
//! What the manager does (see [`manager`] for the protocol details):
//! * **device bootstrap** after READY: register a device identity (first
//!   device of an account also creates and publishes the cross-signing
//!   master key), keep ≥ 20 key packages on the server;
//! * **group lifecycle**: one MLS group per E2EE channel; the first device
//!   to open a channel creates it, member devices add newcomers / remove
//!   devices that lost access (races resolve through the server's
//!   one-commit-per-epoch 409);
//! * **messages**: encrypt outgoing bodies, decrypt incoming ones into the
//!   [`crate::store::Store`] (messages render decrypted transparently), a
//!   persistent plaintext cache (MLS can decrypt a ciphertext only once);
//! * **attachments** encrypted client-side, **key backup** with a recovery
//!   key / passphrase, **verification** (safety numbers) and key-change
//!   notices, all surfaced to the UI through [`crate::store::Store::e2ee`].
//!
//! Persistence goes through [`CryptoStore`] (IndexedDB + non-extractable
//! WebCrypto key on the web, plus the OS keychain on desktop).
//!
//! Implementations must be `Send + Sync`. The browser store keeps its JS
//! handles in thread-locals (wasm is single-threaded), so the types stay
//! plain data. On wasm the futures need not be `Send`.

mod cache;
pub mod manager;
pub mod storage;
mod trust;
#[cfg(target_arch = "wasm32")]
pub mod web;

pub use manager::{E2eeConfig, E2eeManager, RestoreReport, RestoreSecret};
#[cfg(not(target_arch = "wasm32"))]
pub use storage::FileCryptoStore;
pub use storage::{CryptoStore, MemoryCryptoStore};

use crate::error::{ClientError, Result};
use crate::http::{Http, ProgressFn, UploadFile};
use crate::store::SharedStore;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{
    Channel, E2eeAttachment, E2eeMessageBody, EncryptedPayload, Message, Timestamp,
};
use miackalvin_proto::rest::AttachmentRef;
use miackalvin_proto::{ChannelId, DeviceId, UserId};
use std::collections::HashMap;

/// What this device can do with end-to-end encryption.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum E2eeStatus {
    /// No E2EE support compiled in / available on this device.
    #[default]
    Unavailable,
    /// Loading keys / registering the device.
    Starting,
    /// Supported, but this device has no registered identity yet.
    NeedsSetup,
    Ready,
    /// Another tab of this browser already runs E2EE for this session.
    Locked,
    /// Setup failed (see [`E2eeView::detail`]).
    Failed,
}

/// Handles the manager needs from the client it is attached to.
#[derive(Clone)]
pub struct E2eeContext {
    pub http: Http,
    pub store: SharedStore,
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait E2ee: Send + Sync {
    fn status(&self) -> E2eeStatus;

    /// Downcast hook (the UI reaches the concrete [`E2eeManager`] through it).
    fn as_any(&self) -> &dyn std::any::Any;

    /// Called once by [`crate::Client::new`].
    fn attach(&self, _ctx: E2eeContext) {}

    /// Every gateway event, *after* it was applied to the store. Must not
    /// block: implementations spawn their own work.
    fn on_event(&self, _event: &Event) {}

    /// The client is going away (logout / account switch): stop background work.
    fn shutdown(&self) {}

    /// Encrypt a message body for an E2EE channel.
    async fn encrypt(&self, channel: &Channel, body: &E2eeMessageBody) -> Result<EncryptedPayload>;

    /// Decrypt `message.encrypted`. The error message is shown to the user.
    async fn decrypt(&self, channel: &Channel, message: &Message) -> Result<E2eeMessageBody>;

    /// The server accepted a message we encrypted (cache its plaintext).
    fn remember_sent(&self, _message: &Message, _body: &E2eeMessageBody) {}

    /// Attachment metadata (keys) for uploads made with
    /// [`E2ee::upload_attachment`], consumed when the message is sent.
    fn take_attachments(&self, _refs: &[AttachmentRef]) -> Vec<E2eeAttachment> {
        Vec::new()
    }

    /// Encrypt and upload a file for an E2EE channel.
    async fn upload_attachment(
        &self,
        _file: UploadFile,
        _progress: Option<ProgressFn>,
    ) -> Result<AttachmentRef> {
        Err(ClientError::E2ee(E2EE_DISABLED.into()))
    }

    /// A channel was just created / opened by the user: set up its group
    /// if nobody has yet.
    async fn prepare_channel(&self, _channel: ChannelId) {}
}

/// Default implementation: E2EE is not available on this device.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoE2ee;

pub const E2EE_DISABLED: &str = "E2EE is not yet enabled on this device";

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl E2ee for NoE2ee {
    fn status(&self) -> E2eeStatus {
        E2eeStatus::Unavailable
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn encrypt(&self, _: &Channel, _: &E2eeMessageBody) -> Result<EncryptedPayload> {
        Err(ClientError::E2ee(E2EE_DISABLED.into()))
    }

    async fn decrypt(&self, _: &Channel, _: &Message) -> Result<E2eeMessageBody> {
        Err(ClientError::E2ee(E2EE_DISABLED.into()))
    }
}

// ─── UI-facing state (mirrored into the store) ─────────────────────────────

/// Everything the UI shows about encryption. Lives in the store
/// ([`crate::store::Store::e2ee`], slice [`crate::store::Slices::E2EE`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct E2eeView {
    pub status: E2eeStatus,
    /// Human-readable explanation for `Locked` / `Failed`.
    pub detail: Option<String>,
    pub device: Option<OwnDeviceView>,
    /// This device holds the account's cross-signing master key.
    pub holds_master_key: bool,
    /// Fingerprint of the account's published master key.
    pub master_fingerprint: Option<String>,
    pub backup: BackupView,
    /// Users we share encrypted conversations with (and ourselves).
    pub users: HashMap<UserId, UserTrust>,
    /// Key-change notices, oldest first.
    pub notices: Vec<KeyNotice>,
    pub channels: HashMap<ChannelId, ChannelE2ee>,
    /// Bumped whenever the plaintext cache changes (e.g. after a restore).
    pub history_entries: usize,
}

impl E2eeView {
    pub fn trust(&self, user: UserId) -> Verification {
        self.users
            .get(&user)
            .map(|u| u.verification)
            .unwrap_or_default()
    }

    /// Notices about users in `channel`'s group (DMs: its recipients).
    pub fn notices_for<'a>(
        &'a self,
        users: &'a [UserId],
    ) -> impl Iterator<Item = &'a KeyNotice> + 'a {
        self.notices
            .iter()
            .filter(move |n| !n.dismissed && users.contains(&n.user))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OwnDeviceView {
    pub id: DeviceId,
    pub name: String,
    /// `key_fingerprint` of the identity key (8 groups of 4 hex digits).
    pub fingerprint: String,
    /// Signed by the account's master key.
    pub cross_signed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupKindView {
    RecoveryKey,
    Passphrase,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BackupView {
    /// `None` = not checked yet.
    pub on_server: Option<bool>,
    pub kind: Option<BackupKindView>,
    /// This device can refresh the backup automatically (recovery key kept
    /// in the encrypted local store).
    pub auto: bool,
    pub last_uploaded: Option<Timestamp>,
    pub version: u32,
}

/// How much we trust a user's keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Verification {
    /// Keys accepted on first use, not compared out of band.
    #[default]
    Unverified,
    /// The user's master key matches the one we verified.
    Verified,
    /// We verified this user, but their master key has changed since.
    Changed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceSignature {
    /// Cross-signed by the user's current master key.
    Signed,
    /// No cross-signature (added on trust-on-first-use).
    Unsigned,
    /// A signature is present but does not verify: never added to groups.
    Invalid,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceTrust {
    pub id: DeviceId,
    pub name: String,
    pub fingerprint: String,
    pub signature: DeviceSignature,
    pub created_at: Timestamp,
    pub last_seen_at: Option<Timestamp>,
    /// This is the device we are running on.
    pub current: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UserTrust {
    pub verification: Verification,
    pub master_fingerprint: Option<String>,
    pub devices: Vec<DeviceTrust>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum KeyNoticeKind {
    DeviceAdded { name: String },
    DeviceRemoved { name: String },
    MasterKeyChanged,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyNotice {
    pub id: u64,
    pub user: UserId,
    pub kind: KeyNoticeKind,
    pub at: Timestamp,
    pub dismissed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GroupState {
    /// This device is a member of the channel's MLS group.
    Joined,
    /// The group exists but this device hasn't been added yet.
    Waiting,
    /// This device was removed from the group.
    Removed,
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChannelE2ee {
    pub state: GroupState,
    pub epoch: u64,
    /// Users with at least one device in the group.
    pub users: Vec<UserId>,
    pub devices: usize,
}
