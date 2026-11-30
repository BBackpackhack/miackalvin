//! Per-channel message window.
//!
//! The window is a contiguous, ascending (by id = creation time) slice of the
//! channel history capped at `cap` messages. It is either *attached* to the
//! present (`has_more_after == false`, live MESSAGE_CREATEs are appended) or
//! *detached* after the user scrolled far back / jumped to an old message
//! (live messages are not appended; "jump to present" reloads the latest page).
//!
//! Optimistically sent messages live in [`ChannelMessages::pending`] until the
//! server confirms them (by `nonce`) or the send fails.

use miackalvin_proto::MessageId;
use miackalvin_proto::models::Message;
use miackalvin_proto::rest::CreateMessageRequest;

/// Which history page was fetched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageKind {
    /// Newest messages (`GET /messages?limit=`).
    Latest,
    /// Older than this id (`?before=`).
    Before(MessageId),
    /// Newer than this id (`?after=`).
    After(MessageId),
    /// Centred on this id (`?around=`), for jump-to-message.
    Around(MessageId),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PendingState {
    Sending,
    Failed(String),
}

/// A message the user sent that the server hasn't confirmed yet.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingMessage {
    pub nonce: String,
    /// Synthetic message used for rendering (temporary id, local author).
    pub message: Message,
    pub state: PendingState,
    /// The original request, for retry.
    pub request: CreateMessageRequest,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChannelMessages {
    /// Ascending by id.
    pub messages: Vec<Message>,
    /// Older history exists beyond the window.
    pub has_more_before: bool,
    /// Newer messages exist beyond the window (detached from the present).
    pub has_more_after: bool,
    /// At least one page has been fetched (otherwise only live messages).
    pub loaded: bool,
    pub pending: Vec<PendingMessage>,
}

impl Default for ChannelMessages {
    /// An empty, not-yet-loaded window (older history assumed to exist).
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            has_more_before: true,
            has_more_after: false,
            loaded: false,
            pending: Vec::new(),
        }
    }
}

impl ChannelMessages {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_attached(&self) -> bool {
        !self.has_more_after
    }

    pub fn oldest(&self) -> Option<MessageId> {
        self.messages.first().map(|m| m.id)
    }

    pub fn newest(&self) -> Option<MessageId> {
        self.messages.last().map(|m| m.id)
    }

    fn position(&self, id: MessageId) -> Result<usize, usize> {
        self.messages.binary_search_by(|m| m.id.cmp(&id))
    }

    pub fn get(&self, id: MessageId) -> Option<&Message> {
        self.position(id).ok().map(|i| &self.messages[i])
    }

    pub fn get_mut(&mut self, id: MessageId) -> Option<&mut Message> {
        match self.position(id) {
            Ok(i) => Some(&mut self.messages[i]),
            Err(_) => None,
        }
    }

    /// Insert or replace one message keeping order. Returns true if changed.
    fn upsert(&mut self, m: Message) -> bool {
        match self.position(m.id) {
            Ok(i) => {
                if self.messages[i] == m {
                    false
                } else {
                    self.messages[i] = m;
                    true
                }
            }
            Err(i) => {
                self.messages.insert(i, m);
                true
            }
        }
    }

    /// A live MESSAGE_CREATE. Confirms a pending message with the same nonce.
    pub fn insert_live(&mut self, m: Message, cap: usize) -> bool {
        let mut changed = false;
        if let Some(n) = &m.nonce
            && let Some(i) = self.pending.iter().position(|p| &p.nonce == n)
        {
            self.pending.remove(i);
            changed = true;
        }
        if self.has_more_after {
            // Detached: the user is reading old history; don't splice.
            return changed;
        }
        changed |= self.upsert(m);
        self.trim_oldest(cap);
        changed
    }

