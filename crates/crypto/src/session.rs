//! [`E2eeClient`]: one device's MLS state across all of its E2EE channels.
//!
//! See the crate-level docs for the full protocol flow. In short:
//!
//! * every E2EE channel is one MLS group whose group id is the channel UUID;
//! * all handshakes this crate emits are **commits** (never standalone
//!   proposals), posted with the epoch they were created in. The server accepts
//!   one commit per epoch and orders them by `seq`;
//! * a commit only takes effect locally once the server accepted it
//!   ([`E2eeClient::on_commit_accepted`]) or once it is seen in the ordered log
//!   ([`E2eeClient::process_envelope`]); a 409 is handled by
//!   [`E2eeClient::on_commit_rejected`].

use crate::error::{CryptoError, Result, mls_err};
use crate::identity::{CredentialIdentity, DeviceIdentity, PUBLIC_KEY_LEN};
use crate::storage::MlsProvider;
use crate::util::{ct_eq, to_array};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::ids::{ChannelId, DeviceId, UserId};
use miackalvin_proto::limits;
use miackalvin_proto::models::{
    Device, E2eeMessageBody, EncryptedPayload, MlsEnvelope, MlsEnvelopeKind,
};
use miackalvin_proto::rest::{ClaimedKeyPackage, PostMlsRequest, UploadKeyPackagesRequest};
use openmls::framing::errors::{MessageDecryptionError, SecretTreeError};
use openmls::prelude::*;
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use std::collections::{BTreeMap, HashMap, HashSet};
use tls_codec::Deserialize as _;
use uuid::Uuid;
use zeroize::{Zeroize as _, Zeroizing};

/// The only ciphersuite we speak.
pub const CIPHERSUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;

/// How many past epochs' message keys are retained, so application messages
/// that arrive after a commit can still be decrypted.
pub const MAX_PAST_EPOCHS: usize = 8;
/// Per-sender out-of-order window inside one epoch. Decrypt in send order when
/// possible (e.g. buffer a history page and decrypt oldest first).
pub const OUT_OF_ORDER_TOLERANCE: u32 = 128;
/// How far ahead (in messages from one sender) a ciphertext may be.
pub const MAXIMUM_FORWARD_DISTANCE: u32 = 5000;
/// Application plaintexts are padded to a multiple of this many bytes.
pub const PADDING_SIZE: usize = 64;

const WELCOME_MAGIC: &[u8; 4] = b"MKW1";
const SNAPSHOT_MAGIC: &[u8; 4] = b"MKCS";
const SNAPSHOT_VERSION: u32 = 1;

fn sender_ratchet() -> SenderRatchetConfiguration {
    SenderRatchetConfiguration::new(OUT_OF_ORDER_TOLERANCE, MAXIMUM_FORWARD_DISTANCE)
}

fn create_config() -> MlsGroupCreateConfig {
    MlsGroupCreateConfig::builder()
        .ciphersuite(CIPHERSUITE)
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .max_past_epochs(MAX_PAST_EPOCHS)
        .padding_size(PADDING_SIZE)
        .sender_ratchet_configuration(sender_ratchet())
        .build()
}

fn join_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .max_past_epochs(MAX_PAST_EPOCHS)
        .padding_size(PADDING_SIZE)
        .sender_ratchet_configuration(sender_ratchet())
        .build()
}

fn group_id(channel_id: ChannelId) -> GroupId {
    GroupId::from_slice(channel_id.0.as_bytes())
}

/// Parse an MLS group id (= channel UUID bytes).
pub fn channel_from_group_id(group_id: &[u8]) -> Result<ChannelId> {
    Uuid::from_slice(group_id)
        .map(ChannelId)
        .map_err(|_| CryptoError::Malformed("group id is not a 16-byte channel id".into()))
}

fn frame_welcome(commit_seq: u64, welcome: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + welcome.len());
    out.extend_from_slice(WELCOME_MAGIC);
    out.extend_from_slice(&commit_seq.to_be_bytes());
    out.extend_from_slice(welcome);
    out
}

/// Returns `(commit_seq, mls_welcome_bytes)`. Unframed payloads (a bare MLS
/// welcome, which always starts with the version `0x0001`) get seq 0.
fn unframe_welcome(payload: &[u8]) -> (u64, &[u8]) {
    if payload.len() >= 12 && &payload[..4] == WELCOME_MAGIC {
        let mut seq = [0u8; 8];
        seq.copy_from_slice(&payload[4..12]);
        (u64::from_be_bytes(seq), &payload[12..])
    } else {
        (0, payload)
    }
}

// ─── public result types ───────────────────────────────────────────────────

/// A verified group member (one device).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MemberInfo {
    pub user_id: UserId,
    pub device_id: DeviceId,
    /// Ed25519 identity key (MLS signature key). Compare with the device's
    /// registered `identity_key` and check its cross-signature.
    pub identity_key: [u8; PUBLIC_KEY_LEN],
}

impl MemberInfo {
    pub fn identity(&self) -> CredentialIdentity {
        CredentialIdentity::new(self.user_id, self.device_id)
    }

    fn from_parts(credential: &Credential, signature_key: &[u8]) -> Result<Self> {
        let id = CredentialIdentity::from_credential(credential)?;
        let identity_key = to_array(signature_key, "MLS signature key must be an Ed25519 key")
            .map_err(|_| CryptoError::InvalidCredential("signature key is not 32 bytes".into()))?;
        Ok(Self {
            user_id: id.user_id,
            device_id: id.device_id,
            identity_key,
        })
    }

    fn from_leaf(leaf: &LeafNode) -> Result<Self> {
        Self::from_parts(leaf.credential(), leaf.signature_key().as_slice())
    }

    fn from_member(m: &Member) -> Result<Self> {
        Self::from_parts(&m.credential, &m.signature_key)
    }
}

/// Identity extracted from a validated key package.
pub type KeyPackageInfo = MemberInfo;

/// Membership delta of one commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MembershipChanges {
    pub added: Vec<MemberInfo>,
    pub removed: Vec<MemberInfo>,
    /// Members that refreshed their leaf (key update / path update).
    pub updated: Vec<MemberInfo>,
}

