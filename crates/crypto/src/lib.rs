//! # miackalvin-crypto
//!
//! End-to-end encryption for Miackalvin DMs, group DMs and `e2ee` guild
//! channels, built on MLS (RFC 9420) via `openmls` 0.8 with ciphersuite
//! `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`.
//!
//! Pure library: **no network or filesystem I/O**. The client does HTTP and
//! persistence; this crate turns wire types from `miackalvin-proto` into
//! state transitions. Compiles for native and `wasm32-unknown-unknown`.
//!
//! ## Modules
//!
//! | module | what |
//! |---|---|
//! | [`identity`] | [`DeviceKey`] → [`DeviceIdentity`] (Ed25519 = MLS credential key, credential encodes `(user, device)`), [`MasterKey`] cross-signing, [`verify_device`] |
//! | [`session`] | [`E2eeClient`]: key packages, groups, commits, envelopes, encrypt/decrypt, snapshots |
//! | [`storage`] | [`MlsProvider`]: in-memory openmls provider exportable as bytes |
//! | [`attachments`] | AES-256-GCM file encryption → [`E2eeAttachment`](miackalvin_proto::models::E2eeAttachment) fields |
//! | [`verify`] | [`SafetyNumber`]: 60-digit safety numbers + QR payload |
//! | [`backup`] | [`RecoveryKey`], passphrase (Argon2id), encrypted [`SecretBundle`] |
//!
//! ## Device setup
//!
//! ```text
//! master = MasterKey::generate()                 // once per user; keep in the backup
//! key    = DeviceKey::generate()
//! POST /e2ee/devices  key.register_request(name, user_id, Some(&master))  -> Device { id, .. }
//! client = E2eeClient::new(key.bind(user_id, device.id))
//! PUT  /e2ee/cross-signing  master.cross_signing_request(user_id, &[devices..])  (first time / rotation)
//! POST /e2ee/key-packages   client.upload_key_packages_request(n)   (top up when the count is low)
//! ```
//!
//! ## Group model (what the server does)
//!
//! * One MLS group per E2EE channel; **group id = channel UUID bytes**.
//! * Every handshake this crate emits is a **commit** posted with
//!   `PostMlsRequest { kind: Handshake, epoch: Some(e) }`, where `e` is the
//!   epoch it was created in. The server accepts exactly one commit per epoch
//!   (others → 409) and assigns a per-group increasing `seq`; clients apply
//!   handshakes in `seq` order. We never post standalone proposals.
//! * Welcomes are posted with explicit `recipients` (device ids) and fetched by
//!   new devices from `/e2ee/welcomes`. The welcome payload is
//!   `b"MKW1" || u64 BE commit_seq || MLSMessage(Welcome)`, so a joiner knows
//!   where to resume (`Joined::resume_after_seq`).
//! * Application messages are `EncryptedPayload`s carried in normal message
//!   create/edit requests; plaintext is JSON `E2eeMessageBody`, padded.
//!
//! ## Client flows
//!
//! **Create + add** (DM creation, member joins, role change granting access):
//! ```text
//! client.create_group(channel)                       // only if the server has no group yet
//! claimed = POST /e2ee/key-packages/claim {users}
//! req = client.add_members(channel, &claimed)        // or add_members_pinned(.., &devices)
//! POST /e2ee/groups/{channel}/messages req
//!   200 {seq} -> applied = client.on_commit_accepted(channel, seq)
//!               POST applied.welcome (Some when devices were added)
//!   409       -> see "conflicts"
//! ```
//! `remove_devices` / `remove_user(s)` / `self_update` work the same way (no welcome).
//!
//! **Receiving** (gateway `MLS_MESSAGE`, or `GET .../messages?after_seq=client.last_seq(channel)`,
//! and `GET /e2ee/welcomes`): feed each envelope to [`E2eeClient::process_envelope`]
//! in `seq` order. It returns [`Processed`](session::Processed): `Commit`
//! (membership changes, `self_removed`, `discarded_own_commit`, and — for
//! our own commit seen in the log — the `welcome` to post), `Joined`
//! (fetch handshakes after `resume_after_seq` next), `Proposal`, or `Skipped`
//! (duplicates, stale epochs, unknown group, …). Re-feeding is harmless.
//! [`CryptoError::FutureEpoch`] means handshakes are missing: fetch & retry.
//!
//! **Conflicts (409):** fetch & process handshakes after `last_seq` first
//! (this confirms our commit if it is in the log, or discards it if another
//! one won), then call [`E2eeClient::on_commit_rejected`] (no-op if already
//! resolved), then redo the operation. If our group was only ever local (two
//! devices created the same DM concurrently) the loser's state is discarded
//! (`RejectOutcome::GroupDiscarded` / `SkipReason::LostCreationRace`) and it
//! joins via the winner's welcome.
//!
//! **Messages:** [`E2eeClient::encrypt`] → put the `EncryptedPayload` in the
//! message request; [`E2eeClient::decrypt`] → [`Decrypted`](session::Decrypted)
//! with the authenticated `sender_user`/`sender_device` (checked against the
//! payload's `sender_device`) and `sender_identity_key` to compare with the
//! cross-signed device list. A ciphertext can be decrypted **once**, and a
//! device cannot decrypt its own messages: cache plaintexts locally (and in
//! the backup's `history`).
//!
//! **Persistence:** after any mutating call check
//! [`E2eeClient::needs_persist`] and store [`E2eeClient::export_snapshot`]
//! encrypted at rest; restore with [`E2eeClient::import_snapshot`]. Persist
//! after `encrypt` *before* sending.
//!
//! ## Trust
//!
//! Each MLS member is a `(user, device, identity_key)`. A device is trusted if
//! its identity key carries a valid cross-signature from the user's master key
//! ([`verify_device`]) *and* that master key was verified by the user via
//! [`SafetyNumber`] / QR. Key packages are always checked against the claimed
//! `(user, device)`; [`E2eeClient::add_members_pinned`] additionally pins the
//! registered identity key. Leaf updates that change a member's identity or
//! signature key are rejected.
//!
//! ## Secrets
//!
//! Secret keys are wrapped in `zeroize` types where practical (the openmls
//! storage map is wiped on drop; copies made inside openmls can't be reached).
//! No `unsafe`.

#![forbid(unsafe_code)]

pub mod attachments;
pub mod backup;
pub mod error;
pub mod identity;
pub mod session;
pub mod storage;
mod util;
pub mod verify;

pub use backup::{RecoveryKey, SecretBundle};
pub use error::{CryptoError, Result};
pub use identity::{CredentialIdentity, DeviceIdentity, DeviceKey, MasterKey, verify_device};
pub use session::{CIPHERSUITE, E2eeClient};
pub use storage::MlsProvider;
pub use verify::SafetyNumber;
