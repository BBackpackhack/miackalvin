//! In-memory stand-in for the server's E2EE relay, with the same semantics:
//!
//! * per-group monotonically increasing `seq` (handshakes and welcomes share it);
//! * exactly one handshake (commit) accepted per epoch — first wins, the rest
//!   get a 409-style [`Conflict`];
//! * welcomes are routed to the listed recipient devices only;
//! * key packages are claimed one per device and consumed on claim.

#![allow(dead_code)]

use chrono::Utc;
use miackalvin_crypto::identity::DeviceKey;
use miackalvin_crypto::session::{CommitApplied, E2eeClient, Processed};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::ids::{ChannelId, DeviceId, UserId};
use miackalvin_proto::models::{E2eeMessageBody, MlsEnvelope, MlsEnvelopeKind};
use miackalvin_proto::rest::{ClaimedKeyPackage, MlsQuery, PostMlsRequest, PostMlsResponse};
use std::collections::{BTreeMap, HashMap, VecDeque};

/// HTTP 409: another commit already took this epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Conflict;

#[derive(Default)]
struct GroupLog {
    epoch: u64,
    next_seq: u64,
    log: Vec<MlsEnvelope>,
}

#[derive(Default)]
pub struct FakeRelay {
    groups: HashMap<ChannelId, GroupLog>,
    welcomes: HashMap<DeviceId, Vec<MlsEnvelope>>,
    key_packages: BTreeMap<UserId, BTreeMap<DeviceId, VecDeque<Bytes>>>,
}

impl FakeRelay {
    pub fn new() -> Self {
        Self::default()
    }

    /// `POST /e2ee/key-packages`
    pub fn upload_key_packages(&mut self, user: UserId, device: DeviceId, kps: Vec<Bytes>) -> u32 {
        let q = self
            .key_packages
            .entry(user)
            .or_default()
            .entry(device)
            .or_default();
        q.extend(kps);
        q.len() as u32
    }

    /// `POST /e2ee/key-packages/claim`: one key package per device of each
    /// user (never the requester's own device), consumed.
    pub fn claim(&mut self, users: &[UserId], requester: DeviceId) -> Vec<ClaimedKeyPackage> {
        let mut out = Vec::new();
        for user in users {
            if let Some(devices) = self.key_packages.get_mut(user) {
                for (device, q) in devices.iter_mut() {
                    if *device == requester {
                        continue;
                    }
                    if let Some(kp) = q.pop_front() {
                        out.push(ClaimedKeyPackage {
                            user_id: *user,
                            device_id: *device,
                            key_package: kp,
                        });
                    }
                }
            }
        }
        out
    }

    /// `POST /e2ee/groups/{channel}/messages`
    pub fn post(
        &mut self,
        channel: ChannelId,
        sender: DeviceId,
        req: PostMlsRequest,
    ) -> Result<PostMlsResponse, Conflict> {
        let g = self.groups.entry(channel).or_insert_with(|| GroupLog {
            epoch: 0,
            next_seq: 1,
            log: Vec::new(),
        });
        match req.kind {
            MlsEnvelopeKind::Handshake => {
                let epoch = req.epoch.expect("handshake without epoch");
                if epoch != g.epoch {
                    return Err(Conflict);
                }
                g.epoch += 1;
            }
            MlsEnvelopeKind::Welcome => {
                assert!(!req.recipients.is_empty(), "welcome without recipients")
            }
            MlsEnvelopeKind::GroupInfo => {}
        }
        let seq = g.next_seq;
        g.next_seq += 1;
        let env = MlsEnvelope {
            seq,
            group_id: Bytes(channel.0.as_bytes().to_vec()),
            sender_device: sender,
            kind: req.kind,
            payload: req.payload,
            created_at: Utc::now(),
        };
        match req.kind {
            MlsEnvelopeKind::Welcome => {
                for r in &req.recipients {
                    self.welcomes.entry(*r).or_default().push(env.clone());
                }
            }
            _ => g.log.push(env),
        }
        Ok(PostMlsResponse { seq })
    }