/// A commit that has been merged into local state.
#[derive(Clone, Debug)]
pub struct CommitApplied {
    pub channel_id: ChannelId,
    /// Server sequence number of the commit.
    pub seq: u64,
    /// Epoch *after* the commit.
    pub epoch: u64,
    /// Authenticated committer.
    pub committer: CredentialIdentity,
    /// `true` if this was our own commit.
    pub own: bool,
    pub changes: MembershipChanges,
    /// `true` if this commit removed this device: the group is now inactive;
    /// call [`E2eeClient::forget_group`] once history is no longer needed.
    pub self_removed: bool,
    /// We had a commit outstanding for this epoch and the server took
    /// another one: ours was discarded, redo the operation if still needed.
    pub discarded_own_commit: bool,
    /// For our own commits that added devices: the welcome to POST now.
    pub welcome: Option<PostMlsRequest>,
}

/// This device joined a group from a welcome.
#[derive(Clone, Debug)]
pub struct Joined {
    pub channel_id: ChannelId,
    pub epoch: u64,
    /// Fetch handshakes with `MlsQuery { after_seq: resume_after_seq }` next
    /// (the seq of the commit that added us; 0 if unknown).
    pub resume_after_seq: u64,
    /// Member that created the welcome.
    pub inviter: CredentialIdentity,
    pub members: Vec<MemberInfo>,
}

/// Why an envelope was a no-op.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// `seq` already applied (duplicate delivery / refetch).
    AlreadyApplied,
    /// Handshake from an epoch we already left (e.g. history before we joined).
    StaleEpoch,
    /// We have no group for this channel (wait for / process the welcome first).
    UnknownGroup,
    /// We are no longer a member of the group.
    Inactive,
    /// Welcome not addressed to any key package we hold (already used, or not ours).
    NoMatchingKeyPackage,
    /// Our locally created, never-accepted group lost the creation race to
    /// another device; local state was discarded. Wait for a welcome.
    LostCreationRace,
    /// Envelope kind / proposal type we don't handle (e.g. `GroupInfo`).
    Unsupported,
    /// A welcome for a group we are an active, established member of. A
    /// welcome never legitimately replaces a live group (the server could
    /// otherwise swap a conversation for a group of its choosing); if we were
    /// in fact removed, process the group's handshakes first and retry.
    AlreadyMember,
}

/// Outcome of [`E2eeClient::process_envelope`].
#[derive(Clone, Debug)]
pub enum Processed {
    Commit(CommitApplied),
    Joined(Joined),
    /// A standalone proposal from another member was stored; it will be
    /// included in the next commit anyone makes.
    Proposal {
        channel_id: ChannelId,
        seq: u64,
        sender: CredentialIdentity,
    },
    Skipped {
        channel_id: ChannelId,
        seq: u64,
        reason: SkipReason,
    },
}

/// Outcome of [`E2eeClient::on_commit_rejected`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectOutcome {
    /// Pending commit discarded. Fetch & apply handshakes after
    /// [`E2eeClient::last_seq`], then redo the operation.
    RetryAfterSync,
    /// The group was only ever local (we tried to create it, someone else
    /// created it first). Local state deleted; wait for a welcome.
    GroupDiscarded,
    /// No pending commit (e.g. it was already confirmed while syncing).
    NothingPending,
}

/// A decrypted application message.
#[derive(Clone, Debug, PartialEq)]
pub struct Decrypted {
    pub channel_id: ChannelId,
    pub body: E2eeMessageBody,
    /// Authenticated sender (from the MLS credential).
    pub sender_user: UserId,
    pub sender_device: DeviceId,
    /// Sender's identity key if the sender is still in the current tree.
    pub sender_identity_key: Option<[u8; PUBLIC_KEY_LEN]>,
    pub epoch: u64,
}

