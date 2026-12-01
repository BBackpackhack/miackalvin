//! Plaintext cache for E2EE messages.
//!
//! MLS deletes a message key after the first decryption (forward secrecy)
//! and a device can never decrypt its own ciphertexts, so every plaintext we
//! see — decrypted or sent — is cached here and persisted (encrypted at rest
//! by the [`super::CryptoStore`]). Entries are keyed by message id and carry
//! a digest of the ciphertext they belong to, so an edit (new ciphertext for
//! the same id) is never answered with the stale body.
//!
//! Own messages are cached by ciphertext digest at encryption time
//! (`pending`), because the gateway's MESSAGE_CREATE can overtake the HTTP
//! response that tells us the message id.

use miackalvin_crypto::backup::HistoryEntry;
use miackalvin_proto::models::{E2eeMessageBody, EncryptedPayload};
use miackalvin_proto::{ChannelId, MessageId};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};

/// Entries kept before the oldest are evicted.
const MAX_ENTRIES: usize = 50_000;
/// Unconfirmed own sends kept (a crash between encrypt and response).
const MAX_PENDING: usize = 256;

/// First 16 bytes of SHA-256 over the ciphertext, hex.
pub(crate) fn digest(payload: &EncryptedPayload) -> String {
    let d = Sha256::digest(payload.ciphertext.as_slice());
    d[..16].iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    #[serde(rename = "c")]
    channel: ChannelId,
    /// `None` for entries restored from a key backup (ciphertext unknown).
    #[serde(rename = "d", default, skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    #[serde(rename = "b")]
    body: E2eeMessageBody,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    entries: Vec<(MessageId, Entry)>,
    #[serde(default)]
    pending: Vec<(String, ChannelId, E2eeMessageBody)>,
}