    /// Replace an existing message (MESSAGE_UPDATE). Unknown ids are ignored.
    pub fn update(&mut self, m: Message) -> bool {
        match self.position(m.id) {
            Ok(i) => {
                if self.messages[i] != m {
                    self.messages[i] = m;
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        }
    }

    pub fn remove(&mut self, id: MessageId) -> bool {
        match self.position(id) {
            Ok(i) => {
                self.messages.remove(i);
                true
            }
            Err(_) => false,
        }
    }

    fn trim_oldest(&mut self, cap: usize) {
        if self.messages.len() > cap {
            let excess = self.messages.len() - cap;
            self.messages.drain(..excess);
            self.has_more_before = true;
        }
    }

    fn trim_newest(&mut self, cap: usize) {
        if self.messages.len() > cap {
            self.messages.truncate(cap);
            self.has_more_after = true;
        }
    }

    /// Merge a fetched history page (as returned by the API: newest first).
    ///
    /// `limit` is the page size that was requested (a short page means the
    /// end of history was reached), `channel_last` the channel's
    /// `last_message_id` (to know whether the window reaches the present).
    pub fn merge_page(
        &mut self,
        mut page: Vec<Message>,
        kind: PageKind,
        limit: usize,
        cap: usize,
        channel_last: Option<MessageId>,
    ) {
        page.sort_by_key(|m| m.id);
        page.dedup_by_key(|m| m.id);
        let full = page.len() >= limit;
        match kind {
            PageKind::Latest => {
                // Contiguous with what we have, unless the page is full and
                // starts after our newest message (events were missed).
                let overlaps = match (page.first(), self.newest()) {
                    (Some(oldest_in_page), Some(newest_here)) => {
                        oldest_in_page.id <= newest_here || !full
                    }
                    _ => true,
                };
                let was_loaded = self.loaded && !self.has_more_after;
                if !overlaps || self.has_more_after {
                    // Possible gap (or we were detached): keep only what's newer
                    // than the page (live messages that raced the fetch).
                    let newest_in_page = page.last().map(|m| m.id);
                    self.messages
                        .retain(|m| newest_in_page.is_some_and(|n| m.id > n));
                    self.has_more_before = full;
                } else if !was_loaded {
                    self.has_more_before = full;
                }
                for m in page {
                    self.upsert(m);
                }
                self.has_more_after = false;
                self.trim_oldest(cap);
            }
            PageKind::Before(_) => {
                for m in page {
                    self.upsert(m);
                }
                self.has_more_before = full;
                self.trim_newest(cap);
            }
            PageKind::After(_) => {
                for m in page {
                    self.upsert(m);
                }
                let reached_present =
                    !full || channel_last.is_some_and(|l| self.newest().is_some_and(|n| n >= l));
                if reached_present {
                    self.has_more_after = false;
                }
                self.trim_oldest(cap);
            }
            PageKind::Around(_) => {
                self.messages = page;
                self.has_more_before = true;
                self.has_more_after =
                    !channel_last.is_some_and(|l| self.newest().is_some_and(|n| n >= l));
                self.trim_oldest(cap);
            }
        }
        self.loaded = true;
    }

    pub fn pending(&self, nonce: &str) -> Option<&PendingMessage> {
        self.pending.iter().find(|p| p.nonce == nonce)
    }

    pub fn pending_mut(&mut self, nonce: &str) -> Option<&mut PendingMessage> {
        self.pending.iter_mut().find(|p| p.nonce == nonce)
    }

    /// The server returned the created message (HTTP response). Equivalent to
    /// receiving it over the gateway; whichever arrives first wins.
    pub fn confirm(&mut self, nonce: &str, m: Message, cap: usize) -> bool {
        let removed = self
            .pending
            .iter()
            .position(|p| p.nonce == nonce)
            .map(|i| self.pending.remove(i))
            .is_some();
        let mut m = m;
        if m.nonce.is_none() {
            m.nonce = Some(nonce.to_string());
        }
        let inserted = if self.has_more_after {
            false
        } else {
            let c = self.upsert(m);
            self.trim_oldest(cap);
            c
        };
        removed || inserted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_proto::models::{User, UserFlags};
    use miackalvin_proto::{ChannelId, UserId};

    fn msg(id: MessageId) -> Message {
        Message {
            id,
            channel_id: ChannelId::NIL,
            guild_id: None,
            author: User {
                id: UserId::NIL,
                username: "u".into(),
                display_name: None,
                avatar: None,
                flags: UserFlags::empty(),
                avatar_decoration: None,
                name_style: Default::default(),
            },
            kind: Default::default(),
            content: String::new(),
            encrypted: None,
            flags: Default::default(),
            edited_at: None,
            reply_to: None,
            referenced: None,
            mentions: vec![],
            mention_roles: vec![],
            mention_everyone: false,
            attachments: vec![],
            embeds: vec![],
            reactions: vec![],
            stickers: vec![],
            pinned: false,
            thread_id: None,
            poll: None,
            webhook_id: None,
            interaction: None,
            nonce: None,
        }
    }

    fn ids(n: usize) -> Vec<MessageId> {
        let mut v: Vec<MessageId> = (0..n).map(|_| MessageId::new()).collect();
        v.sort();
        v
    }

    fn page(ids: &[MessageId]) -> Vec<Message> {
        // API order: newest first
        ids.iter().rev().map(|i| msg(*i)).collect()
    }

    #[test]
    fn latest_then_older_pages_merge() {
        let all = ids(30);
        let mut w = ChannelMessages::new();
        w.merge_page(
            page(&all[20..]),
            PageKind::Latest,
            10,
            100,
            all.last().copied(),
        );
        assert_eq!(w.messages.len(), 10);
        assert!(w.has_more_before);
        assert!(w.is_attached());
        w.merge_page(page(&all[10..20]), PageKind::Before(all[20]), 10, 100, None);
        assert_eq!(w.messages.len(), 20);
        assert!(w.has_more_before);
        w.merge_page(page(&all[5..10]), PageKind::Before(all[10]), 10, 100, None);
        assert_eq!(w.messages.len(), 25);
        assert!(!w.has_more_before, "short page = beginning of history");
        let got: Vec<_> = w.messages.iter().map(|m| m.id).collect();
        assert_eq!(got, all[5..].to_vec());
    }

    #[test]
    fn live_messages_append_and_trim() {
        let all = ids(8);
        let mut w = ChannelMessages::new();
        w.merge_page(page(&all[..4]), PageKind::Latest, 50, 5, Some(all[3]));
        assert!(!w.has_more_before);
        for id in &all[4..] {
            assert!(w.insert_live(msg(*id), 5));
        }
        assert_eq!(w.messages.len(), 5);
        assert!(w.has_more_before, "trimmed old side");
        assert_eq!(w.newest(), Some(all[7]));
        // duplicates are ignored
        assert!(!w.insert_live(msg(all[7]), 5));
    }

    #[test]
    fn loading_older_beyond_cap_detaches() {
        let all = ids(12);
        let mut w = ChannelMessages::new();
        w.merge_page(page(&all[8..]), PageKind::Latest, 4, 6, Some(all[11]));
        w.merge_page(page(&all[4..8]), PageKind::Before(all[8]), 4, 6, None);
        assert_eq!(w.messages.len(), 6);
        assert!(w.has_more_after, "newest trimmed → detached");
        // live messages are not spliced into a detached window
        let newer = MessageId::new();
        assert!(!w.insert_live(msg(newer), 6));
        assert!(w.get(newer).is_none());
        // scrolling back down re-attaches
        w.merge_page(
            page(&all[10..]),
            PageKind::After(all[9]),
            4,
            6,
            Some(all[11]),
        );
        assert!(w.is_attached());
    }

    #[test]
    fn latest_with_gap_replaces_window() {
        let all = ids(40);
        let mut w = ChannelMessages::new();
        w.merge_page(page(&all[..10]), PageKind::Latest, 10, 100, Some(all[9]));
        // reconnect after missing 20 messages: the latest page doesn't overlap
        w.merge_page(page(&all[30..]), PageKind::Latest, 10, 100, Some(all[39]));
        let got: Vec<_> = w.messages.iter().map(|m| m.id).collect();
        assert_eq!(got, all[30..].to_vec());
        assert!(w.has_more_before);
    }

    #[test]
    fn pending_confirmed_by_nonce() {
        let mut w = ChannelMessages::new();
        let mut synthetic = msg(MessageId::new());
        synthetic.nonce = Some("n1".into());
        w.pending.push(PendingMessage {
            nonce: "n1".into(),
            message: synthetic,
            state: PendingState::Sending,
            request: Default::default(),
        });
        let mut real = msg(MessageId::new());
        real.nonce = Some("n1".into());
        assert!(w.insert_live(real.clone(), 50));
        assert!(w.pending.is_empty());
        assert_eq!(w.messages.len(), 1);
        // HTTP response arriving afterwards is a no-op
        assert!(!w.confirm("n1", real, 50));
        assert_eq!(w.messages.len(), 1);
    }
}