// ─── persistent per-group metadata ─────────────────────────────────────────

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct GroupMeta {
    /// Highest server seq applied (or skipped) for this group.
    last_seq: u64,
    /// `true` once the server has accepted a commit for this group instance
    /// (or we joined via welcome).
    established: bool,
    pending: Option<PendingCommitMeta>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PendingCommitMeta {
    epoch: u64,
    /// Exact bytes POSTed, to recognise our own commit in the log.
    commit: ByteBuf,
    welcome: Option<ByteBuf>,
    welcome_recipients: Vec<DeviceId>,
}

#[derive(Serialize, Deserialize)]
struct ClientSnapshot {
    version: u32,
    identity: ByteBuf,
    storage: ByteBuf,
    groups: Vec<(ChannelId, GroupMeta)>,
}

impl Drop for ClientSnapshot {
    fn drop(&mut self) {
        let identity: &mut Vec<u8> = &mut self.identity;
        identity.zeroize();
        let storage: &mut Vec<u8> = &mut self.storage;
        storage.zeroize();
    }
}

// ─── the client ────────────────────────────────────────────────────────────

/// One device's E2EE state: identity, openmls storage and all its groups.
///
/// Pure state machine: performs no I/O. After any `&mut self` call that
/// returns `Ok`, check [`E2eeClient::needs_persist`] and save
/// [`E2eeClient::export_snapshot`] — in particular **persist after
/// `encrypt` before sending**, otherwise a crash + restore could reuse a
/// message key generation.
pub struct E2eeClient {
    identity: DeviceIdentity,
    provider: MlsProvider,
    groups: HashMap<ChannelId, MlsGroup>,
    meta: BTreeMap<ChannelId, GroupMeta>,
    dirty: bool,
}

impl std::fmt::Debug for E2eeClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("E2eeClient")
            .field("identity", &self.identity)
            .field("groups", &self.meta.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl E2eeClient {
    /// Fresh client with no groups.
    pub fn new(identity: DeviceIdentity) -> Self {
        Self {
            identity,
            provider: MlsProvider::new(),
            groups: HashMap::new(),
            meta: BTreeMap::new(),
            dirty: true,
        }
    }

    pub fn identity(&self) -> &DeviceIdentity {
        &self.identity
    }

    pub fn user_id(&self) -> UserId {
        self.identity.user_id()
    }

    pub fn device_id(&self) -> DeviceId {
        self.identity.device_id()
    }

    /// `true` if state changed since the last [`E2eeClient::mark_persisted`].
    pub fn needs_persist(&self) -> bool {
        self.dirty
    }

    /// Call after successfully saving [`E2eeClient::export_snapshot`].
    pub fn mark_persisted(&mut self) {
        self.dirty = false;
    }

    // ── snapshots ──────────────────────────────────────────────────────────

    /// Serialise the entire client (identity secret key, all MLS secrets,
    /// group metadata). Encrypt it at rest.
    pub fn export_snapshot(&self) -> Result<Zeroizing<Vec<u8>>> {
        let storage = self.provider.to_bytes()?;
        let identity = self.identity.to_bytes();
        let snap = ClientSnapshot {
            version: SNAPSHOT_VERSION,
            identity: ByteBuf::from(identity.to_vec()),
            storage: ByteBuf::from(storage.to_vec()),
            groups: self.meta.iter().map(|(k, v)| (*k, v.clone())).collect(),
        };
        let body = Zeroizing::new(
            rmp_serde::to_vec_named(&snap)
                .map_err(|e| CryptoError::Serialization(e.to_string()))?,
        );
        let mut out = Zeroizing::new(Vec::with_capacity(4 + body.len()));
        out.extend_from_slice(SNAPSHOT_MAGIC);
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Restore a client from [`E2eeClient::export_snapshot`] output.
    pub fn import_snapshot(bytes: &[u8]) -> Result<Self> {
        let body = bytes
            .strip_prefix(SNAPSHOT_MAGIC.as_slice())
            .ok_or_else(|| CryptoError::Malformed("not an E2EE client snapshot".into()))?;
        let snap: ClientSnapshot =
            rmp_serde::from_slice(body).map_err(|e| CryptoError::Serialization(e.to_string()))?;
        if snap.version != SNAPSHOT_VERSION {
            return Err(CryptoError::Unsupported(format!(
                "client snapshot version {}",
                snap.version
            )));
        }
        let identity = DeviceIdentity::from_bytes(&snap.identity)?;
        let provider = MlsProvider::from_bytes(&snap.storage)?;
        let mut groups = HashMap::new();
        let mut meta = BTreeMap::new();
        for (channel_id, m) in &snap.groups {
            let group = MlsGroup::load(provider.storage(), &group_id(*channel_id))
                .map_err(mls_err("loading group"))?
                .ok_or_else(|| {
                    CryptoError::Storage(format!(
                        "snapshot lacks MLS state for channel {channel_id}"
                    ))
                })?;
            groups.insert(*channel_id, group);
            meta.insert(*channel_id, m.clone());
        }
        Ok(Self {
            identity,
            provider,
            groups,
            meta,
            dirty: false,
        })
    }

    // ── key packages ───────────────────────────────────────────────────────

    /// Generate `n` single-use key packages (TLS-serialised `MLSMessage`s).
    /// Their private halves stay in this client's storage, so persist afterwards.
    pub fn generate_key_packages(&mut self, n: usize) -> Result<Vec<Bytes>> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let bundle = KeyPackage::builder()
                .build(
                    CIPHERSUITE,
                    &self.provider,
                    &self.identity,
                    self.identity.credential_with_key(),
                )
                .map_err(mls_err("building key package"))?;
            let msg = MlsMessageOut::from(bundle.key_package().clone());
            out.push(Bytes(
                msg.to_bytes().map_err(mls_err("serialising key package"))?,
            ));
            self.dirty = true;
        }
        Ok(out)
    }

    /// Convenience: `generate_key_packages` wrapped in the upload request.
    pub fn upload_key_packages_request(&mut self, n: usize) -> Result<UploadKeyPackagesRequest> {
        Ok(UploadKeyPackagesRequest {
            key_packages: self.generate_key_packages(n)?,
        })
    }

    /// Validate a key package (signatures, lifetime, ciphersuite, credential
    /// format) and return the identity it carries.
    pub fn inspect_key_package(&self, key_package: &[u8]) -> Result<KeyPackageInfo> {
        Ok(validate_key_package(&self.provider, key_package)?.1)
    }

    // ── group queries ──────────────────────────────────────────────────────

    pub fn has_group(&self, channel_id: ChannelId) -> bool {
        self.groups.contains_key(&channel_id)
    }

    /// Channels with local group state.
    pub fn channels(&self) -> Vec<ChannelId> {
        self.meta.keys().copied().collect()
    }

    fn group(&self, channel_id: ChannelId) -> Result<&MlsGroup> {
        self.groups
            .get(&channel_id)
            .ok_or(CryptoError::UnknownGroup(channel_id))
    }

    /// `true` if we have the group and are still a member.
    pub fn is_member(&self, channel_id: ChannelId) -> bool {
        self.groups.get(&channel_id).is_some_and(|g| g.is_active())
    }

    pub fn epoch(&self, channel_id: ChannelId) -> Result<u64> {
        Ok(self.group(channel_id)?.epoch().as_u64())
    }

    /// Highest server `seq` applied for this group: use as `MlsQuery::after_seq`.
    pub fn last_seq(&self, channel_id: ChannelId) -> Option<u64> {
        self.meta.get(&channel_id).map(|m| m.last_seq)
    }

    pub fn has_pending_commit(&self, channel_id: ChannelId) -> bool {
        self.groups
            .get(&channel_id)
            .is_some_and(|g| g.pending_commit().is_some())
    }

    /// Current members (one entry per device), including ourselves.
    pub fn members(&self, channel_id: ChannelId) -> Result<Vec<MemberInfo>> {
        self.group(channel_id)?
            .members()
            .map(|m| MemberInfo::from_member(&m))
            .collect()
    }

    /// Convenience: `(user, device)` pairs of [`E2eeClient::members`].
    pub fn member_ids(&self, channel_id: ChannelId) -> Result<Vec<(UserId, DeviceId)>> {
        Ok(self
            .members(channel_id)?
            .into_iter()
            .map(|m| (m.user_id, m.device_id))
            .collect())
    }

    // ── group lifecycle ────────────────────────────────────────────────────

    /// Create the group for `channel_id` with this device as the only member
    /// (epoch 0). Nothing is sent: the group exists on the server once the
    /// first commit (normally `add_members`) is accepted.
    pub fn create_group(&mut self, channel_id: ChannelId) -> Result<()> {
        if self.groups.contains_key(&channel_id) {
            return Err(CryptoError::GroupExists(channel_id));
        }
        let group = MlsGroup::new_with_group_id(
            &self.provider,
            &self.identity,
            &create_config(),
            group_id(channel_id),
            self.identity.credential_with_key(),
        )
        .map_err(mls_err("creating group"))?;
        self.groups.insert(channel_id, group);
        self.meta.insert(channel_id, GroupMeta::default());
        self.dirty = true;
        Ok(())
    }

    /// Delete all local state for a group (after leaving / being removed).
    pub fn forget_group(&mut self, channel_id: ChannelId) -> Result<()> {
        if let Some(mut group) = self.groups.remove(&channel_id) {
            group
                .delete(self.provider.storage())
                .map_err(mls_err("deleting group"))?;
        }
        self.meta.remove(&channel_id);
        self.dirty = true;
        Ok(())
    }

    fn record_pending(
        &mut self,
        channel_id: ChannelId,
        epoch: u64,
        commit: Vec<u8>,
        welcome: Option<(Vec<u8>, Vec<DeviceId>)>,
    ) -> PostMlsRequest {
        let (welcome, welcome_recipients) = match welcome {
            Some((w, r)) => (Some(ByteBuf::from(w)), r),
            None => (None, Vec::new()),
        };
        let meta = self.meta.entry(channel_id).or_default();
        meta.pending = Some(PendingCommitMeta {
            epoch,
            commit: ByteBuf::from(commit.clone()),
            welcome,
            welcome_recipients,
        });
        self.dirty = true;
        PostMlsRequest {
            kind: MlsEnvelopeKind::Handshake,
            payload: Bytes(commit),
            epoch: Some(epoch),
            recipients: Vec::new(),
        }
    }

    /// Add devices from claimed key packages (`POST /e2ee/key-packages/claim`).
    ///
    /// Each key package is fully validated and its credential must name
    /// exactly the `(user_id, device_id)` it was claimed for. Returns the
    /// commit to POST; after the server accepts it call
    /// [`E2eeClient::on_commit_accepted`], which returns the welcome to POST.
    pub fn add_members(
        &mut self,
        channel_id: ChannelId,
        claimed: &[ClaimedKeyPackage],
    ) -> Result<PostMlsRequest> {
        self.add_members_inner(channel_id, claimed, None)
    }

    /// Like [`E2eeClient::add_members`], additionally requiring every key
    /// package's signature key to equal the `identity_key` of the matching
    /// entry in `trusted` (devices fetched from `/users/{id}/devices` and
    /// ideally verified with [`crate::identity::verify_device`]).
    pub fn add_members_pinned(
        &mut self,
        channel_id: ChannelId,
        claimed: &[ClaimedKeyPackage],
        trusted: &[Device],
    ) -> Result<PostMlsRequest> {
        self.add_members_inner(channel_id, claimed, Some(trusted))
    }

    fn add_members_inner(
        &mut self,
        channel_id: ChannelId,
        claimed: &[ClaimedKeyPackage],
        trusted: Option<&[Device]>,
    ) -> Result<PostMlsRequest> {
        if claimed.is_empty() {
            return Err(CryptoError::Malformed("no key packages to add".into()));
        }
        let own = self.identity.credential_identity();
        let existing: HashSet<CredentialIdentity> = self
            .members(channel_id)?
            .iter()
            .map(MemberInfo::identity)
            .collect();
        let mut seen = HashSet::new();
        let mut key_packages = Vec::with_capacity(claimed.len());
        let mut recipients = Vec::with_capacity(claimed.len());
        for c in claimed {
            let (kp, info) = validate_key_package(&self.provider, c.key_package.as_slice())?;
            if info.user_id != c.user_id || info.device_id != c.device_id {
                return Err(CryptoError::IdentityMismatch {
                    claimed_user: c.user_id,
                    claimed_device: c.device_id,
                    actual_user: info.user_id,
                    actual_device: info.device_id,
                });
            }
            if let Some(trusted) = trusted {
                let device = trusted
                    .iter()
                    .find(|d| d.id == c.device_id && d.user_id == c.user_id)
                    .ok_or(CryptoError::UnknownDevice(c.device_id))?;
                if !ct_eq(device.identity_key.as_slice(), &info.identity_key) {
                    return Err(CryptoError::IdentityKeyMismatch(c.device_id));
                }
            }
            let id = info.identity();
            if id == own || existing.contains(&id) || !seen.insert(id) {
                return Err(CryptoError::AlreadyMember(c.device_id));
            }
            key_packages.push(kp);
            recipients.push(c.device_id);
        }

        let provider = &self.provider;
        let signer = &self.identity;
        let group = operational(&mut self.groups, channel_id)?;
        let epoch = group.epoch().as_u64();
        let (commit, welcome, _group_info) = group
            .add_members(provider, signer, &key_packages)
            .map_err(mls_err("adding members"))?;
        let commit = commit.to_bytes().map_err(mls_err("serialising commit"))?;
        let welcome = welcome.to_bytes().map_err(mls_err("serialising welcome"))?;
        Ok(self.record_pending(channel_id, epoch, commit, Some((welcome, recipients))))
    }

    /// Remove the given devices (e.g. a device the user deleted).
    pub fn remove_devices(
        &mut self,
        channel_id: ChannelId,
        devices: &[DeviceId],
    ) -> Result<PostMlsRequest> {
        let set: HashSet<DeviceId> = devices.iter().copied().collect();
        self.remove_where(channel_id, |id| set.contains(&id.device_id))
    }

    /// Remove every device of `user_id` (user left / lost channel access).
    pub fn remove_user(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
    ) -> Result<PostMlsRequest> {
        self.remove_where(channel_id, |id| id.user_id == user_id)
    }

    /// Remove every device of the given users.
    pub fn remove_users(
        &mut self,
        channel_id: ChannelId,
        users: &[UserId],
    ) -> Result<PostMlsRequest> {
        let set: HashSet<UserId> = users.iter().copied().collect();
        self.remove_where(channel_id, |id| set.contains(&id.user_id))
    }

    fn remove_where(
        &mut self,
        channel_id: ChannelId,
        pred: impl Fn(&CredentialIdentity) -> bool,
    ) -> Result<PostMlsRequest> {
        let own = self.identity.credential_identity();
        let provider = &self.provider;
        let signer = &self.identity;
        let group = operational(&mut self.groups, channel_id)?;
        let mut targets = Vec::new();
        for m in group.members() {
            let Ok(id) = CredentialIdentity::from_credential(&m.credential) else {
                continue;
            };
            if pred(&id) {
                if id == own {
                    return Err(CryptoError::CannotRemoveSelf);
                }
                targets.push(m.index);
            }
        }
        if targets.is_empty() {
            return Err(CryptoError::NothingToRemove);
        }
        let epoch = group.epoch().as_u64();
        let (commit, _welcome, _gi) = group
            .remove_members(provider, signer, &targets)
            .map_err(mls_err("removing members"))?;
        let commit = commit.to_bytes().map_err(mls_err("serialising commit"))?;
        Ok(self.record_pending(channel_id, epoch, commit, None))
    }

    /// Rotate this device's leaf encryption key (post-compromise security).
    /// Do this periodically and after long offline periods.
    pub fn self_update(&mut self, channel_id: ChannelId) -> Result<PostMlsRequest> {
        let provider = &self.provider;
        let signer = &self.identity;
        let group = operational(&mut self.groups, channel_id)?;
        let epoch = group.epoch().as_u64();
        let bundle = group
            .self_update(provider, signer, LeafNodeParameters::default())
            .map_err(mls_err("self update"))?;
        let commit = bundle
            .commit()
            .to_bytes()
            .map_err(mls_err("serialising commit"))?;
        Ok(self.record_pending(channel_id, epoch, commit, None))
    }

    /// The server accepted our pending commit with sequence number `seq`.
    /// Merges it and returns the welcome to POST (if members were added).
    pub fn on_commit_accepted(&mut self, channel_id: ChannelId, seq: u64) -> Result<CommitApplied> {
        self.merge_own_pending(channel_id, seq)
    }

    fn merge_own_pending(&mut self, channel_id: ChannelId, seq: u64) -> Result<CommitApplied> {
        let own = self.identity.credential_identity();
        let provider = &self.provider;
        let group = self
            .groups
            .get_mut(&channel_id)
            .ok_or(CryptoError::UnknownGroup(channel_id))?;
        let staged = group
            .pending_commit()
            .ok_or(CryptoError::NoPendingCommit(channel_id))?;
        let changes = summarize_commit(group, staged, None)?;
        let self_removed = staged.self_removed();
        group
            .merge_pending_commit(provider)
            .map_err(mls_err("merging own commit"))?;
        let epoch = group.epoch().as_u64();
        let meta = self.meta.entry(channel_id).or_default();
        meta.last_seq = meta.last_seq.max(seq);
        meta.established = true;
        let welcome = meta.pending.take().and_then(|p| {
            let recipients = p.welcome_recipients.clone();
            p.welcome.as_ref().map(|w| PostMlsRequest {
                kind: MlsEnvelopeKind::Welcome,
                payload: Bytes(frame_welcome(seq, w)),
                epoch: None,
                recipients,
            })
        });
        self.dirty = true;
        Ok(CommitApplied {
            channel_id,
            seq,
            epoch,
            committer: own,
            own: true,
            changes,
            self_removed,
            discarded_own_commit: false,
            welcome,
        })
    }

    /// The server rejected our commit (HTTP 409: another commit won the epoch).
    ///
    /// Recommended flow: fetch & [`process_envelope`](Self::process_envelope)
    /// handshakes after [`last_seq`](Self::last_seq) (this alone resolves the
    /// conflict: our commit is confirmed if it is in the log, or discarded if
    /// another one is), then call this (a no-op if already resolved), then
    /// redo the operation if still needed.
    pub fn on_commit_rejected(&mut self, channel_id: ChannelId) -> Result<RejectOutcome> {
        let group = self
            .groups
            .get_mut(&channel_id)
            .ok_or(CryptoError::UnknownGroup(channel_id))?;
        let meta = self.meta.entry(channel_id).or_default();
        if group.pending_commit().is_none() {
            meta.pending = None;
            return Ok(RejectOutcome::NothingPending);
        }
        if !meta.established {
            self.dirty = true;
            self.forget_group(channel_id)?;
            return Ok(RejectOutcome::GroupDiscarded);
        }
        group
            .clear_pending_commit(self.provider.storage())
            .map_err(mls_err("clearing pending commit"))?;
        meta.pending = None;
        self.dirty = true;
        Ok(RejectOutcome::RetryAfterSync)
    }

    // ── inbound handshakes & welcomes ──────────────────────────────────────

    /// Apply one envelope from `GET /e2ee/groups/{id}/messages`,
    /// `GET /e2ee/welcomes` or the `MLS_MESSAGE` gateway event.
    ///
    /// Handshakes must be fed in `seq` order; re-feeding an applied one is a
    /// no-op ([`SkipReason::AlreadyApplied`]). On
    /// [`CryptoError::FutureEpoch`] fetch the missing range and retry.
    pub fn process_envelope(&mut self, env: &MlsEnvelope) -> Result<Processed> {
        let channel_id = channel_from_group_id(env.group_id.as_slice())?;
        match env.kind {
            MlsEnvelopeKind::Handshake => self.process_handshake(channel_id, env),
            MlsEnvelopeKind::Welcome => self.process_welcome(channel_id, env),
            MlsEnvelopeKind::GroupInfo => Ok(Processed::Skipped {
                channel_id,
                seq: env.seq,
                reason: SkipReason::Unsupported,
            }),
        }
    }

    fn process_handshake(&mut self, channel_id: ChannelId, env: &MlsEnvelope) -> Result<Processed> {
        let skipped = |reason| {
            Ok(Processed::Skipped {
                channel_id,
                seq: env.seq,
                reason,
            })
        };
        if !self.groups.contains_key(&channel_id) {
            return skipped(SkipReason::UnknownGroup);
        }
        let (last_seq, established, own_echo) = {
            let meta = self.meta.entry(channel_id).or_default();
            let own_echo = meta
                .pending
                .as_ref()
                .is_some_and(|p| ct_eq(&p.commit, env.payload.as_slice()));
            (meta.last_seq, meta.established, own_echo)
        };
        if env.seq != 0 && env.seq <= last_seq {
            return skipped(SkipReason::AlreadyApplied);
        }
        // Our own commit coming back through the log (e.g. the POST response
        // was lost): it was accepted.
        if own_echo {
            return Ok(Processed::Commit(
                self.merge_own_pending(channel_id, env.seq)?,
            ));
        }

        let msg = MlsMessageIn::tls_deserialize_exact(env.payload.as_slice())?;
        let proto = msg.try_into_protocol_message().map_err(|e| {
            CryptoError::Malformed(format!("handshake is not a protocol message: {e}"))
        })?;
        if proto.group_id().as_slice() != env.group_id.as_slice() {
            return Err(CryptoError::Malformed(
                "handshake group id does not match envelope".into(),
            ));
        }
        let content_type = proto.content_type();
        if content_type == ContentType::Application {
            return Err(CryptoError::Malformed(
                "application message in handshake stream".into(),
            ));
        }

        if !established {
            // Our group instance only ever existed locally; any handshake in
            // the log belongs to the instance another device created first.
            self.forget_group(channel_id)?;
            return skipped(SkipReason::LostCreationRace);
        }

        let provider = &self.provider;
        let meta = self.meta.entry(channel_id).or_default();
        let group = self
            .groups
            .get_mut(&channel_id)
            .ok_or(CryptoError::UnknownGroup(channel_id))?;
        if !group.is_active() {
            meta.last_seq = env.seq;
            self.dirty = true;
            return skipped(SkipReason::Inactive);
        }
        let current = group.epoch().as_u64();
        let msg_epoch = proto.epoch().as_u64();
        if msg_epoch < current {
            meta.last_seq = env.seq;
            self.dirty = true;
            return skipped(SkipReason::StaleEpoch);
        }
        if msg_epoch > current {
            return Err(CryptoError::FutureEpoch {
                channel_id,
                current,
                message: msg_epoch,
            });
        }

        // Another commit won this epoch: ours (if any) can never be accepted.
        let mut discarded_own_commit = false;
        if content_type == ContentType::Commit && group.pending_commit().is_some() {
            group
                .clear_pending_commit(provider.storage())
                .map_err(mls_err("clearing pending commit"))?;
            meta.pending = None;
            discarded_own_commit = true;
            self.dirty = true;
        }

        let processed = group
            .process_message(provider, proto)
            .map_err(|e| match e {
                ProcessMessageError::ValidationError(ValidationError::CannotDecryptOwnMessage) => {
                    CryptoError::Desync(
                        "the log contains a commit from this device that is not pending locally"
                            .into(),
                    )
                }
                other => CryptoError::Mls(format!("processing handshake: {other}")),
            })?;
        self.dirty = true;
        let sender = processed.sender().clone();
        let sender_identity = CredentialIdentity::from_credential(processed.credential())?;
        let Sender::Member(sender_index) = sender else {
            meta.last_seq = env.seq;
            return skipped(SkipReason::Unsupported);
        };

        match processed.into_content() {
            ProcessedMessageContent::StagedCommitMessage(staged) => {
                let changes = summarize_commit(group, &staged, Some(sender_index))?;
                let self_removed = staged.self_removed();
                group
                    .merge_staged_commit(provider, *staged)
                    .map_err(mls_err("merging commit"))?;
                meta.last_seq = env.seq;
                Ok(Processed::Commit(CommitApplied {
                    channel_id,
                    seq: env.seq,
                    epoch: group.epoch().as_u64(),
                    committer: sender_identity,
                    own: false,
                    changes,
                    self_removed,
                    discarded_own_commit,
                    welcome: None,
                }))
            }
            ProcessedMessageContent::ProposalMessage(queued) => {
                validate_proposal(group, queued.proposal(), Some(sender_index))?;
                group
                    .store_pending_proposal(provider.storage(), *queued)
                    .map_err(mls_err("storing proposal"))?;
                meta.last_seq = env.seq;
                Ok(Processed::Proposal {
                    channel_id,
                    seq: env.seq,
                    sender: sender_identity,
                })
            }
            ProcessedMessageContent::ExternalJoinProposalMessage(_) => {
                meta.last_seq = env.seq;
                skipped(SkipReason::Unsupported)
            }
            ProcessedMessageContent::ApplicationMessage(_) => Err(CryptoError::Malformed(
                "application message in handshake stream".into(),
            )),
        }
    }

    fn process_welcome(&mut self, channel_id: ChannelId, env: &MlsEnvelope) -> Result<Processed> {
        // Checked before the welcome is opened, so no key package is consumed.
        let established = self.meta.get(&channel_id).is_some_and(|m| m.established);
        if established && self.is_member(channel_id) {
            return Ok(Processed::Skipped {
                channel_id,
                seq: env.seq,
                reason: SkipReason::AlreadyMember,
            });
        }
        let (commit_seq, mls_bytes) = unframe_welcome(env.payload.as_slice());
        let msg = MlsMessageIn::tls_deserialize_exact(mls_bytes)?;
        let MlsMessageBodyIn::Welcome(welcome) = msg.extract() else {
            return Err(CryptoError::Malformed(
                "welcome envelope does not contain a Welcome".into(),
            ));
        };
        let builder =
            match StagedWelcome::build_from_welcome(&self.provider, &join_config(), welcome) {
                Ok(b) => b,
                Err(WelcomeError::NoMatchingKeyPackage) => {
                    return Ok(Processed::Skipped {
                        channel_id,
                        seq: env.seq,
                        reason: SkipReason::NoMatchingKeyPackage,
                    });
                }
                Err(e) => return Err(CryptoError::Mls(format!("processing welcome: {e}"))),
            };
        // The key package is consumed now, whatever happens next.
        self.dirty = true;
        // Leaf lifetimes are only validated for key packages (when added);
        // long-lived members' leaves legitimately outlive them.
        let staged = builder
            .replace_old_group()
            .skip_lifetime_validation()
            .build()
            .map_err(mls_err("staging welcome"))?;
        let ctx = staged.group_context();
        if ctx.group_id().as_slice() != env.group_id.as_slice() {
            return Err(CryptoError::Malformed(
                "welcome is for a different group".into(),
            ));
        }
        if ctx.ciphersuite() != CIPHERSUITE {
            return Err(CryptoError::Unsupported(format!(
                "ciphersuite {:?}",
                ctx.ciphersuite()
            )));
        }
        let members = staged
            .members()
            .map(|m| MemberInfo::from_member(&m))
            .collect::<Result<Vec<_>>>()?;
        let own = self.identity.credential_identity();
        let own_key = self.identity.public_key();
        if !members
            .iter()
            .any(|m| m.identity() == own && m.identity_key == own_key)
        {
            return Err(CryptoError::Malformed(
                "welcome does not contain this device".into(),
            ));
        }
        let inviter =
            MemberInfo::from_leaf(staged.welcome_sender().map_err(mls_err("welcome sender"))?)?
                .identity();
        // The welcome is valid: drop any previous state for this group first
        // (openmls' `replace_old_group` only overwrites, which could leave a
        // stale proposal queue behind).
        if let Some(mut old) = self.groups.remove(&channel_id) {
            old.delete(self.provider.storage())
                .map_err(mls_err("deleting replaced group"))?;
        }
        let group = staged
            .into_group(&self.provider)
            .map_err(mls_err("joining group"))?;
        let epoch = group.epoch().as_u64();
        self.groups.insert(channel_id, group);
        self.meta.insert(
            channel_id,
            GroupMeta {
                last_seq: commit_seq,
                established: true,
                pending: None,
            },
        );
        Ok(Processed::Joined(Joined {
            channel_id,
            epoch,
            resume_after_seq: commit_seq,
            inviter,
            members,
        }))
    }

    // ── application messages ───────────────────────────────────────────────

    /// Encrypt a message body for the channel's current epoch.
    ///
    /// MLS cannot decrypt its own ciphertexts: keep the plaintext of what you
    /// send in the local cache. Persist the snapshot before sending.
    pub fn encrypt(
        &mut self,
        channel_id: ChannelId,
        body: &E2eeMessageBody,
    ) -> Result<EncryptedPayload> {
        let plaintext = Zeroizing::new(serde_json::to_vec(body)?);
        let provider = &self.provider;
        let signer = &self.identity;
        let sender_device = self.identity.device_id();
        let group = operational(&mut self.groups, channel_id)?;
        let out = group
            .create_message(provider, signer, &plaintext)
            .map_err(mls_err("encrypting"))?;
        self.dirty = true;
        let ciphertext = out.to_bytes().map_err(mls_err("serialising ciphertext"))?;
        if ciphertext.len() > limits::E2EE_CIPHERTEXT_MAX {
            return Err(CryptoError::TooLarge {
                size: ciphertext.len(),
                max: limits::E2EE_CIPHERTEXT_MAX,
            });
        }
        Ok(EncryptedPayload {
            group_id: Bytes(channel_id.0.as_bytes().to_vec()),
            epoch: group.epoch().as_u64(),
            ciphertext: Bytes(ciphertext),
            sender_device,
        })
    }

    /// Decrypt and authenticate an application message.
    ///
    /// Each ciphertext can be decrypted **once** (its key is deleted
    /// afterwards, for forward secrecy): cache the plaintext. Errors worth
    /// handling: [`CryptoError::FutureEpoch`] (sync handshakes, retry),
    /// [`CryptoError::EpochUnavailable`] (sent before we joined / too old),
    /// [`CryptoError::OwnMessage`] (use the local cache).
    pub fn decrypt(&mut self, payload: &EncryptedPayload) -> Result<Decrypted> {
        let channel_id = channel_from_group_id(payload.group_id.as_slice())?;
        if payload.sender_device == self.identity.device_id() {
            return Err(CryptoError::OwnMessage);
        }
        let provider = &self.provider;
        let group = self
            .groups
            .get_mut(&channel_id)
            .ok_or(CryptoError::UnknownGroup(channel_id))?;
        let msg = MlsMessageIn::tls_deserialize_exact(payload.ciphertext.as_slice())?;
        let proto = msg.try_into_protocol_message().map_err(|e| {
            CryptoError::Malformed(format!("ciphertext is not a protocol message: {e}"))
        })?;
        if proto.content_type() != ContentType::Application {
            return Err(CryptoError::Malformed("not an application message".into()));
        }
        if proto.group_id().as_slice() != payload.group_id.as_slice() {
            return Err(CryptoError::Malformed(
                "ciphertext group id does not match payload".into(),
            ));
        }
        let epoch = proto.epoch().as_u64();
        if epoch != payload.epoch {
            return Err(CryptoError::Malformed(
                "ciphertext epoch does not match payload".into(),
            ));
        }
        let current = group.epoch().as_u64();
        if epoch > current {
            return Err(CryptoError::FutureEpoch {
                channel_id,
                current,
                message: epoch,
            });
        }
        if !group.is_active() && epoch >= current {
            return Err(CryptoError::NotMember(channel_id));
        }
        let processed = group
            .process_message(provider, proto)
            .map_err(|e| match e {
                ProcessMessageError::ValidationError(
                    ValidationError::NoPastEpochData
                    | ValidationError::WrongEpoch
                    | ValidationError::UnableToDecrypt(MessageDecryptionError::SecretTreeError(
                        SecretTreeError::TooDistantInThePast,
                    )),
                ) => CryptoError::EpochUnavailable { channel_id, epoch },
                ProcessMessageError::ValidationError(ValidationError::UnableToDecrypt(
                    MessageDecryptionError::SecretTreeError(SecretTreeError::SecretReuseError),
                )) => CryptoError::AlreadyDecrypted,
                ProcessMessageError::ValidationError(ValidationError::CannotDecryptOwnMessage) => {
                    CryptoError::OwnMessage
                }
                other => CryptoError::Mls(format!("decrypting: {other}")),
            })?;
        self.dirty = true;
        let sender = CredentialIdentity::from_credential(processed.credential())?;
        if sender.device_id != payload.sender_device {
            return Err(CryptoError::SenderMismatch {
                claimed: payload.sender_device,
                actual: sender.device_id,
            });
        }
        let sender_identity_key = group
            .members()
            .filter_map(|m| MemberInfo::from_member(&m).ok())
            .find(|m| m.identity() == sender)
            .map(|m| m.identity_key);
        let ProcessedMessageContent::ApplicationMessage(app) = processed.into_content() else {
            return Err(CryptoError::Malformed("not an application message".into()));
        };
        let plaintext = Zeroizing::new(app.into_bytes());
        let body: E2eeMessageBody = serde_json::from_slice(&plaintext)?;
        Ok(Decrypted {
            channel_id,
            body,
            sender_user: sender.user_id,
            sender_device: sender.device_id,
            sender_identity_key,
            epoch,
        })
    }
}

// ─── validation helpers ────────────────────────────────────────────────────

/// The group for `channel_id`, if we are an active member with no commit in flight.
fn operational(
    groups: &mut HashMap<ChannelId, MlsGroup>,
    channel_id: ChannelId,
) -> Result<&mut MlsGroup> {
    let group = groups
        .get_mut(&channel_id)
        .ok_or(CryptoError::UnknownGroup(channel_id))?;
    if !group.is_active() {
        return Err(CryptoError::NotMember(channel_id));
    }
    if group.pending_commit().is_some() {
        return Err(CryptoError::PendingCommit(channel_id));
    }
    Ok(group)
}

fn validate_key_package(
    provider: &MlsProvider,
    bytes: &[u8],
) -> Result<(KeyPackage, KeyPackageInfo)> {
    let msg = MlsMessageIn::tls_deserialize_exact(bytes)?;
    let MlsMessageBodyIn::KeyPackage(kp_in) = msg.extract() else {
        return Err(CryptoError::Malformed("not a key package".into()));
    };
    let kp = kp_in
        .validate(provider.crypto(), ProtocolVersion::Mls10)
        .map_err(mls_err("invalid key package"))?;
    if kp.ciphersuite() != CIPHERSUITE {
        return Err(CryptoError::Unsupported(format!(
            "key package ciphersuite {:?}",
            kp.ciphersuite()
        )));
    }
    let info = MemberInfo::from_leaf(kp.leaf_node())?;
    Ok((kp, info))
}

/// A leaf update must keep the member's identity *and* signature key: a
/// member may refresh its encryption keys but never become another device.
fn ensure_same_identity(
    group: &MlsGroup,
    index: LeafNodeIndex,
    leaf: &LeafNode,
) -> Result<MemberInfo> {
    let old = group
        .member_at(index)
        .ok_or_else(|| CryptoError::InvalidCredential("update for unknown leaf".into()))?;
    let old = MemberInfo::from_member(&old)?;
    let new = MemberInfo::from_leaf(leaf)?;
    if old != new {
        return Err(CryptoError::InvalidCredential(format!(
            "leaf {} tried to change identity from {} to {}",
            index.u32(),
            old.identity(),
            new.identity()
        )));
    }
    Ok(new)
}

fn validate_proposal(
    group: &MlsGroup,
    proposal: &Proposal,
    sender: Option<LeafNodeIndex>,
) -> Result<()> {
    match proposal {
        Proposal::Add(add) => {
            MemberInfo::from_leaf(add.key_package().leaf_node())?;
        }
        Proposal::Update(update) => {
            let index = sender
                .ok_or_else(|| CryptoError::InvalidCredential("update from non-member".into()))?;
            ensure_same_identity(group, index, update.leaf_node())?;
        }
        _ => {}
    }
    Ok(())
}

/// Membership delta of a staged commit, validating every new credential.
/// `committer` is `None` for our own commits (no need to re-validate).
fn summarize_commit(
    group: &MlsGroup,
    staged: &StagedCommit,
    committer: Option<LeafNodeIndex>,
) -> Result<MembershipChanges> {
    let mut changes = MembershipChanges::default();
    for queued in staged.queued_proposals() {
        let proposer = match queued.sender() {
            Sender::Member(i) => Some(*i),
            _ => None,
        };
        match queued.proposal() {
            Proposal::Add(add) => changes
                .added
                .push(MemberInfo::from_leaf(add.key_package().leaf_node())?),
            Proposal::Remove(remove) => {
                if let Some(m) = group.member_at(remove.removed()) {
                    changes.removed.push(MemberInfo::from_member(&m)?);
                }
            }
            Proposal::SelfRemove => {
                if let Some(m) = proposer.and_then(|i| group.member_at(i)) {
                    changes.removed.push(MemberInfo::from_member(&m)?);
                }
            }
            Proposal::Update(update) => {
                let index = proposer.ok_or_else(|| {
                    CryptoError::InvalidCredential("update from non-member".into())
                })?;
                changes
                    .updated
                    .push(ensure_same_identity(group, index, update.leaf_node())?);
            }
            _ => {}
        }
    }
    if let Some(leaf) = staged.update_path_leaf_node() {
        let info = match committer {
            Some(index) => ensure_same_identity(group, index, leaf)?,
            None => MemberInfo::from_leaf(leaf)?,
        };
        changes.updated.push(info);
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_framing() {
        let framed = frame_welcome(42, b"\x00\x01abc");
        assert_eq!(unframe_welcome(&framed), (42, &b"\x00\x01abc"[..]));
        assert_eq!(unframe_welcome(b"\x00\x01abc"), (0, &b"\x00\x01abc"[..]));
    }

    #[test]
    fn group_id_roundtrip() {
        let c = ChannelId::new();
        assert_eq!(channel_from_group_id(group_id(c).as_slice()).unwrap(), c);
        assert!(channel_from_group_id(b"short").is_err());
    }
}