/// What the cache knows about a ciphertext.
pub(crate) enum Lookup<'a> {
    /// Exact match for this ciphertext.
    Hit(&'a E2eeMessageBody),
    /// A body for this message id restored from a backup (ciphertext
    /// unknown): use it if MLS can't decrypt.
    Restored(&'a E2eeMessageBody),
    Miss,
}

#[derive(Debug, Default)]
pub(crate) struct HistoryCache {
    entries: BTreeMap<MessageId, Entry>,
    pending: HashMap<String, (ChannelId, E2eeMessageBody)>,
    dirty: bool,
}

impl HistoryCache {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let p: Persisted = serde_json::from_slice(bytes).unwrap_or_default();
        Self {
            entries: p.entries.into_iter().collect(),
            pending: p.pending.into_iter().map(|(d, c, b)| (d, (c, b))).collect(),
            dirty: false,
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let p = Persisted {
            entries: self.entries.iter().map(|(k, v)| (*k, v.clone())).collect(),
            pending: self
                .pending
                .iter()
                .map(|(d, (c, b))| (d.clone(), *c, b.clone()))
                .collect(),
        };
        serde_json::to_vec(&p).unwrap_or_default()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Entries only answer for the channel they were cached in: message ids
    /// and channels come from the server, which must not be able to show a
    /// plaintext from one conversation in another.
    pub fn lookup(&self, id: MessageId, channel: ChannelId, digest: &str) -> Lookup<'_> {
        match self.entries.get(&id) {
            Some(e) if e.channel != channel => Lookup::Miss,
            Some(e) if e.digest.as_deref() == Some(digest) => Lookup::Hit(&e.body),
            Some(e) if e.digest.is_none() => Lookup::Restored(&e.body),
            _ => Lookup::Miss,
        }
    }

    /// Latest known body for a message, whatever ciphertext it came from.
    pub fn body(&self, id: MessageId) -> Option<&E2eeMessageBody> {
        self.entries.get(&id).map(|e| &e.body)
    }

    pub fn insert(
        &mut self,
        id: MessageId,
        channel: ChannelId,
        digest: Option<String>,
        body: E2eeMessageBody,
    ) {
        self.entries.insert(
            id,
            Entry {
                channel,
                digest,
                body,
            },
        );
        while self.entries.len() > MAX_ENTRIES {
            self.entries.pop_first();
        }
        self.dirty = true;
    }

    pub fn remove(&mut self, id: MessageId) {
        if self.entries.remove(&id).is_some() {
            self.dirty = true;
        }
    }

    /// Remember the plaintext of a ciphertext we just produced.
    pub fn remember_pending(&mut self, digest: String, channel: ChannelId, body: E2eeMessageBody) {
        if self.pending.len() >= MAX_PENDING {
            self.pending.clear();
        }
        self.pending.insert(digest, (channel, body));
        self.dirty = true;
    }

    /// Move a pending own send under its message id.
    pub fn confirm_pending(&mut self, id: MessageId, digest: &str) -> Option<E2eeMessageBody> {
        let (channel, body) = self.pending.remove(digest)?;
        self.insert(id, channel, Some(digest.to_string()), body.clone());
        Some(body)
    }

    /// Newest-first entries whose rough encoded size fits `budget` bytes
    /// (key backups are capped at 1 MiB server-side).
    pub fn history(&self, budget: usize) -> Vec<HistoryEntry> {
        let mut used = 0usize;
        let mut out = Vec::new();
        for (id, e) in self.entries.iter().rev() {
            let cost = 160
                + e.body.content.len() * 2
                + e.body.attachments.len() * 400
                + e.body.mentions.len() * 40;
            if used + cost > budget {
                break;
            }
            used += cost;
            out.push(HistoryEntry {
                channel_id: e.channel,
                message_id: *id,
                body: e.body.clone(),
            });
        }
        out
    }

    /// Add entries from a backup; existing entries win. Returns how many were new.
    pub fn merge_history(&mut self, history: &[HistoryEntry]) -> usize {
        let mut n = 0;
        for h in history {
            if !self.entries.contains_key(&h.message_id) {
                self.insert(h.message_id, h.channel_id, None, h.body.clone());
                n += 1;
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_proto::DeviceId;
    use miackalvin_proto::bytes::Bytes;

    fn body(t: &str) -> E2eeMessageBody {
        E2eeMessageBody {
            content: t.into(),
            attachments: vec![],
            reply_to: None,
            mentions: vec![],
            sticker: None,
            edit_of: None,
        }
    }

    fn payload(ct: &[u8]) -> EncryptedPayload {
        EncryptedPayload {
            group_id: Bytes(vec![0; 16]),
            epoch: 1,
            ciphertext: Bytes(ct.to_vec()),
            sender_device: DeviceId::new(),
        }
    }

    #[test]
    fn edits_miss_and_pending_confirm() {
        let mut c = HistoryCache::default();
        let ch = ChannelId::new();
        let id = MessageId::new();
        let d1 = digest(&payload(b"one"));
        let d2 = digest(&payload(b"two"));
        assert_ne!(d1, d2);
        c.remember_pending(d1.clone(), ch, body("hello"));
        assert!(matches!(c.lookup(id, ch, &d1), Lookup::Miss));
        assert_eq!(c.confirm_pending(id, &d1).unwrap().content, "hello");
        assert!(matches!(c.lookup(id, ch, &d1), Lookup::Hit(b) if b.content == "hello"));
        // an edit (different ciphertext) is not answered from the cache
        assert!(matches!(c.lookup(id, ch, &d2), Lookup::Miss));
        // the same id + ciphertext presented in another channel is not answered
        assert!(matches!(c.lookup(id, ChannelId::new(), &d1), Lookup::Miss));

        let restored = c.to_bytes();
        let c2 = HistoryCache::from_bytes(&restored);
        assert!(matches!(c2.lookup(id, ch, &d1), Lookup::Hit(_)));
    }

    #[test]
    fn history_budget_and_merge() {
        let mut c = HistoryCache::default();
        let ch = ChannelId::new();
        let ids: Vec<MessageId> = (0..10).map(|_| MessageId::new()).collect();
        for (i, id) in ids.iter().enumerate() {
            c.insert(*id, ch, Some(format!("{i}")), body(&"x".repeat(100)));
        }
        let h = c.history(1000);
        assert!(!h.is_empty() && h.len() < 10);
        assert_eq!(h[0].message_id, ids[9], "newest first");

        let mut fresh = HistoryCache::default();
        assert_eq!(fresh.merge_history(&c.history(usize::MAX)), 10);
        assert!(matches!(
            fresh.lookup(ids[0], ch, "whatever"),
            Lookup::Restored(_)
        ));
        assert_eq!(fresh.merge_history(&c.history(usize::MAX)), 0);
    }
}
