//! [`E2eeManager`]: the client side of Miackalvin's MLS protocol.
//!
//! All MLS state lives in one [`E2eeClient`] guarded by an async mutex, so
//! every operation (gateway envelope, decrypt, send, membership change) is
//! applied strictly one at a time, including the HTTP round-trips it needs.
//! After every state change the snapshot is persisted through the
//! [`CryptoStore`] — before a ciphertext or commit leaves the device.
//!
//! ## Group lifecycle
//! * The first device that opens (or creates) an E2EE channel and finds no
//!   group on the server creates it: it adds every other eligible device
//!   (claimed key packages, pinned to the registered identity keys), or
//!   posts a self-update commit when nobody else has a device yet, which
//!   establishes the group on the server.
//! * Member devices keep the group in sync with who may read the channel:
//!   on channel / member / role / device-list events they *reconcile*
//!   (add missing eligible devices, remove devices that lost access, were
//!   revoked or carry an invalid cross-signature). To avoid every member
//!   racing, a device waits `rank × reconcile_step` first, where `rank` is
//!   its position in the sorted member list; whoever still finds work to do
//!   commits. Races that still happen end in a 409: we fetch and apply the
//!   winner's handshakes, call `on_commit_rejected` and recompute (adding an
//!   existing member is skipped, so this is idempotent).
//! * Before encrypting, the sender reconciles too, so a device registered a
//!   moment ago can read the next message.
//!
//! ## Receiving
//! Handshakes are applied in `seq` order (gaps are fetched with
//! `GET /e2ee/groups/{ch}/messages?after_seq=`), welcomes are fetched at
//! startup, on gateway events and whenever a message arrives for a group we
//! don't have yet. Messages that can't be decrypted *yet* (no welcome,
//! future epoch) are retried after the next join / commit.

use super::cache::{HistoryCache, Lookup, digest};
use super::storage::CryptoStore;
use super::trust::{LocalData, eligible, signature_state};
use super::{
    BackupKindView, BackupView, ChannelE2ee, DeviceSignature, DeviceTrust, E2ee, E2eeContext,
    E2eeStatus, E2eeView, GroupState, OwnDeviceView, UserTrust, Verification,
};
use crate::error::{ClientError, Result};
use crate::http::{Http, ProgressFn, UploadData, UploadFile};
use crate::platform;
use crate::store::Decrypted;
use futures::lock::Mutex as AsyncMutex;
use miackalvin_crypto::backup::{
    BackupKind, BackupSecret, SecretBundle, backup_kind, decrypt_backup, encrypt_backup,
};
use miackalvin_crypto::identity::key_fingerprint;
use miackalvin_crypto::session::{Processed, RejectOutcome, SkipReason, channel_from_group_id};
use miackalvin_crypto::{CryptoError, DeviceKey, E2eeClient, MasterKey, RecoveryKey, SafetyNumber};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{
    Channel, CrossSigningKey, Device, E2eeAttachment, E2eeMessageBody, EncryptedPayload, Member,
    Message, MlsEnvelope, MlsEnvelopeKind,
};
use miackalvin_proto::rest::{
    AttachmentRef, ClaimKeyPackagesRequest, ClaimedKeyPackage, MembersQuery, MlsQuery,
    PostMlsRequest, UpdateDeviceRequest, UploadKind, WelcomesQuery,
};
use miackalvin_proto::{AttachmentId, ChannelId, DeviceId, GuildId, MessageId, UserId};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Server-side cap on a key backup is 1 MiB; leave room for JSON/base64 overhead.
const BACKUP_HISTORY_BUDGET: usize = 560 * 1024;
const MLS_PAGE: u32 = 200;
const WELCOME_THROTTLE_MS: f64 = 1_500.0;
/// Welcomes fetched per page / at most per pass (processed ones are acked,
/// so the backlog only grows while a device is offline).
const WELCOME_PAGE: u32 = 200;
const WELCOME_MAX: usize = 5_000;
/// Retries for a device without key packages before giving up on it.
const KP_ATTEMPTS: u32 = 6;

/// Test hook run right before a commit is POSTed.
pub type CommitHook = Arc<dyn Fn(ChannelId) -> platform::BoxFut<'static, ()> + Send + Sync>;

#[derive(Clone)]
pub struct E2eeConfig {
    /// Name registered for this device (shown in device lists).
    pub device_name: String,
    /// Top up key packages when fewer than this many are left on the server.
    pub key_packages_min: u32,
    /// …to this many.
    pub key_packages_target: u32,
    /// Per-rank wait before reconciling a group after an event.
    pub reconcile_step: Duration,
    pub reconcile_max_delay: Duration,
    /// Refresh the key backup after this many new history entries (when this
    /// device holds the recovery key).
    pub backup_every: usize,
    #[doc(hidden)]
    pub before_commit: Option<CommitHook>,
}

impl Default for E2eeConfig {
    fn default() -> Self {
        Self {
            device_name: format!("Miackalvin ({})", platform::os_name()),
            key_packages_min: 20,
            key_packages_target: 50,
            reconcile_step: Duration::from_millis(1500),
            reconcile_max_delay: Duration::from_secs(15),
            backup_every: 25,
            before_commit: None,
        }
    }
}

/// Secret for [`E2eeManager::restore_from_backup`].
pub enum RestoreSecret {
    /// The display form (`"EsTj 3yST …"`).
    RecoveryKey(String),
    Passphrase(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// Message plaintexts added to the local history.
    pub messages: usize,
    /// The cross-signing master key was restored.
    pub master_key: bool,
    /// This device is now cross-signed.
    pub device_signed: bool,
}

#[derive(Clone)]
struct UserKeys {
    devices: Vec<Device>,
    master: Option<CrossSigningKey>,
}

#[derive(Default)]
struct State {
    me: Option<UserId>,
    client: Option<E2eeClient>,
    master: Option<MasterKey>,
    local: LocalData,
    local_dirty: bool,
    cache: HistoryCache,
    keys: HashMap<UserId, UserKeys>,
    guild_members: HashMap<GuildId, Vec<Member>>,
    backup_on_server: Option<bool>,
    group_errors: HashMap<ChannelId, String>,
    seen_welcomes: HashSet<(ChannelId, u64)>,
    last_welcome_fetch: f64,
    /// Devices that had no key package when we tried to add them:
    /// `(retry not before, attempts)`. Claims are per *user*, so retrying
    /// blindly would burn the key packages of that user's other devices.
    kp_backoff: HashMap<DeviceId, (f64, u32)>,
    /// user → their master key as used in the last safety number we showed.
    /// [`E2eeManager::set_verified`] pins exactly this key, never whatever
    /// the server returns at the moment the user clicks "verified".
    compared: HashMap<UserId, Bytes>,
}

struct Inner {
    cfg: E2eeConfig,
    storage: Arc<dyn CryptoStore>,
    ctx: Mutex<Option<E2eeContext>>,
    state: AsyncMutex<State>,
    status: Mutex<(E2eeStatus, Option<String>)>,
    attachments: Mutex<HashMap<AttachmentId, E2eeAttachment>>,
    scheduled: Mutex<HashSet<ChannelId>>,
    retry: Mutex<HashMap<ChannelId, BTreeSet<MessageId>>>,
    persist_soon: AtomicBool,
    pending_recovery: Mutex<Option<RecoveryKey>>,
    conflicts: AtomicU64,
    stopped: AtomicBool,
    timers: AtomicBool,
}

/// The MLS end-to-end encryption manager (cheap to clone).
#[derive(Clone)]
pub struct E2eeManager {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for E2eeManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("E2eeManager")
            .field("status", &self.status_now())
            .finish_non_exhaustive()
    }
}

/// What happened to a commit we POSTed.
enum CommitOutcome {
    Accepted,
    /// Another commit won the epoch (state resynced; recompute and retry).
    Conflict,
    /// Our locally created group lost the creation race and was dropped.
    GroupDiscarded,
}

fn e2ee_err(msg: impl Into<String>) -> ClientError {
    ClientError::E2ee(msg.into())
}

fn crypto(e: CryptoError) -> ClientError {
    ClientError::E2ee(e.to_string())
}

fn storage_key(user: UserId, what: &str) -> String {
    format!("{user}:{what}")
}

fn client_of(st: &mut State) -> Result<&mut E2eeClient> {
    st.client
        .as_mut()
        .ok_or_else(|| e2ee_err("encryption is not set up on this device yet"))
}

/// Should a decryption failure be retried after the next join / commit?
fn retryable(e: &CryptoError) -> bool {
    matches!(
        e,
        CryptoError::UnknownGroup(_) | CryptoError::FutureEpoch { .. }
    )
}

fn friendly(e: &CryptoError, author: &str) -> String {
    match e {
        CryptoError::UnknownGroup(_) | CryptoError::FutureEpoch { .. } => {
            format!("This message couldn't be decrypted yet — waiting for keys from {author}.")
        }
        CryptoError::EpochUnavailable { .. } => {
            "This message was sent before this device joined the conversation. Restore your key backup to read older messages.".into()
        }
        CryptoError::AlreadyDecrypted => {
            "This message was already decrypted on this device, but its text wasn't saved.".into()
        }
        CryptoError::OwnMessage => {
            "Sent from this device; its text is no longer available here.".into()
        }
        CryptoError::NotMember(_) => {
            "This device is no longer part of this encrypted conversation.".into()
        }
        CryptoError::SenderMismatch { .. } | CryptoError::InvalidCredential(_) => {
            "This message failed sender verification and was not shown.".into()
        }
        _ => "This message couldn't be decrypted or verified.".into(),
    }
}