    /// `GET /e2ee/groups/{channel}/messages?after_seq=`
    pub fn fetch(&self, channel: ChannelId, query: &MlsQuery) -> Vec<MlsEnvelope> {
        let Some(g) = self.groups.get(&channel) else {
            return Vec::new();
        };
        let limit = query.limit.unwrap_or(u32::MAX) as usize;
        g.log
            .iter()
            .filter(|e| e.seq > query.after_seq)
            .take(limit)
            .cloned()
            .collect()
    }

    /// `GET /e2ee/welcomes` (and acknowledge).
    pub fn take_welcomes(&mut self, device: DeviceId) -> Vec<MlsEnvelope> {
        self.welcomes.remove(&device).unwrap_or_default()
    }

    pub fn server_epoch(&self, channel: ChannelId) -> u64 {
        self.groups.get(&channel).map_or(0, |g| g.epoch)
    }
}

/// One device in a test: a crypto client plus convenience wrappers that drive
/// the [`FakeRelay`] the way the real client workstream would.
pub struct Dev {
    pub client: E2eeClient,
}

impl Dev {
    pub fn new(user: UserId) -> Self {
        let key = DeviceKey::generate().unwrap();
        // The server would assign this id on registration.
        let identity = key.bind(user, DeviceId::new());
        Self {
            client: E2eeClient::new(identity),
        }
    }

    pub fn user(&self) -> UserId {
        self.client.user_id()
    }

    pub fn device(&self) -> DeviceId {
        self.client.device_id()
    }

    pub fn publish_key_packages(&mut self, relay: &mut FakeRelay, n: usize) {
        let kps = self.client.generate_key_packages(n).unwrap();
        relay.upload_key_packages(self.user(), self.device(), kps);
    }

    /// Post a commit; on acceptance merge it and post the welcome (if any).
    pub fn commit(
        &mut self,
        relay: &mut FakeRelay,
        channel: ChannelId,
        req: PostMlsRequest,
    ) -> Result<CommitApplied, Conflict> {
        let resp = relay.post(channel, self.device(), req)?;
        let applied = self.client.on_commit_accepted(channel, resp.seq).unwrap();
        if let Some(w) = applied.welcome.clone() {
            relay.post(channel, self.device(), w).unwrap();
        }
        Ok(applied)
    }

    /// Claim key packages for `users` and add them.
    pub fn add_users(
        &mut self,
        relay: &mut FakeRelay,
        channel: ChannelId,
        users: &[UserId],
    ) -> CommitApplied {
        let claimed = relay.claim(users, self.device());
        assert!(!claimed.is_empty(), "no key packages to claim");
        let req = self.client.add_members(channel, &claimed).unwrap();
        self.commit(relay, channel, req).expect("commit rejected")
    }

    /// Fetch and apply all handshakes after our last applied seq.
    pub fn sync(&mut self, relay: &FakeRelay, channel: ChannelId) -> Vec<Processed> {
        let after_seq = self.client.last_seq(channel).unwrap_or(0);
        relay
            .fetch(
                channel,
                &MlsQuery {
                    after_seq,
                    limit: None,
                },
            )
            .iter()
            .map(|env| self.client.process_envelope(env).unwrap())
            .collect()
    }

    /// Fetch and apply pending welcomes.
    pub fn accept_welcomes(&mut self, relay: &mut FakeRelay) -> Vec<Processed> {
        relay
            .take_welcomes(self.device())
            .iter()
            .map(|env| self.client.process_envelope(env).unwrap())
            .collect()
    }

    /// Accept welcomes and then catch up on later handshakes.
    pub fn join(&mut self, relay: &mut FakeRelay, channel: ChannelId) {
        let joined = self.accept_welcomes(relay);
        assert!(
            joined
                .iter()
                .any(|p| matches!(p, Processed::Joined(j) if j.channel_id == channel)),
            "expected to join {channel}: {joined:?}"
        );
        self.sync(relay, channel);
    }
}

pub fn body(text: &str) -> E2eeMessageBody {
    E2eeMessageBody {
        content: text.to_owned(),
        attachments: Vec::new(),
        reply_to: None,
        mentions: Vec::new(),
        sticker: None,
        edit_of: None,
    }
}

/// Sorted `(user, device)` list, for comparing member views.
pub fn member_set(dev: &Dev, channel: ChannelId) -> Vec<(UserId, DeviceId)> {
    let mut m = dev.client.member_ids(channel).unwrap();
    m.sort();
    m
}