impl E2eeManager {
    pub fn new(storage: Arc<dyn CryptoStore>, cfg: E2eeConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg,
                storage,
                ctx: Mutex::new(None),
                state: AsyncMutex::new(State::default()),
                status: Mutex::new((E2eeStatus::NeedsSetup, None)),
                attachments: Mutex::new(HashMap::new()),
                scheduled: Mutex::new(HashSet::new()),
                retry: Mutex::new(HashMap::new()),
                persist_soon: AtomicBool::new(false),
                pending_recovery: Mutex::new(None),
                conflicts: AtomicU64::new(0),
                stopped: AtomicBool::new(false),
                timers: AtomicBool::new(false),
            }),
        }
    }

    /// The manager behind a client's [`E2ee`] handle, if it is one.
    pub fn of(e2ee: &Arc<dyn E2ee>) -> Option<E2eeManager> {
        e2ee.as_any().downcast_ref::<E2eeManager>().cloned()
    }

    fn ctx(&self) -> Result<E2eeContext> {
        self.inner
            .ctx
            .lock()
            .ok()
            .and_then(|c| c.clone())
            .ok_or_else(|| ClientError::State("E2EE manager is not attached to a client".into()))
    }

    fn http(&self) -> Result<Http> {
        Ok(self.ctx()?.http)
    }

    fn status_now(&self) -> E2eeStatus {
        self.inner
            .status
            .lock()
            .map(|s| s.0)
            .unwrap_or(E2eeStatus::Failed)
    }

    fn set_status(&self, status: E2eeStatus, detail: Option<String>) {
        if let Ok(mut s) = self.inner.status.lock() {
            *s = (status, detail);
        }
    }

    /// Number of 409s handled (diagnostics / tests).
    pub fn conflicts(&self) -> u64 {
        self.inner.conflicts.load(Ordering::Relaxed)
    }

    fn spawn<F>(&self, f: impl FnOnce(E2eeManager) -> F + 'static)
    where
        F: std::future::Future<Output = ()> + platform::MaybeSend + 'static,
    {
        if self.inner.stopped.load(Ordering::Acquire) {
            return;
        }
        platform::spawn(f(self.clone()));
    }

    /// Stop reacting to events and background work (the client is going away).
    pub fn shutdown(&self) {
        self.inner.stopped.store(true, Ordering::Release);
    }

    // ── persistence ───────────────────────────────────────────────────────

    async fn persist_locked(&self, st: &mut State) -> Result<()> {
        let Some(me) = st.me else { return Ok(()) };
        if let Some(c) = st.client.as_mut()
            && c.needs_persist()
        {
            let snap = c.export_snapshot().map_err(crypto)?;
            self.inner
                .storage
                .save(&storage_key(me, "snapshot"), &snap)
                .await?;
            c.mark_persisted();
        }
        if st.local_dirty {
            let bytes = st.local.to_bytes();
            self.inner
                .storage
                .save(&storage_key(me, "local"), &bytes)
                .await?;
            st.local_dirty = false;
        }
        if st.cache.is_dirty() {
            let bytes = zeroize::Zeroizing::new(st.cache.to_bytes());
            self.inner
                .storage
                .save(&storage_key(me, "history"), &bytes)
                .await?;
            st.cache.mark_clean();
        }
        Ok(())
    }

    /// Persist shortly (coalesces bursts of decryptions).
    fn persist_soon(&self) {
        if self.inner.persist_soon.swap(true, Ordering::AcqRel) {
            return;
        }
        self.spawn(|this| async move {
            platform::sleep(Duration::from_millis(250)).await;
            this.inner.persist_soon.store(false, Ordering::Release);
            let mut st = this.inner.state.lock().await;
            if let Err(e) = this.persist_locked(&mut st).await {
                tracing::warn!(%e, "persisting E2EE state failed");
            }
            let due = st.local.recovery_key.is_some()
                && st.cache.len() >= st.local.last_backup_entries + this.inner.cfg.backup_every;
            if due && let Err(e) = this.auto_backup_locked(&mut st).await {
                tracing::warn!(%e, "automatic key backup failed");
            }
            drop(st);
            this.publish().await;
        });
    }

    // ── view ──────────────────────────────────────────────────────────────

    /// Mirror the UI-facing state into the store.
    async fn publish(&self) {
        let st = self.inner.state.lock().await;
        self.publish_locked(&st);
    }

    fn publish_locked(&self, st: &State) {
        let Ok(ctx) = self.ctx() else { return };
        let (status, detail) = self
            .inner
            .status
            .lock()
            .map(|s| s.clone())
            .unwrap_or((E2eeStatus::Failed, None));
        let mut view = E2eeView {
            status,
            detail,
            holds_master_key: st.master.is_some(),
            history_entries: st.cache.len(),
            ..Default::default()
        };
        let own_device = st.client.as_ref().map(|c| c.device_id());
        if let Some(me) = st.me {
            if let Some(k) = st.keys.get(&me) {
                view.master_fingerprint = k
                    .master
                    .as_ref()
                    .map(|m| key_fingerprint(m.master_key.as_slice()));
            }
            if let Some(c) = &st.client {
                let own = st.keys.get(&me).and_then(|k| {
                    k.devices
                        .iter()
                        .find(|d| d.id == c.device_id())
                        .map(|d| (d, k))
                });
                view.device = Some(OwnDeviceView {
                    id: c.device_id(),
                    name: own
                        .map(|(d, _)| d.name.clone())
                        .unwrap_or_else(|| self.inner.cfg.device_name.clone()),
                    fingerprint: key_fingerprint(&c.identity().public_key()),
                    cross_signed: own.is_some_and(|(d, k)| {
                        signature_state(d, k.master.as_ref()) == DeviceSignature::Signed
                    }),
                });
            }
        }
        view.backup = BackupView {
            on_server: st.backup_on_server,
            kind: st.local.backup_kind.as_deref().map(|k| {
                if k == "passphrase" {
                    BackupKindView::Passphrase
                } else {
                    BackupKindView::RecoveryKey
                }
            }),
            auto: st.local.recovery_key.is_some(),
            last_uploaded: st.local.last_backup_at,
            version: st.local.backup_version,
        };
        for (user, k) in &st.keys {
            let verification = st.local.verification(*user, k.master.as_ref());
            view.users.insert(
                *user,
                UserTrust {
                    verification,
                    master_fingerprint: k
                        .master
                        .as_ref()
                        .map(|m| key_fingerprint(m.master_key.as_slice())),
                    devices: k
                        .devices
                        .iter()
                        .map(|d| DeviceTrust {
                            id: d.id,
                            name: d.name.clone(),
                            fingerprint: key_fingerprint(d.identity_key.as_slice()),
                            signature: signature_state(d, k.master.as_ref()),
                            created_at: d.created_at,
                            last_seen_at: d.last_seen_at,
                            current: Some(d.id) == own_device,
                        })
                        .collect(),
                },
            );
        }
        view.notices = st.local.notices.iter().map(|n| n.view()).collect();
        let e2ee_channels: Vec<ChannelId> = ctx
            .store
            .read(|s| s.channels().filter(|c| c.e2ee).map(|c| c.id).collect());
        for ch in e2ee_channels {
            let entry = match st.client.as_ref() {
                Some(c) if c.has_group(ch) => {
                    let members = c.member_ids(ch).unwrap_or_default();
                    let mut users: Vec<UserId> = members.iter().map(|(u, _)| *u).collect();
                    users.sort();
                    users.dedup();
                    ChannelE2ee {
                        state: match st.group_errors.get(&ch) {
                            Some(e) => GroupState::Error(e.clone()),
                            None if c.is_member(ch) => GroupState::Joined,
                            None => GroupState::Removed,
                        },
                        epoch: c.epoch(ch).unwrap_or(0),
                        users,
                        devices: members.len(),
                    }
                }
                _ => ChannelE2ee {
                    state: st
                        .group_errors
                        .get(&ch)
                        .map(|e| GroupState::Error(e.clone()))
                        .unwrap_or(GroupState::Waiting),
                    epoch: 0,
                    users: vec![],
                    devices: 0,
                },
            };
            view.channels.insert(ch, entry);
        }
        ctx.store.mutate(|s| s.set_e2ee_view(view));
    }

    // ── bootstrap ─────────────────────────────────────────────────────────

    /// Load or create this device's identity, then catch up on every group.
    /// Runs on READY; safe to call again.
    pub async fn start(&self) {
        let Ok(ctx) = self.ctx() else { return };
        let Some(me) = ctx.store.read(|s| s.my_user_id()) else {
            return;
        };
        #[cfg(target_arch = "wasm32")]
        if !super::web::acquire_tab_lock(&format!("miackalvin-e2ee-{me}")).await {
            self.set_status(
                E2eeStatus::Locked,
                Some("Encryption is active in another tab or window of this browser. Close it and reload to use encrypted conversations here.".into()),
            );
            self.publish().await;
            return;
        }
        if self.status_now() != E2eeStatus::Ready {
            self.set_status(E2eeStatus::Starting, None);
            self.publish().await;
        }
        let res = {
            let mut st = self.inner.state.lock().await;
            let r = self.bootstrap_locked(&mut st, me).await;
            if r.is_ok() {
                self.set_status(E2eeStatus::Ready, None);
                if let Err(e) = self.top_up_locked(&mut st).await {
                    tracing::warn!(%e, "key package top-up failed");
                }
                if let Err(e) = self.process_welcomes_locked(&mut st, true).await {
                    tracing::warn!(%e, "fetching welcomes failed");
                }
                if st.backup_on_server.is_none() {
                    st.backup_on_server = match ctx.http.key_backup().await {
                        Ok(_) => Some(true),
                        Err(e) if e.is_not_found() => Some(false),
                        Err(_) => None,
                    };
                }
                let _ = self.persist_locked(&mut st).await;
            }
            self.publish_locked(&st);
            r
        };
        if let Err(e) = res {
            tracing::warn!(%e, "E2EE setup failed");
            self.set_status(E2eeStatus::Failed, Some(e.user_message()));
            self.publish().await;
            return;
        }
        self.start_timers();
        self.sync_all().await;
        self.decrypt_store(None).await;
        self.publish().await;
    }

    /// Periodic maintenance: key-package top-up (others claim ours without
    /// telling us). Holds only a weak reference.
    fn start_timers(&self) {
        if self.inner.timers.swap(true, Ordering::AcqRel) {
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        platform::spawn(async move {
            loop {
                platform::sleep(Duration::from_secs(300)).await;
                let Some(inner) = weak.upgrade() else { return };
                let this = E2eeManager { inner };
                if this.inner.stopped.load(Ordering::Acquire) {
                    return;
                }
                let mut st = this.inner.state.lock().await;
                if st.client.is_some()
                    && let Err(e) = this.top_up_locked(&mut st).await
                {
                    tracing::warn!(%e, "key package top-up failed");
                }
            }
        });
    }

    async fn bootstrap_locked(&self, st: &mut State, me: UserId) -> Result<()> {
        let ctx = self.ctx()?;
        let ready_device = ctx.store.read(|s| s.device_id());
        if st.me == Some(me)
            && let Some(c) = &st.client
            && ready_device.is_none_or(|d| d == c.device_id())
        {
            // Reconnect with the same session: nothing to load.
            return Ok(());
        }
        let storage = &self.inner.storage;
        *st = State {
            me: Some(me),
            ..State::default()
        };
        if let Some(b) = storage.load(&storage_key(me, "local")).await? {
            st.local = LocalData::from_bytes(&b);
        }
        if let Some(seed) = st.local.master_seed.clone() {
            st.master = MasterKey::from_bytes(seed.as_slice()).ok();
        }
        if let Some(b) = storage.load(&storage_key(me, "history")).await? {
            st.cache = HistoryCache::from_bytes(&b);
        }
        let snapshot = storage
            .load(&storage_key(me, "snapshot"))
            .await?
            .and_then(|b| E2eeClient::import_snapshot(&b).ok())
            .filter(|c| c.user_id() == me);

        match (snapshot, ready_device) {
            (Some(c), Some(d)) if c.device_id() == d => {
                st.client = Some(c);
            }
            (old, ready) => {
                // Either a new session (no device yet), or this session's
                // device keys were lost. Retire whatever device we can no
                // longer use, then register a fresh one.
                let mut retire: Vec<DeviceId> = Vec::new();
                if let Some(c) = &old {
                    retire.push(c.device_id());
                }
                if let Some(d) = ready {
                    retire.push(d);
                }
                retire.sort();
                retire.dedup();
                for d in retire {
                    match ctx.http.delete_device(d).await {
                        Ok(()) => {}
                        Err(e) if e.is_not_found() => {}
                        Err(e) => return Err(e),
                    }
                }
                self.register_locked(st, me).await?;
            }
        }
        self.refresh_keys_locked(st, me).await?;
        // A device we hold the master key for but that isn't signed (e.g.
        // master restored from a backup on another device): sign it now.
        self.sign_own_device_locked(st).await?;
        self.persist_locked(st).await
    }

    async fn register_locked(&self, st: &mut State, me: UserId) -> Result<()> {
        let http = self.http()?;
        let mut publish_master = false;
        if st.master.is_none() {
            match http.user_cross_signing(me).await {
                Err(e) if e.is_not_found() => {
                    // First device of this account: create the master key.
                    st.master = Some(MasterKey::generate().map_err(crypto)?);
                    publish_master = true;
                }
                Err(e) => return Err(e),
                Ok(_) => {}
            }
        } else if let Ok(server) = http.user_cross_signing(me).await
            && let Some(m) = &st.master
            && server.master_key.as_slice() != m.public_key()
        {
            // Our cached master key was replaced elsewhere; stop using it.
            st.master = None;
            st.local.master_seed = None;
            st.local_dirty = true;
        }
        let key = DeviceKey::generate().map_err(crypto)?;
        let req = key.register_request(self.inner.cfg.device_name.clone(), me, st.master.as_ref());
        let device = http.register_device(&req).await?;
        st.client = Some(E2eeClient::new(key.bind(me, device.id)));
        if let Some(m) = &st.master {
            st.local.master_seed = Some(Bytes(m.to_bytes().to_vec()));
        }
        st.local_dirty = true;
        // The device identity must survive a crash from here on.
        self.persist_locked(st).await?;
        if publish_master && let Some(m) = &st.master {
            let req = m
                .cross_signing_request(me, std::slice::from_ref(&device))
                .map_err(crypto)?;
            http.set_cross_signing(&req).await?;
        }
        if let Ok(ctx) = self.ctx() {
            ctx.store.mutate(|s| s.set_device_id(Some(device.id)));
        }
        Ok(())
    }

    async fn sign_own_device_locked(&self, st: &mut State) -> Result<bool> {
        let (Some(me), Some(master)) = (st.me, st.master.as_ref()) else {
            return Ok(false);
        };
        let Some(own) = st.client.as_ref().map(|c| c.device_id()) else {
            return Ok(false);
        };
        let Some(keys) = st.keys.get(&me) else {
            return Ok(false);
        };
        let Some(device) = keys.devices.iter().find(|d| d.id == own).cloned() else {
            return Ok(false);
        };
        let local_key = st
            .client
            .as_ref()
            .map(|c| c.identity().public_key().to_vec())
            .unwrap_or_default();
        if !own_record_matches(&device, &local_key) {
            tracing::warn!(device = %own, "server lists a different identity key for this device; not signing it");
            return Ok(false);
        }
        let server_master = keys.master.as_ref().map(|m| m.master_key.clone());
        if server_master
            .as_ref()
            .is_some_and(|m| m.as_slice() != master.public_key())
        {
            return Ok(false);
        }
        if server_master.is_some()
            && signature_state(&device, keys.master.as_ref()) == DeviceSignature::Signed
        {
            return Ok(false);
        }
        let req = master
            .cross_signing_request(me, std::slice::from_ref(&device))
            .map_err(crypto)?;
        self.http()?.set_cross_signing(&req).await?;
        self.refresh_keys_locked(st, me).await?;
        Ok(true)
    }

    async fn top_up_locked(&self, st: &mut State) -> Result<()> {
        let http = self.http()?;
        let have = http.key_package_count().await?.count;
        if have >= self.inner.cfg.key_packages_min {
            return Ok(());
        }
        let n = self
            .inner
            .cfg
            .key_packages_target
            .saturating_sub(have)
            .clamp(1, 100) as usize;
        let req = client_of(st)?
            .upload_key_packages_request(n)
            .map_err(crypto)?;
        // Private halves first, then publish.
        self.persist_locked(st).await?;
        http.upload_key_packages(&req).await?;
        Ok(())
    }

    // ── keys of other users ───────────────────────────────────────────────

    async fn fetch_keys(&self, user: UserId) -> Result<UserKeys> {
        let http = self.http()?;
        let devices = match http.user_devices(user).await {
            Ok(d) => d,
            Err(e) if e.is_not_found() => vec![],
            Err(e) => return Err(e),
        };
        let master = match http.user_cross_signing(user).await {
            Ok(m) => Some(m),
            Err(e) if e.is_not_found() => None,
            Err(e) => return Err(e),
        };
        Ok(UserKeys { devices, master })
    }

    async fn refresh_keys_locked(&self, st: &mut State, user: UserId) -> Result<()> {
        let keys = self.fetch_keys(user).await?;
        if st
            .local
            .observe(user, &keys.devices, keys.master.as_ref(), platform::now())
        {
            st.local_dirty = true;
        }
        st.keys.insert(user, keys);
        Ok(())
    }

    async fn keys_locked(&self, st: &mut State, user: UserId) -> Result<UserKeys> {
        if !st.keys.contains_key(&user) {
            self.refresh_keys_locked(st, user).await?;
        }
        st.keys
            .get(&user)
            .cloned()
            .ok_or_else(|| e2ee_err("device list unavailable"))
    }

    /// Users who may read `channel` (including us).
    async fn channel_users_locked(
        &self,
        st: &mut State,
        channel: ChannelId,
    ) -> Result<Vec<UserId>> {
        let ctx = self.ctx()?;
        let Some(ch) = ctx.store.read(|s| s.channel(channel).cloned()) else {
            return Err(e2ee_err("unknown channel"));
        };
        let mut users: Vec<UserId> = match ch.guild_id {
            None => ch.recipients.iter().map(|u| u.id).collect(),
            Some(g) => {
                if let std::collections::hash_map::Entry::Vacant(slot) = st.guild_members.entry(g) {
                    let mut all = Vec::new();
                    let mut after = None;
                    loop {
                        let page = ctx
                            .http
                            .guild_members(
                                g,
                                &MembersQuery {
                                    after,
                                    limit: Some(1000),
                                    query: None,
                                },
                            )
                            .await?;
                        let n = page.len();
                        after = page.last().map(|m| m.user.id);
                        all.extend(page);
                        if n < 1000 || all.len() >= 10_000 {
                            break;
                        }
                    }
                    slot.insert(all);
                }
                let members = st.guild_members.get(&g).cloned().unwrap_or_default();
                ctx.store.read(|s| {
                    members
                        .iter()
                        .filter(|m| !m.pending && s.member_can_view(channel, m))
                        .map(|m| m.user.id)
                        .collect()
                })
            }
        };
        if let Some(me) = st.me
            && !users.contains(&me)
        {
            users.push(me);
        }
        users.sort();
        users.dedup();
        Ok(users)
    }

    // ── handshakes ────────────────────────────────────────────────────────

    /// Apply one envelope; follow-ups (welcomes to post for our own commits
    /// recovered from the log) are handled here.
    async fn apply_locked(&self, st: &mut State, env: &MlsEnvelope) -> Result<Processed> {
        let p = client_of(st)?.process_envelope(env).map_err(crypto_keep)?;
        if let Processed::Commit(c) = &p {
            if let Some(w) = &c.welcome {
                self.post_welcome(c.channel_id, w).await;
            }
            if c.self_removed {
                tracing::info!(channel = %c.channel_id, "removed from E2EE group");
            }
        }
        Ok(p)
    }

    /// Apply a welcome. A welcome for a group we still think we are in is
    /// refused by the crypto layer (it could be a server-made group); if we
    /// were in fact removed and re-added, the log says so: catch up, retry.
    async fn apply_welcome_locked(&self, st: &mut State, env: &MlsEnvelope) -> Result<Processed> {
        let p = self.apply_locked(st, env).await?;
        if let Processed::Skipped {
            channel_id,
            reason: SkipReason::AlreadyMember,
            ..
        } = p
        {
            self.sync_locked(st, channel_id).await?;
            return self.apply_locked(st, env).await;
        }
        Ok(p)
    }

    /// Fetch and apply every handshake after our `last_seq`.
    async fn sync_locked(&self, st: &mut State, channel: ChannelId) -> Result<()> {
        let http = self.http()?;
        for _ in 0..100 {
            let Some(after_seq) = st.client.as_ref().and_then(|c| c.last_seq(channel)) else {
                return Ok(());
            };
            let page = http
                .mls_messages(
                    channel,
                    &MlsQuery {
                        after_seq,
                        limit: Some(MLS_PAGE),
                    },
                )
                .await?;
            let n = page.len();
            let mut lost_race = false;
            for env in &page {
                match self.apply_locked(st, env).await {
                    Ok(Processed::Skipped {
                        reason: SkipReason::LostCreationRace,
                        ..
                    }) => lost_race = true,
                    Ok(_) => {}
                    Err(e) => {
                        st.group_errors.insert(channel, e.user_message());
                        self.persist_locked(st).await?;
                        return Err(e);
                    }
                }
                if lost_race {
                    break;
                }
            }
            st.group_errors.remove(&channel);
            self.persist_locked(st).await?;
            if lost_race {
                // The winner's welcome is (or will be) waiting for us; the
                // next `ensure_locked` / welcome event picks it up.
                return Ok(());
            }
            if n < MLS_PAGE as usize {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Apply pending welcomes. Returns the channels we joined.
    async fn process_welcomes_locked(&self, st: &mut State, force: bool) -> Result<Vec<ChannelId>> {
        let now = platform::now_ms();
        if !force && now - st.last_welcome_fetch < WELCOME_THROTTLE_MS {
            return Ok(vec![]);
        }
        st.last_welcome_fetch = now;
        let welcomes = self.fetch_welcomes().await?;
        let mut joined = Vec::new();
        let mut acks = Vec::new();
        for env in welcomes {
            let Ok(ch) = channel_from_group_id(env.group_id.as_slice()) else {
                continue;
            };
            if !st.seen_welcomes.insert((ch, env.seq)) {
                continue;
            }
            match self.apply_welcome_locked(st, &env).await {
                Ok(Processed::Joined(j)) => {
                    joined.push(j.channel_id);
                    acks.push((ch, env.seq));
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(%e, channel = %ch, "welcome rejected"),
            }
        }
        self.persist_locked(st).await?;
        // Only once the joined groups are persisted.
        self.ack_welcomes(acks);
        for ch in &joined {
            st.group_errors.remove(ch);
            if let Err(e) = self.sync_locked(st, *ch).await {
                tracing::warn!(%e, channel = %ch, "catch-up after welcome failed");
            }
        }
        if !joined.is_empty() {
            let _ = self.top_up_locked(st).await;
        }
        Ok(joined)
    }

    /// Every welcome pending for this device, following the server's
    /// `(channel, seq)` paging.
    async fn fetch_welcomes(&self) -> Result<Vec<MlsEnvelope>> {
        let http = self.http()?;
        let mut out: Vec<MlsEnvelope> = Vec::new();
        let mut q = WelcomesQuery {
            limit: Some(WELCOME_PAGE),
            ..Default::default()
        };
        loop {
            let page = http.welcomes(&q).await?;
            let full = page.len() >= WELCOME_PAGE as usize;
            let next = page.last().and_then(|last| {
                channel_from_group_id(last.group_id.as_slice())
                    .ok()
                    .map(|c| (c, last.seq))
            });
            out.extend(page);
            match next {
                Some((c, seq)) if full && out.len() < WELCOME_MAX => {
                    q.after_channel = Some(c);
                    q.after_seq = Some(seq);
                }
                _ => return Ok(out),
            }
        }
    }

    /// Best effort: tell the server this device has processed (and
    /// persisted) these welcomes so it can drop them. A 404 (already acked,
    /// or an older server without the route) is ignored.
    fn ack_welcomes(&self, acks: Vec<(ChannelId, u64)>) {
        if acks.is_empty() {
            return;
        }
        let Ok(http) = self.http() else { return };
        platform::spawn(async move {
            for (channel, seq) in acks {
                if let Err(e) = http.ack_welcome(channel, seq).await
                    && !matches!(e.status(), Some(404 | 405))
                {
                    tracing::debug!(%e, %channel, seq, "acknowledging welcome failed");
                }
            }
        });
    }

    async fn post_welcome(&self, channel: ChannelId, welcome: &PostMlsRequest) {
        let Ok(http) = self.http() else { return };
        for attempt in 0..3u32 {
            match http.post_mls(channel, welcome).await {
                Ok(_) => return,
                Err(e) if e.is_retryable() => {
                    platform::sleep(platform::backoff(
                        attempt,
                        Duration::from_millis(300),
                        Duration::from_secs(3),
                    ))
                    .await;
                }
                Err(e) => {
                    tracing::warn!(%e, %channel, "posting welcome failed");
                    return;
                }
            }
        }
    }

    /// A commit of ours may be stuck as pending (lost POST response):
    /// resolve it against the log.
    async fn resolve_pending_locked(&self, st: &mut State, channel: ChannelId) -> Result<()> {
        if !st
            .client
            .as_ref()
            .is_some_and(|c| c.has_pending_commit(channel))
        {
            return Ok(());
        }
        self.sync_locked(st, channel).await?;
        if st
            .client
            .as_ref()
            .is_some_and(|c| c.has_pending_commit(channel))
        {
            client_of(st)?.on_commit_rejected(channel).map_err(crypto)?;
            self.persist_locked(st).await?;
        }
        Ok(())
    }

    async fn commit_locked(
        &self,
        st: &mut State,
        channel: ChannelId,
        req: PostMlsRequest,
    ) -> Result<CommitOutcome> {
        let http = self.http()?;
        self.persist_locked(st).await?;
        if let Some(hook) = &self.inner.cfg.before_commit {
            hook(channel).await;
        }
        match http.post_mls(channel, &req).await {
            Ok(resp) => {
                let applied = client_of(st)?
                    .on_commit_accepted(channel, resp.seq)
                    .map_err(crypto)?;
                self.persist_locked(st).await?;
                if let Some(w) = &applied.welcome {
                    self.post_welcome(channel, w).await;
                }
                Ok(CommitOutcome::Accepted)
            }
            Err(e) if e.status() == Some(409) => {
                self.inner.conflicts.fetch_add(1, Ordering::Relaxed);
                // Apply the winner first (this alone may resolve our commit),
                // then drop ours.
                if let Err(e) = self.sync_locked(st, channel).await {
                    tracing::warn!(%e, %channel, "sync after 409 failed");
                }
                let outcome = if st.client.as_ref().is_some_and(|c| c.has_group(channel)) {
                    client_of(st)?.on_commit_rejected(channel).map_err(crypto)?
                } else {
                    RejectOutcome::GroupDiscarded
                };
                self.persist_locked(st).await?;
                Ok(match outcome {
                    RejectOutcome::GroupDiscarded => {
                        self.process_welcomes_locked(st, true).await?;
                        CommitOutcome::GroupDiscarded
                    }
                    _ => CommitOutcome::Conflict,
                })
            }
            Err(e) => {
                // Unknown fate: the log will tell next time.
                let _ = self.resolve_pending_locked(st, channel).await;
                Err(e)
            }
        }
    }

    // ── group lifecycle ───────────────────────────────────────────────────

    /// Make sure we are in the channel's group, creating the group if the
    /// server has none (`create`). Returns the resulting state.
    async fn ensure_locked(
        &self,
        st: &mut State,
        channel: ChannelId,
        create: bool,
    ) -> Result<GroupState> {
        if client_of(st)?.is_member(channel) {
            return Ok(GroupState::Joined);
        }
        self.process_welcomes_locked(st, false).await?;
        let c = client_of(st)?;
        if c.is_member(channel) {
            return Ok(GroupState::Joined);
        }
        if c.has_group(channel) {
            return Ok(GroupState::Removed);
        }
        if !create {
            return Ok(GroupState::Waiting);
        }
        let probe = self
            .http()?
            .mls_messages(
                channel,
                &MlsQuery {
                    after_seq: 0,
                    limit: Some(1),
                },
            )
            .await?;
        if !probe.is_empty() {
            // Someone else created it; a member device will add us.
            return Ok(GroupState::Waiting);
        }
        client_of(st)?.create_group(channel).map_err(crypto)?;
        self.reconcile_locked(st, channel).await?;
        Ok(if client_of(st)?.is_member(channel) {
            GroupState::Joined
        } else {
            GroupState::Waiting
        })
    }

    /// Bring the group's membership in line with who may read the channel.
    async fn reconcile_locked(&self, st: &mut State, channel: ChannelId) -> Result<()> {
        for _ in 0..6 {
            if !st.client.as_ref().is_some_and(|c| c.is_member(channel)) {
                return Ok(());
            }
            self.resolve_pending_locked(st, channel).await?;
            if st
                .client
                .as_ref()
                .and_then(|c| c.last_seq(channel))
                .is_some_and(|s| s > 0)
            {
                self.sync_locked(st, channel).await?;
            }
            if !st.client.as_ref().is_some_and(|c| c.is_member(channel)) {
                return Ok(());
            }
            let me = st.me.ok_or_else(|| e2ee_err("not signed in"))?;
            let own_device = client_of(st)?.device_id();
            let users = self.channel_users_locked(st, channel).await?;
            let mut keys = HashMap::new();
            for u in &users {
                keys.insert(*u, self.keys_locked(st, *u).await?);
            }
            let c = client_of(st)?;
            let members = c.members(channel).map_err(crypto)?;
            let unestablished =
                c.epoch(channel).map_err(crypto)? == 0 && c.last_seq(channel).unwrap_or(0) == 0;

            // Devices to remove: lost access, revoked, invalid signature, key mismatch.
            let mut remove: Vec<DeviceId> = Vec::new();
            for m in &members {
                if m.user_id == me && m.device_id == own_device {
                    continue;
                }
                let keep = users.contains(&m.user_id)
                    && keys.get(&m.user_id).is_some_and(|k| {
                        k.devices.iter().any(|d| {
                            d.id == m.device_id
                                && d.identity_key.as_slice() == m.identity_key
                                && signature_state(d, k.master.as_ref()) != DeviceSignature::Invalid
                        })
                    });
                if !keep {
                    remove.push(m.device_id);
                }
            }
            if !remove.is_empty() {
                let req = client_of(st)?
                    .remove_devices(channel, &remove)
                    .map_err(crypto)?;
                match self.commit_locked(st, channel, req).await? {
                    CommitOutcome::GroupDiscarded => return Ok(()),
                    _ => continue,
                }
            }

            // Devices to add.
            let present: HashSet<DeviceId> = members.iter().map(|m| m.device_id).collect();
            let now = platform::now_ms();
            let mut wanted: Vec<Device> = Vec::new();
            for u in &users {
                let Some(k) = keys.get(u) else { continue };
                let verification = st.local.verification(*u, k.master.as_ref());
                for d in &k.devices {
                    if d.id != own_device
                        && !present.contains(&d.id)
                        && eligible(d, k.master.as_ref(), verification)
                        && !st
                            .kp_backoff
                            .get(&d.id)
                            .is_some_and(|(until, _)| *until > now)
                    {
                        wanted.push(d.clone());
                    }
                }
            }
            let mut claimed: Vec<ClaimedKeyPackage> = Vec::new();
            if !wanted.is_empty() {
                let mut claim_users: Vec<UserId> = wanted.iter().map(|d| d.user_id).collect();
                claim_users.sort();
                claim_users.dedup();
                let all = self
                    .http()?
                    .claim_key_packages(&ClaimKeyPackagesRequest { users: claim_users })
                    .await?;
                let c = client_of(st)?;
                for kp in all {
                    let Some(d) = wanted.iter().find(|d| d.id == kp.device_id) else {
                        continue; // a device already in the group (claims are per user)
                    };
                    match c.inspect_key_package(kp.key_package.as_slice()) {
                        Ok(info)
                            if info.user_id == d.user_id
                                && info.device_id == d.id
                                && info.identity_key.as_slice() == d.identity_key.as_slice() =>
                        {
                            claimed.push(kp)
                        }
                        Ok(_) => tracing::warn!(device = %d.id, "key package identity mismatch"),
                        Err(e) => tracing::warn!(%e, device = %d.id, "invalid key package"),
                    }
                }
                // Devices without a usable key package (e.g. registered a
                // moment ago and still uploading): back off, retry later.
                let mut retry_in: Option<Duration> = None;
                for d in &wanted {
                    if claimed.iter().any(|k| k.device_id == d.id) {
                        st.kp_backoff.remove(&d.id);
                        continue;
                    }
                    let attempts = st.kp_backoff.get(&d.id).map_or(0, |(_, a)| *a);
                    if attempts >= KP_ATTEMPTS {
                        // Probably a stale device that never published key
                        // packages: wait for its owner's next device-list change.
                        st.kp_backoff.insert(d.id, (f64::MAX, attempts));
                        continue;
                    }
                    let wait = Duration::from_millis((2_000u64 << attempts.min(8)).min(300_000));
                    st.kp_backoff
                        .insert(d.id, (now + wait.as_millis() as f64, attempts + 1));
                    retry_in = Some(retry_in.map_or(wait, |r| r.min(wait)));
                }
                if let Some(wait) = retry_in {
                    self.retry_reconcile_after(channel, wait);
                }
            }
            let req = if !claimed.is_empty() {
                let trusted: Vec<Device> = wanted.clone();
                client_of(st)?
                    .add_members_pinned(channel, &claimed, &trusted)
                    .map_err(crypto)?
            } else if unestablished {
                // Nobody to add yet: a self-update establishes the group on
                // the server so later joiners find it.
                client_of(st)?.self_update(channel).map_err(crypto)?
            } else {
                return Ok(());
            };
            match self.commit_locked(st, channel, req).await? {
                CommitOutcome::Accepted => {
                    if claimed.is_empty() {
                        return Ok(());
                    }
                }
                CommitOutcome::Conflict => {}
                CommitOutcome::GroupDiscarded => return Ok(()),
            }
        }
        Ok(())
    }

    fn retry_reconcile_after(&self, channel: ChannelId, wait: Duration) {
        self.spawn(move |this| async move {
            platform::sleep(wait + Duration::from_millis(50)).await;
            this.schedule_reconcile(channel);
        });
    }

    /// Position of our device among the group's members (for staggering).
    fn rank_locked(st: &State, channel: ChannelId) -> usize {
        let Some(c) = st.client.as_ref() else {
            return 0;
        };
        let mut ids = c.member_ids(channel).unwrap_or_default();
        ids.sort();
        ids.iter()
            .position(|(u, d)| *u == c.user_id() && *d == c.device_id())
            .unwrap_or(0)
    }

    /// Reconcile `channel` soon (staggered by rank, coalesced).
    pub fn schedule_reconcile(&self, channel: ChannelId) {
        if let Ok(mut s) = self.inner.scheduled.lock()
            && !s.insert(channel)
        {
            return;
        }
        self.spawn(move |this| async move {
            let rank = {
                let st = this.inner.state.lock().await;
                Self::rank_locked(&st, channel)
            };
            let delay = (this.inner.cfg.reconcile_step * rank as u32)
                .min(this.inner.cfg.reconcile_max_delay);
            if !delay.is_zero() {
                platform::sleep(delay).await;
            }
            if let Ok(mut s) = this.inner.scheduled.lock() {
                s.remove(&channel);
            }
            if let Err(e) = this.reconcile_now(channel).await {
                tracing::warn!(%e, %channel, "E2EE membership update failed");
            }
        });
    }

    /// Reconcile the channel's group membership right away.
    pub async fn reconcile_now(&self, channel: ChannelId) -> Result<()> {
        let r = {
            let mut st = self.inner.state.lock().await;
            if st.client.is_none() {
                return Ok(());
            }
            let r = self.reconcile_locked(&mut st, channel).await;
            self.publish_locked(&st);
            r
        };
        self.retry_decrypts(channel).await;
        r
    }

    /// Join (or create) the channel's group now.
    pub async fn ensure_channel(&self, channel: ChannelId, create: bool) -> Result<GroupState> {
        let r = {
            let mut st = self.inner.state.lock().await;
            if st.client.is_none() {
                return Ok(GroupState::Waiting);
            }
            let r = self.ensure_locked(&mut st, channel, create).await;
            self.publish_locked(&st);
            r
        };
        self.retry_decrypts(channel).await;
        r
    }

    /// Catch up on every group after (re)connecting.
    async fn sync_all(&self) {
        let Ok(ctx) = self.ctx() else { return };
        let channels: Vec<ChannelId> = ctx
            .store
            .read(|s| s.channels().filter(|c| c.e2ee).map(|c| c.id).collect());
        let mut member_of = Vec::new();
        {
            let mut st = self.inner.state.lock().await;
            for ch in &channels {
                if st.client.as_ref().is_some_and(|c| c.is_member(*ch)) {
                    if let Err(e) = self.sync_locked(&mut st, *ch).await {
                        tracing::warn!(%e, channel = %ch, "E2EE catch-up failed");
                    }
                    member_of.push(*ch);
                }
            }
        }
        for ch in member_of {
            self.schedule_reconcile(ch);
        }
    }

    /// A gateway `MLS_MESSAGE`.
    async fn on_envelope(&self, env: MlsEnvelope) {
        let Ok(channel) = channel_from_group_id(env.group_id.as_slice()) else {
            return;
        };
        let mut joined = false;
        {
            let mut st = self.inner.state.lock().await;
            let Some(c) = st.client.as_ref() else { return };
            match env.kind {
                MlsEnvelopeKind::Welcome => {
                    if c.device_id() == env.sender_device
                        || !st.seen_welcomes.insert((channel, env.seq))
                    {
                        return;
                    }
                    match self.apply_welcome_locked(&mut st, &env).await {
                        Ok(Processed::Joined(_)) => {
                            joined = true;
                            st.group_errors.remove(&channel);
                            if self.persist_locked(&mut st).await.is_ok() {
                                self.ack_welcomes(vec![(channel, env.seq)]);
                            }
                            if let Err(e) = self.sync_locked(&mut st, channel).await {
                                tracing::warn!(%e, %channel, "catch-up after welcome failed");
                            }
                            let _ = self.top_up_locked(&mut st).await;
                        }
                        Ok(_) => {}
                        Err(e) => tracing::warn!(%e, %channel, "welcome rejected"),
                    }
                }
                MlsEnvelopeKind::Handshake => {
                    if !c.has_group(channel) {
                        return;
                    }
                    let last = c.last_seq(channel).unwrap_or(0);
                    if env.seq <= last {
                        return;
                    }
                    let direct = env.seq == last + 1;
                    let res = if direct {
                        match self.apply_locked(&mut st, &env).await {
                            Err(_) => self.sync_locked(&mut st, channel).await,
                            Ok(_) => self.persist_locked(&mut st).await,
                        }
                    } else {
                        self.sync_locked(&mut st, channel).await
                    };
                    if let Err(e) = res {
                        tracing::warn!(%e, %channel, "applying handshake failed");
                    }
                    if !st.client.as_ref().is_some_and(|c| c.has_group(channel)) {
                        // Lost a creation race: join the winner's group.
                        let _ = self.process_welcomes_locked(&mut st, true).await;
                    }
                }
                MlsEnvelopeKind::GroupInfo => return,
            }
            self.publish_locked(&st);
        }
        self.retry_decrypts(channel).await;
        if joined {
            // Our inviter may not have added all of our account's devices.
            self.schedule_reconcile(channel);
        }
    }

    async fn on_device_list(&self, user: UserId) {
        let Ok(ctx) = self.ctx() else { return };
        let revoked_self = {
            let mut st = self.inner.state.lock().await;
            if st.client.is_none() {
                return;
            }
            st.keys.remove(&user);
            let stale: Vec<DeviceId> = st
                .local
                .known
                .get(&user)
                .map(|k| k.devices.keys().copied().collect())
                .unwrap_or_default();
            for d in stale {
                st.kp_backoff.remove(&d);
            }
            if let Err(e) = self.refresh_keys_locked(&mut st, user).await {
                tracing::warn!(%e, %user, "refreshing device list failed");
            }
            let own = st.client.as_ref().map(|c| c.device_id());
            let revoked = st.me == Some(user)
                && st
                    .keys
                    .get(&user)
                    .is_some_and(|k| !k.devices.iter().any(|d| Some(d.id) == own));
            let _ = self.persist_locked(&mut st).await;
            self.publish_locked(&st);
            revoked
        };
        if revoked_self {
            self.set_status(
                E2eeStatus::Failed,
                Some("This device's encryption keys were revoked. Sign out and back in to set up encryption again.".into()),
            );
            self.publish().await;
            return;
        }
        // Channels this user may be part of.
        let channels: Vec<ChannelId> = ctx.store.read(|s| {
            s.channels()
                .filter(|c| c.e2ee)
                .filter(|c| c.guild_id.is_some() || c.recipients.iter().any(|r| r.id == user))
                .map(|c| c.id)
                .collect()
        });
        for ch in channels {
            self.schedule_reconcile(ch);
        }
    }

    fn on_membership_change(&self, guild: Option<GuildId>, channel: Option<ChannelId>) {
        let Ok(ctx) = self.ctx() else { return };
        let channels: Vec<ChannelId> = match (guild, channel) {
            (_, Some(c)) => ctx
                .store
                .read(|s| s.channel(c).filter(|c| c.e2ee).map(|c| vec![c.id]))
                .unwrap_or_default(),
            (Some(g), None) => ctx.store.read(|s| {
                s.channels()
                    .filter(|c| c.e2ee && c.guild_id == Some(g))
                    .map(|c| c.id)
                    .collect()
            }),
            (None, None) => vec![],
        };
        if channels.is_empty() {
            return;
        }
        self.spawn(move |this| async move {
            if let Some(g) = guild {
                let mut st = this.inner.state.lock().await;
                st.guild_members.remove(&g);
            }
            for c in channels {
                this.schedule_reconcile(c);
            }
        });
    }

    // ── messages ──────────────────────────────────────────────────────────

    async fn encrypt_body(
        &self,
        channel: ChannelId,
        body: &E2eeMessageBody,
    ) -> Result<EncryptedPayload> {
        let mut st = self.inner.state.lock().await;
        if self.status_now() != E2eeStatus::Ready || st.client.is_none() {
            return Err(e2ee_err("Encryption isn't ready on this device yet."));
        }
        self.resolve_pending_locked(&mut st, channel).await?;
        match self.ensure_locked(&mut st, channel, true).await? {
            GroupState::Joined => {}
            GroupState::Removed => {
                return Err(e2ee_err(
                    "This device was removed from this encrypted conversation.",
                ));
            }
            _ => {
                return Err(e2ee_err(
                    "Waiting for another member's device to add this device to the encrypted conversation. Try again in a moment.",
                ));
            }
        }
        // New devices should be able to read what we are about to send.
        if let Err(e) = self.reconcile_locked(&mut st, channel).await {
            tracing::warn!(%e, %channel, "membership update before send failed");
        }
        self.check_recipients_locked(&mut st, channel).await?;
        let payload = client_of(&mut st)?.encrypt(channel, body).map_err(crypto)?;
        st.cache
            .remember_pending(digest(&payload), channel, body.clone());
        // Never send a ciphertext whose key generation isn't saved.
        self.persist_locked(&mut st).await?;
        self.publish_locked(&st);
        Ok(payload)
    }

    /// Refuse to encrypt if the group holds a device of a user we verified
    /// that our policy would never have added: one not cross-signed by the
    /// verified master key (added by another member, or by a server-made
    /// welcome), or any device after that user's master key changed.
    async fn check_recipients_locked(&self, st: &mut State, channel: ChannelId) -> Result<()> {
        let own = client_of(st)?.device_id();
        let members = client_of(st)?.members(channel).map_err(crypto)?;
        let mut blocked: Vec<UserId> = Vec::new();
        for m in members.iter().filter(|m| m.device_id != own) {
            if blocked.contains(&m.user_id) || !st.local.verified.contains_key(&m.user_id) {
                continue;
            }
            let mut ok = member_acceptable(&st.local, m, st.keys.get(&m.user_id));
            if !ok {
                // Our copy of their keys may be stale (e.g. a device signed a moment ago).
                self.refresh_keys_locked(st, m.user_id).await?;
                ok = member_acceptable(&st.local, m, st.keys.get(&m.user_id));
            }
            if !ok {
                blocked.push(m.user_id);
            }
        }
        let Some(first) = blocked.first() else {
            return Ok(());
        };
        let name = self
            .ctx()
            .ok()
            .and_then(|c| {
                c.store
                    .read(|s| s.user(*first).map(|u| u.shown_name().to_string()))
            })
            .unwrap_or_else(|| "a user you verified".into());
        Err(e2ee_err(format!(
            "Not sent: {name} has a device in this conversation that isn't signed by the key you verified, or their key changed. Compare safety numbers with {name} again (or remove the verification) to send."
        )))
    }

    async fn decrypt_message(&self, message: &Message) -> Result<E2eeMessageBody> {
        let payload = message
            .encrypted
            .as_ref()
            .ok_or_else(|| e2ee_err("message is not encrypted"))?;
        let channel = message.channel_id;
        // The ciphertext names its MLS group (= channel). The message's
        // channel comes from the server, which could otherwise replay a
        // ciphertext from one conversation into another the reader is in.
        if channel_from_group_id(payload.group_id.as_slice()).ok() != Some(channel) {
            return Err(e2ee_err(
                "This message's encrypted content belongs to a different conversation; it was not shown.",
            ));
        }
        let dg = digest(payload);
        let author = message.author.shown_name().to_string();
        let mut st = self.inner.state.lock().await;
        let restored = match st.cache.lookup(message.id, channel, &dg) {
            Lookup::Hit(b) => return Ok(b.clone()),
            Lookup::Restored(b) => Some(b.clone()),
            Lookup::Miss => None,
        };
        let Some(own) = st.client.as_ref().map(|c| c.device_id()) else {
            return restored.ok_or_else(|| e2ee_err("Encryption isn't set up on this device yet."));
        };
        if payload.sender_device == own {
            if let Some(b) = st.cache.confirm_pending(message.id, &dg) {
                self.persist_soon();
                return Ok(b);
            }
            return restored.ok_or_else(|| crypto_friendly(&CryptoError::OwnMessage, &author));
        }
        let mut result = client_of(&mut st)?.decrypt(payload);
        match &result {
            Err(CryptoError::FutureEpoch { .. }) => {
                if self.sync_locked(&mut st, channel).await.is_ok() {
                    result = client_of(&mut st)?.decrypt(payload);
                }
            }
            Err(CryptoError::UnknownGroup(_)) => {
                if let Ok(joined) = self.process_welcomes_locked(&mut st, false).await
                    && joined.contains(&channel)
                {
                    result = client_of(&mut st)?.decrypt(payload);
                }
            }
            _ => {}
        }
        match result {
            Ok(d) => {
                if d.sender_user != message.author.id {
                    return Err(crypto_friendly(
                        &CryptoError::SenderMismatch {
                            claimed: payload.sender_device,
                            actual: d.sender_device,
                        },
                        &author,
                    ));
                }
                let edit_ok = match d.body.edit_of {
                    Some(id) => id == message.id && message.edited_at.is_some(),
                    None => message.edited_at.is_none(),
                };
                if !edit_ok {
                    return Err(e2ee_err(
                        "This message's encrypted content doesn't match the message it was attached to.",
                    ));
                }
                // The sending device must be registered to the sender with the
                // key it signed with: any member can add a leaf claiming to be
                // "(user, some device)", so the credential alone proves little.
                if let Some(key) = d.sender_identity_key {
                    let mut check = sender_device_check(&st, &d, &key);
                    if check != SenderDevice::Registered {
                        // Maybe our copy of the device list is stale.
                        if let Err(e) = self.refresh_keys_locked(&mut st, d.sender_user).await {
                            tracing::warn!(%e, user = %d.sender_user, "refreshing sender devices failed");
                        }
                        check = sender_device_check(&st, &d, &key);
                    }
                    match check {
                        SenderDevice::Registered => {}
                        // Couldn't fetch the list at all: the plaintext's key is
                        // already spent, so don't throw the message away.
                        SenderDevice::Unknown => {
                            tracing::warn!(user = %d.sender_user, "sender device list unavailable")
                        }
                        SenderDevice::NotRegistered => {
                            return Err(e2ee_err(
                                "This message came from a device that isn't registered to its sender; it was not shown.",
                            ));
                        }
                        SenderDevice::KeyMismatch => {
                            return Err(e2ee_err(
                                "The sender's device key doesn't match its registered key; the message was not shown.",
                            ));
                        }
                    }
                }
                st.cache
                    .insert(message.id, channel, Some(dg), d.body.clone());
                self.persist_soon();
                Ok(d.body)
            }
            Err(e) => {
                if let Some(b) = restored {
                    return Ok(b);
                }
                if retryable(&e)
                    && let Ok(mut r) = self.inner.retry.lock()
                {
                    r.entry(channel).or_default().insert(message.id);
                }
                Err(crypto_friendly(&e, &author))
            }
        }
    }

    fn forget_messages(&self, ids: Vec<MessageId>) {
        self.spawn(move |this| async move {
            let mut st = this.inner.state.lock().await;
            let before = st.cache.len();
            for id in ids {
                st.cache.remove(id);
            }
            let changed = st.cache.len() != before;
            drop(st);
            if changed {
                this.persist_soon();
            }
        });
    }

    /// Re-run decryption for messages parked on a missing welcome / epoch.
    async fn retry_decrypts(&self, channel: ChannelId) {
        let ids: Vec<MessageId> = self
            .inner
            .retry
            .lock()
            .ok()
            .and_then(|mut r| r.remove(&channel))
            .map(|s| s.into_iter().collect())
            .unwrap_or_default();
        if ids.is_empty() {
            return;
        }
        let Ok(ctx) = self.ctx() else { return };
        let msgs: Vec<Message> = ctx.store.read(|s| {
            s.messages(channel)
                .map(|w| ids.iter().filter_map(|id| w.get(*id).cloned()).collect())
                .unwrap_or_default()
        });
        for m in msgs {
            let d = match self.decrypt_message(&m).await {
                Ok(b) => Decrypted::Ok(b),
                Err(e) => Decrypted::Failed(e2ee_message(&e)),
            };
            ctx.store.record_decrypted(channel, m.id, d);
        }
    }

    /// Decrypt every loaded encrypted message that has no (good) plaintext yet.
    pub async fn decrypt_store(&self, channel: Option<ChannelId>) {
        let Ok(ctx) = self.ctx() else { return };
        let mut msgs: Vec<Message> = ctx.store.read(|s| {
            s.channels()
                .filter(|c| c.e2ee && channel.is_none_or(|ch| ch == c.id))
                .filter_map(|c| s.messages(c.id))
                .flat_map(|w| w.messages.iter())
                .filter(|m| {
                    m.encrypted.is_some() && !matches!(s.decrypted(m.id), Some(Decrypted::Ok(_)))
                })
                .cloned()
                .collect()
        });
        msgs.sort_by_key(|m| m.id);
        for m in msgs {
            let d = match self.decrypt_message(&m).await {
                Ok(b) => Decrypted::Ok(b),
                Err(e) => Decrypted::Failed(e2ee_message(&e)),
            };
            ctx.store.record_decrypted(m.channel_id, m.id, d);
        }
    }

    // ── attachments ───────────────────────────────────────────────────────

    async fn upload_encrypted(
        &self,
        file: UploadFile,
        progress: Option<ProgressFn>,
    ) -> Result<AttachmentRef> {
        let http = self.http()?;
        let bytes = read_upload(file.data).await?;
        let enc = miackalvin_crypto::attachments::encrypt_attachment(&bytes).map_err(crypto)?;
        let resp = http
            .upload_with_progress(
                UploadKind::EncryptedAttachment,
                UploadFile {
                    // The server sees neither the name nor the type.
                    filename: "encrypted.bin".into(),
                    content_type: "application/octet-stream".into(),
                    data: UploadData::Bytes(enc.ciphertext.clone()),
                },
                progress,
            )
            .await?;
        let att = enc.to_attachment(resp.key, file.filename, file.content_type, None, None);
        if let Ok(mut m) = self.inner.attachments.lock() {
            m.insert(resp.upload_id, att);
        }
        Ok(AttachmentRef {
            upload_id: resp.upload_id,
            filename: None,
            spoiler: false,
            description: None,
            waveform: None,
        })
    }

    /// Download and decrypt an attachment of a decrypted message.
    pub async fn download_attachment(&self, att: &E2eeAttachment) -> Result<Vec<u8>> {
        let http = self.http()?;
        let ciphertext = http.get_bytes(&http.media_url(&att.key)).await?;
        let plain = miackalvin_crypto::attachments::decrypt_attachment(&ciphertext, att)
            .map_err(|_| e2ee_err("The attachment failed its integrity check."))?;
        Ok(plain.to_vec())
    }

    // ── backup ────────────────────────────────────────────────────────────

    fn bundle_locked(st: &State, budget: usize) -> SecretBundle {
        let mut bundle = SecretBundle::new();
        if let Some(m) = &st.master {
            bundle.set_master_key(m);
        }
        bundle.history = st.cache.history(budget);
        bundle
    }

    async fn upload_backup_locked(
        &self,
        st: &mut State,
        secret: BackupSecret<'_>,
        kind: &str,
    ) -> Result<()> {
        let version = st.local.backup_version + 1;
        let mut budget = BACKUP_HISTORY_BUDGET;
        let req = loop {
            let req = encrypt_backup(&Self::bundle_locked(st, budget), secret, version)
                .map_err(crypto)?;
            if req.ciphertext.len() < 1024 * 1024 * 3 / 4 || budget < 4096 {
                break req;
            }
            budget /= 2;
        };
        self.http()?.put_key_backup(&req).await?;
        st.local.backup_version = version;
        st.local.backup_kind = Some(kind.into());
        st.local.last_backup_at = Some(platform::now());
        st.local.last_backup_entries = st.cache.len();
        st.local_dirty = true;
        st.backup_on_server = Some(true);
        self.persist_locked(st).await
    }

    async fn auto_backup_locked(&self, st: &mut State) -> Result<()> {
        let Some(raw) = st.local.recovery_key.clone() else {
            return Ok(());
        };
        let rk = RecoveryKey::from_bytes(raw.as_slice()).map_err(crypto)?;
        self.upload_backup_locked(st, BackupSecret::RecoveryKey(&rk), "recovery_key")
            .await
    }

    /// Step 1 of recovery setup: a fresh recovery key (display form) to show
    /// the user once. Nothing is uploaded until [`Self::confirm_recovery_key`].
    pub fn generate_recovery_key(&self) -> Result<String> {
        let rk = RecoveryKey::generate().map_err(crypto)?;
        let shown = rk.to_display_string().to_string();
        if let Ok(mut p) = self.inner.pending_recovery.lock() {
            *p = Some(rk);
        }
        Ok(shown)
    }

    /// Step 2: the user typed the key back; upload the backup and keep the
    /// key in the encrypted local store for automatic refreshes.
    pub async fn confirm_recovery_key(&self, typed: &str) -> Result<()> {
        let parsed = RecoveryKey::parse(typed)
            .map_err(|_| e2ee_err("That doesn't look like the recovery key shown above."))?;
        let matches = self
            .inner
            .pending_recovery
            .lock()
            .ok()
            .and_then(|p| p.as_ref().map(|rk| rk.as_bytes() == parsed.as_bytes()))
            .unwrap_or(false);
        if !matches {
            return Err(e2ee_err("That doesn't match the recovery key shown above."));
        }
        let mut st = self.inner.state.lock().await;
        client_of(&mut st)?;
        self.upload_backup_locked(&mut st, BackupSecret::RecoveryKey(&parsed), "recovery_key")
            .await?;
        st.local.recovery_key = Some(Bytes(parsed.as_bytes().to_vec()));
        st.local_dirty = true;
        self.persist_locked(&mut st).await?;
        if let Ok(mut p) = self.inner.pending_recovery.lock() {
            *p = None;
        }
        self.publish_locked(&st);
        Ok(())
    }

    /// Protect the backup with a passphrase instead (Argon2id). The
    /// passphrase is never stored, so later refreshes need it again.
    pub async fn backup_with_passphrase(&self, passphrase: &str) -> Result<()> {
        if passphrase.chars().count() < 10 {
            return Err(e2ee_err("Use a passphrase of at least 10 characters."));
        }
        let mut st = self.inner.state.lock().await;
        client_of(&mut st)?;
        self.upload_backup_locked(&mut st, BackupSecret::Passphrase(passphrase), "passphrase")
            .await?;
        st.local.recovery_key = None;
        st.local_dirty = true;
        self.persist_locked(&mut st).await?;
        self.publish_locked(&st);
        Ok(())
    }

    /// The recovery key this device keeps (display form), if any: lets the
    /// user send themselves an unlock link again later.
    pub async fn recovery_key_display(&self) -> Option<String> {
        let st = self.inner.state.lock().await;
        let raw = st.local.recovery_key.as_ref()?;
        RecoveryKey::from_bytes(raw.as_slice())
            .ok()
            .map(|k| k.to_display_string().to_string())
    }

    /// Refresh the backup now (recovery-key backups made on this device).
    pub async fn backup_now(&self) -> Result<()> {
        let mut st = self.inner.state.lock().await;
        if st.local.recovery_key.is_none() {
            return Err(e2ee_err(
                "This device doesn't hold the recovery key. Set up or restore a recovery key first.",
            ));
        }
        self.auto_backup_locked(&mut st).await?;
        self.publish_locked(&st);
        Ok(())
    }

    /// Which secret the server's backup needs, or `None` if there is none.
    ///
    /// Also refreshes the "backup exists" flag in the view: a backup made
    /// on another device since this one started shows up here.
    pub async fn backup_kind(&self) -> Result<Option<BackupKindView>> {
        let res = match self.http()?.key_backup().await {
            Ok(b) => Some(match backup_kind(&b.kdf_params).map_err(crypto)? {
                BackupKind::RecoveryKey => BackupKindView::RecoveryKey,
                BackupKind::Passphrase => BackupKindView::Passphrase,
            }),
            Err(e) if e.is_not_found() => None,
            Err(e) => return Err(e),
        };
        let mut st = self.inner.state.lock().await;
        if st.backup_on_server != Some(res.is_some()) {
            st.backup_on_server = Some(res.is_some());
            self.publish_locked(&st);
        }
        Ok(res)
    }

    /// Restore the master key and message history from the server backup.
    pub async fn restore_from_backup(&self, secret: RestoreSecret) -> Result<RestoreReport> {
        let report = {
            let mut st = self.inner.state.lock().await;
            client_of(&mut st)?;
            let me = st.me.ok_or_else(|| e2ee_err("not signed in"))?;
            let http = self.http()?;
            let backup = http.key_backup().await.map_err(|e| {
                if e.is_not_found() {
                    e2ee_err("There is no key backup for this account yet.")
                } else {
                    e
                }
            })?;
            let rk =
                match &secret {
                    RestoreSecret::RecoveryKey(s) => Some(RecoveryKey::parse(s).map_err(|_| {
                        e2ee_err("That recovery key isn't valid — check for typos.")
                    })?),
                    RestoreSecret::Passphrase(_) => None,
                };
            let backup_secret = match (&secret, &rk) {
                (_, Some(rk)) => BackupSecret::RecoveryKey(rk),
                (RestoreSecret::Passphrase(p), None) => BackupSecret::Passphrase(p),
                _ => return Err(e2ee_err("invalid secret")),
            };
            let bundle = decrypt_backup(&backup, backup_secret).map_err(|e| match e {
                CryptoError::WrongKey => e2ee_err("Wrong recovery key or passphrase."),
                CryptoError::Unsupported(_) => e2ee_err(
                    "This backup needs a different kind of secret (recovery key vs. passphrase).",
                ),
                other => crypto(other),
            })?;
            let mut report = RestoreReport::default();
            if let Some(master) = bundle.master_key().map_err(crypto)? {
                self.refresh_keys_locked(&mut st, me).await?;
                let server = st.keys.get(&me).and_then(|k| k.master.clone());
                if server
                    .as_ref()
                    .is_none_or(|s| s.master_key.as_slice() == master.public_key())
                {
                    st.local.master_seed = Some(Bytes(master.to_bytes().to_vec()));
                    st.master = Some(master);
                    report.master_key = true;
                    st.local_dirty = true;
                    report.device_signed = self.sign_own_device_locked(&mut st).await?;
                }
            }
            report.messages = st.cache.merge_history(&bundle.history);
            st.local.backup_version = st.local.backup_version.max(backup.version);
            match rk {
                Some(rk) => {
                    st.local.recovery_key = Some(Bytes(rk.as_bytes().to_vec()));
                    st.local.backup_kind = Some("recovery_key".into());
                }
                None => st.local.backup_kind = Some("passphrase".into()),
            }
            st.local.last_backup_entries = st.cache.len();
            st.local_dirty = true;
            st.backup_on_server = Some(true);
            self.persist_locked(&mut st).await?;
            self.publish_locked(&st);
            report
        };
        self.decrypt_store(None).await;
        Ok(report)
    }

    /// Last resort when the security key is lost (no device holds it and
    /// there is no usable backup): make a new security key here and sign
    /// this device with it.
    ///
    /// Devices signed by the old key stop counting as verified and are
    /// removed from encrypted conversations until they restore the new key;
    /// contacts who verified us see that our key changed. If this device
    /// keeps the recovery key, the backup is refreshed right away with the
    /// new key; otherwise the caller should offer to set up a new backup.
    pub async fn reset_security_key(&self) -> Result<()> {
        let mut st = self.inner.state.lock().await;
        let me = st.me.ok_or_else(|| e2ee_err("not signed in"))?;
        let own = client_of(&mut st)?.device_id();
        let local_key = client_of(&mut st)?.identity().public_key().to_vec();
        self.refresh_keys_locked(&mut st, me).await?;
        let device = st
            .keys
            .get(&me)
            .and_then(|k| k.devices.iter().find(|d| d.id == own).cloned())
            .ok_or_else(|| e2ee_err("This device isn't registered for encryption yet."))?;
        if !own_record_matches(&device, &local_key) {
            return Err(e2ee_err(
                "The server lists a different key for this device; refusing to sign it.",
            ));
        }
        let master = MasterKey::generate().map_err(crypto)?;
        let req = master
            .cross_signing_request(me, std::slice::from_ref(&device))
            .map_err(crypto)?;
        // Keep the seed before publishing: a crash after the upload must not
        // lose the only copy of the key the server now lists.
        st.local.master_seed = Some(Bytes(master.to_bytes().to_vec()));
        st.master = Some(master);
        st.local_dirty = true;
        self.persist_locked(&mut st).await?;
        self.http()?.set_cross_signing(&req).await?;
        self.refresh_keys_locked(&mut st, me).await?;
        if st.local.recovery_key.is_some()
            && let Err(e) = self.auto_backup_locked(&mut st).await
        {
            tracing::warn!(%e, "refreshing the key backup after a reset failed");
        }
        self.persist_locked(&mut st).await?;
        self.publish_locked(&st);
        drop(st);
        self.sync_all().await;
        Ok(())
    }

    // ── verification & devices ────────────────────────────────────────────

    /// Safety number between us and `user` (over both master keys).
    pub async fn safety_number(&self, user: UserId) -> Result<SafetyNumber> {
        let mut st = self.inner.state.lock().await;
        let me = st.me.ok_or_else(|| e2ee_err("not signed in"))?;
        self.refresh_keys_locked(&mut st, me).await?;
        self.refresh_keys_locked(&mut st, user).await?;
        let _ = self.persist_locked(&mut st).await;
        self.publish_locked(&st);
        let mine = st.keys.get(&me).and_then(|k| k.master.clone());
        let theirs = st.keys.get(&user).and_then(|k| k.master.clone());
        match (mine, theirs) {
            (Some(a), Some(b)) => {
                let sn = SafetyNumber::from_keys(&a, &b).map_err(crypto)?;
                st.compared.insert(user, b.master_key.clone());
                Ok(sn)
            }
            (None, _) => Err(e2ee_err("Your account has no cross-signing key yet.")),
            (_, None) => Err(e2ee_err("This user hasn't set up encryption yet.")),
        }
    }

    /// Mark `user` as verified (or forget the verification).
    ///
    /// Verifying pins the master key behind the last
    /// [`safety_number`](Self::safety_number) shown for `user` — the one the
    /// user actually compared — and fails if the server now reports another.
    pub async fn set_verified(&self, user: UserId, verified: bool) -> Result<()> {
        let mut st = self.inner.state.lock().await;
        if verified {
            let compared = st.compared.get(&user).cloned().ok_or_else(|| {
                e2ee_err("Compare safety numbers with this user before marking them verified.")
            })?;
            self.refresh_keys_locked(&mut st, user).await?;
            let key = st
                .keys
                .get(&user)
                .and_then(|k| k.master.as_ref())
                .map(|m| m.master_key.clone())
                .ok_or_else(|| e2ee_err("This user hasn't set up encryption yet."))?;
            if key != compared {
                st.compared.remove(&user);
                return Err(e2ee_err(
                    "This user's keys changed while you were comparing. Compare the new safety number before verifying.",
                ));
            }
            st.local.verified.insert(user, key);
            st.local.dismiss_user(user);
        } else {
            st.local.verified.remove(&user);
        }
        st.local_dirty = true;
        self.persist_locked(&mut st).await?;
        self.publish_locked(&st);
        Ok(())
    }

    pub async fn dismiss_notice(&self, id: u64) {
        let mut st = self.inner.state.lock().await;
        if st.local.dismiss(id) {
            st.local_dirty = true;
            let _ = self.persist_locked(&mut st).await;
            self.publish_locked(&st);
        }
    }

    /// Refresh a user's device list now (UI: opening a profile / settings).
    pub async fn refresh_user(&self, user: UserId) -> Result<()> {
        let mut st = self.inner.state.lock().await;
        self.refresh_keys_locked(&mut st, user).await?;
        let _ = self.persist_locked(&mut st).await;
        self.publish_locked(&st);
        Ok(())
    }

    /// Revoke one of our other devices (it leaves every group).
    pub async fn revoke_device(&self, device: DeviceId) -> Result<()> {
        {
            let st = self.inner.state.lock().await;
            if st.client.as_ref().is_some_and(|c| c.device_id() == device) {
                return Err(e2ee_err("Sign out to remove this device."));
            }
        }
        self.http()?.delete_device(device).await?;
        if let Some(me) = self.ctx()?.store.read(|s| s.my_user_id()) {
            self.on_device_list(me).await;
        }
        Ok(())
    }

    pub async fn rename_device(&self, device: DeviceId, name: &str) -> Result<()> {
        self.http()?
            .update_device(
                device,
                &UpdateDeviceRequest {
                    name: name.trim().to_string(),
                },
            )
            .await?;
        if let Some(me) = self.ctx()?.store.read(|s| s.my_user_id()) {
            self.refresh_user(me).await?;
        }
        Ok(())
    }

    /// Cross-sign another of our devices with the master key this device holds.
    ///
    /// Prefer [`sign_device_checked`](Self::sign_device_checked): this signs
    /// whatever identity key the server lists for `device` right now.
    pub async fn sign_device(&self, device: DeviceId) -> Result<()> {
        self.sign_device_inner(device, None).await
    }

    /// Like [`sign_device`](Self::sign_device), but only if the device's
    /// identity key still has `fingerprint` (the
    /// [`key_fingerprint`] the user compared with the one shown on that
    /// device). Stops the server from swapping in a key of its own.
    pub async fn sign_device_checked(&self, device: DeviceId, fingerprint: &str) -> Result<()> {
        self.sign_device_inner(device, Some(fingerprint)).await
    }

    async fn sign_device_inner(&self, device: DeviceId, fingerprint: Option<&str>) -> Result<()> {
        let mut st = self.inner.state.lock().await;
        if let Some(me) = st.me {
            self.refresh_keys_locked(&mut st, me).await?;
        }
        let me = st.me.ok_or_else(|| e2ee_err("not signed in"))?;
        let master = st
            .master
            .as_ref()
            .ok_or_else(|| e2ee_err("This device doesn't hold your cross-signing key. Restore it from your key backup first."))?;
        let d = st
            .keys
            .get(&me)
            .and_then(|k| k.devices.iter().find(|d| d.id == device).cloned())
            .ok_or_else(|| e2ee_err("unknown device"))?;
        if let Some(fp) = fingerprint
            && key_fingerprint(d.identity_key.as_slice()) != fp
        {
            return Err(e2ee_err(
                "This device's key changed since it was shown; check its key again before verifying it.",
            ));
        }
        let req = master
            .cross_signing_request(me, std::slice::from_ref(&d))
            .map_err(crypto)?;
        self.http()?.set_cross_signing(&req).await?;
        self.refresh_keys_locked(&mut st, me).await?;
        let _ = self.persist_locked(&mut st).await;
        self.publish_locked(&st);
        Ok(())
    }

    // ── test / diagnostics accessors ──────────────────────────────────────

    pub async fn device_id(&self) -> Option<DeviceId> {
        self.inner
            .state
            .lock()
            .await
            .client
            .as_ref()
            .map(|c| c.device_id())
    }

    /// `(user, device)` members of a channel's group as this device sees it.
    pub async fn group_members(&self, channel: ChannelId) -> Vec<(UserId, DeviceId)> {
        let st = self.inner.state.lock().await;
        let mut m = st
            .client
            .as_ref()
            .and_then(|c| c.member_ids(channel).ok())
            .unwrap_or_default();
        m.sort();
        m
    }

    pub async fn epoch(&self, channel: ChannelId) -> Option<u64> {
        let st = self.inner.state.lock().await;
        st.client.as_ref().and_then(|c| c.epoch(channel).ok())
    }

    pub async fn is_member(&self, channel: ChannelId) -> bool {
        let st = self.inner.state.lock().await;
        st.client.as_ref().is_some_and(|c| c.is_member(channel))
    }

    /// Plaintext cached for a message (own sends, decrypted, restored).
    pub async fn cached_body(&self, message: MessageId) -> Option<E2eeMessageBody> {
        let st = self.inner.state.lock().await;
        st.cache.body(message).cloned()
    }

    /// Decrypt a message directly (bypassing the store).
    pub async fn decrypt_for_test(&self, message: &Message) -> Result<E2eeMessageBody> {
        self.decrypt_message(message).await
    }
}

/// What the sender's device list says about the device a message came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SenderDevice {
    Registered,
    /// We have no device list for the sender.
    Unknown,
    NotRegistered,
    KeyMismatch,
}

fn sender_device_check(
    st: &State,
    d: &miackalvin_crypto::session::Decrypted,
    key: &[u8],
) -> SenderDevice {
    let Some(k) = st.keys.get(&d.sender_user) else {
        return SenderDevice::Unknown;
    };
    match k.devices.iter().find(|x| x.id == d.sender_device) {
        None => SenderDevice::NotRegistered,
        Some(dev) if dev.identity_key.as_slice() == key => SenderDevice::Registered,
        Some(_) => SenderDevice::KeyMismatch,
    }
}

/// May we encrypt to `member` under our trust policy? Only users we verified
/// are restricted: every device of theirs in the group must be registered
/// with the key it has in the group and be [`eligible`] (cross-signed by the
/// verified master key). Other members may have added devices we would not
/// have, so the group's membership alone is not enough.
fn member_acceptable(
    local: &LocalData,
    member: &miackalvin_crypto::session::MemberInfo,
    keys: Option<&UserKeys>,
) -> bool {
    let master = keys.and_then(|k| k.master.as_ref());
    let verification = local.verification(member.user_id, master);
    if verification == Verification::Unverified {
        return true;
    }
    keys.is_some_and(|k| {
        k.devices.iter().any(|d| {
            d.id == member.device_id
                && d.user_id == member.user_id
                && d.identity_key.as_slice() == member.identity_key
                && eligible(d, master, verification)
        })
    })
}

/// Our own device record as the server lists it is only signed if it carries
/// the identity key this device actually holds: the server could otherwise
/// get a key of its choosing cross-signed by our master key.
fn own_record_matches(device: &Device, local_key: &[u8]) -> bool {
    !local_key.is_empty() && device.identity_key.as_slice() == local_key
}

/// Keep `FutureEpoch` etc. distinguishable for callers of `apply_locked`.
fn crypto_keep(e: CryptoError) -> ClientError {
    ClientError::E2ee(e.to_string())
}

fn crypto_friendly(e: &CryptoError, author: &str) -> ClientError {
    ClientError::E2ee(friendly(e, author))
}

/// The user-facing text of an error from [`E2ee::decrypt`].
pub fn e2ee_message(e: &ClientError) -> String {
    match e {
        ClientError::E2ee(m) => m.clone(),
        other => other.user_message(),
    }
}

async fn read_upload(data: UploadData) -> Result<Vec<u8>> {
    match data {
        UploadData::Bytes(b) => Ok(b),
        #[cfg(target_arch = "wasm32")]
        UploadData::Blob(blob) => super::web::read_blob(&blob).await,
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl E2ee for E2eeManager {
    fn status(&self) -> E2eeStatus {
        self.status_now()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn attach(&self, ctx: E2eeContext) {
        if let Ok(mut c) = self.inner.ctx.lock() {
            *c = Some(ctx);
        }
    }

    fn on_event(&self, event: &Event) {
        if self.inner.stopped.load(Ordering::Acquire) {
            return;
        }
        match event {
            Event::Ready(_) => self.spawn(|this| async move { this.start().await }),
            Event::MlsMessage(env) => {
                let env = env.clone();
                self.spawn(move |this| async move { this.on_envelope(env).await });
            }
            Event::DeviceListUpdate { user_id } => {
                let u = *user_id;
                self.spawn(move |this| async move { this.on_device_list(u).await });
            }
            Event::ChannelCreate(c) if c.e2ee => {
                let me = self
                    .ctx()
                    .ok()
                    .and_then(|x| x.store.read(|s| s.my_user_id()));
                if c.guild_id.is_none() && c.owner_id.is_some() && c.owner_id == me {
                    // We created this group DM: set up its group.
                    let id = c.id;
                    self.spawn(move |this| async move {
                        if let Err(e) = this.ensure_channel(id, true).await {
                            tracing::warn!(%e, channel = %id, "creating E2EE group failed");
                        }
                    });
                } else {
                    self.on_membership_change(c.guild_id, Some(c.id));
                }
            }
            Event::ChannelUpdate(c) if c.e2ee => self.on_membership_change(None, Some(c.id)),
            Event::MemberAdd(m) | Event::MemberUpdate(m) => {
                self.on_membership_change(Some(m.guild_id), None)
            }
            Event::MemberRemove { guild_id, .. } | Event::RoleDelete { guild_id, .. } => {
                self.on_membership_change(Some(*guild_id), None)
            }
            Event::RoleCreate(r) | Event::RoleUpdate(r) => {
                self.on_membership_change(Some(r.guild_id), None)
            }
            Event::GuildCreate(g) => self.on_membership_change(Some(g.guild.id), None),
            // Deleted messages: drop their plaintext too.
            Event::MessageDelete { message_id, .. } => self.forget_messages(vec![*message_id]),
            Event::MessageDeleteBulk { message_ids, .. } => {
                self.forget_messages(message_ids.clone())
            }
            _ => {}
        }
    }

    async fn encrypt(&self, channel: &Channel, body: &E2eeMessageBody) -> Result<EncryptedPayload> {
        self.encrypt_body(channel.id, body).await
    }

    async fn decrypt(&self, _channel: &Channel, message: &Message) -> Result<E2eeMessageBody> {
        self.decrypt_message(message).await
    }

    fn remember_sent(&self, message: &Message, body: &E2eeMessageBody) {
        let Some(p) = message.encrypted.as_ref() else {
            return;
        };
        let dg = digest(p);
        let (id, channel, body) = (message.id, message.channel_id, body.clone());
        self.spawn(move |this| async move {
            let mut st = this.inner.state.lock().await;
            if st.cache.confirm_pending(id, &dg).is_none() {
                st.cache.insert(id, channel, Some(dg), body);
            }
            drop(st);
            this.persist_soon();
        });
    }

    fn shutdown(&self) {
        E2eeManager::shutdown(self);
    }

    fn take_attachments(&self, refs: &[AttachmentRef]) -> Vec<E2eeAttachment> {
        let Ok(mut m) = self.inner.attachments.lock() else {
            return vec![];
        };
        refs.iter().filter_map(|r| m.remove(&r.upload_id)).collect()
    }

    async fn upload_attachment(
        &self,
        file: UploadFile,
        progress: Option<ProgressFn>,
    ) -> Result<AttachmentRef> {
        self.upload_encrypted(file, progress).await
    }

    async fn prepare_channel(&self, channel: ChannelId) {
        if self.status_now() != E2eeStatus::Ready {
            return;
        }
        if let Err(e) = self.ensure_channel(channel, true).await {
            tracing::warn!(%e, %channel, "preparing E2EE channel failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_errors_name_the_sender() {
        let c = ChannelId::new();
        let s = friendly(&CryptoError::UnknownGroup(c), "bob");
        assert!(s.contains("waiting for keys from bob"), "{s}");
        assert!(retryable(&CryptoError::UnknownGroup(c)));
        assert!(!retryable(&CryptoError::AlreadyDecrypted));
        assert_eq!(
            storage_key(UserId::NIL, "snapshot"),
            format!("{}:snapshot", UserId::NIL)
        );
    }

    fn device(user: UserId, master: Option<&MasterKey>) -> (Device, [u8; 32]) {
        let key = DeviceKey::generate().unwrap();
        let req = key.register_request("d", user, master);
        let pk: [u8; 32] = req.identity_key.as_slice().try_into().unwrap();
        (
            Device {
                id: DeviceId::new(),
                user_id: user,
                name: "d".into(),
                identity_key: req.identity_key,
                cross_signature: req.cross_signature,
                created_at: chrono::Utc::now(),
                last_seen_at: None,
            },
            pk,
        )
    }

    fn member(d: &Device, key: [u8; 32]) -> miackalvin_crypto::session::MemberInfo {
        miackalvin_crypto::session::MemberInfo {
            user_id: d.user_id,
            device_id: d.id,
            identity_key: key,
        }
    }

    /// Audit 2026-12 E2EE-02: who may receive our messages once we verified a user.
    #[test]
    fn verified_users_only_receive_on_signed_registered_devices() {
        let bob = UserId::new();
        let master = MasterKey::generate().unwrap();
        let xs = CrossSigningKey {
            user_id: bob,
            master_key: Bytes(master.public_key().to_vec()),
            updated_at: chrono::Utc::now(),
        };
        let (signed, signed_pk) = device(bob, Some(&master));
        let (unsigned, unsigned_pk) = device(bob, None);
        let keys = UserKeys {
            devices: vec![signed.clone(), unsigned.clone()],
            master: Some(xs.clone()),
        };
        let mut local = LocalData::default();
        // Not verified: trust on first use, anything registered goes.
        assert!(member_acceptable(
            &local,
            &member(&unsigned, unsigned_pk),
            Some(&keys)
        ));
        local.verified.insert(bob, xs.master_key.clone());
        assert!(member_acceptable(
            &local,
            &member(&signed, signed_pk),
            Some(&keys)
        ));
        assert!(!member_acceptable(
            &local,
            &member(&unsigned, unsigned_pk),
            Some(&keys)
        ));
        // A leaf whose key differs from the registered one.
        assert!(!member_acceptable(
            &local,
            &member(&signed, [5; 32]),
            Some(&keys)
        ));
        // A made-up device that isn't registered at all.
        let (ghost, ghost_pk) = device(bob, Some(&master));
        assert!(!member_acceptable(
            &local,
            &member(&ghost, ghost_pk),
            Some(&keys)
        ));
        // No key info at all.
        assert!(!member_acceptable(
            &local,
            &member(&signed, signed_pk),
            None
        ));
        // Master key replaced (by the server): nothing of Bob's is acceptable.
        let other = MasterKey::generate().unwrap();
        let (resigned, resigned_pk) = device(bob, Some(&other));
        let swapped = UserKeys {
            devices: vec![resigned.clone()],
            master: Some(CrossSigningKey {
                master_key: Bytes(other.public_key().to_vec()),
                ..xs
            }),
        };
        assert!(!member_acceptable(
            &local,
            &member(&resigned, resigned_pk),
            Some(&swapped)
        ));
    }

    /// Audit 2026-12 E2EE-06: a message's sending device must be registered.
    #[test]
    fn sender_device_must_be_registered_with_its_key() {
        let alice = UserId::new();
        let (dev, pk) = device(alice, None);
        let decrypted = |device_id| miackalvin_crypto::session::Decrypted {
            channel_id: ChannelId::new(),
            body: E2eeMessageBody {
                content: String::new(),
                attachments: vec![],
                reply_to: None,
                mentions: vec![],
                sticker: None,
                edit_of: None,
            },
            sender_user: alice,
            sender_device: device_id,
            sender_identity_key: Some(pk),
            epoch: 1,
        };
        let mut st = State::default();
        assert_eq!(
            sender_device_check(&st, &decrypted(dev.id), &pk),
            SenderDevice::Unknown
        );
        st.keys.insert(
            alice,
            UserKeys {
                devices: vec![dev.clone()],
                master: None,
            },
        );
        assert_eq!(
            sender_device_check(&st, &decrypted(dev.id), &pk),
            SenderDevice::Registered
        );
        assert_eq!(
            sender_device_check(&st, &decrypted(DeviceId::new()), &pk),
            SenderDevice::NotRegistered
        );
        assert_eq!(
            sender_device_check(&st, &decrypted(dev.id), &[1; 32]),
            SenderDevice::KeyMismatch
        );
    }

    /// Audit 2026-12 E2EE-04.
    #[test]
    fn own_device_is_only_signed_with_its_real_key() {
        let (dev, pk) = device(UserId::new(), None);
        assert!(own_record_matches(&dev, &pk));
        assert!(!own_record_matches(&dev, &[3; 32]));
        assert!(!own_record_matches(&dev, &[]));
    }
}
