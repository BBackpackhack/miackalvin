//! Tracks live (and recently disconnected, resumable) gateway sessions.
//!
//! Each session owns a sequence counter and a bounded replay buffer. Events are
//! appended to the buffer even while the socket is briefly disconnected, so a
//! `Resume` within [`GATEWAY_RESUME_WINDOW_SECS`] replays exactly what was missed.

use dashmap::{DashMap, DashSet};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::limits::{GATEWAY_REPLAY_BUFFER, GATEWAY_RESUME_WINDOW_SECS};
use miackalvin_proto::models::{Presence, Status};
use miackalvin_proto::{GuildId, SessionId, UserId};
use parking_lot_shim::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Tiny wrapper so we don't pull another dependency: std Mutex that ignores poisoning.
mod parking_lot_shim {
    pub struct Mutex<T>(std::sync::Mutex<T>);
    impl<T> Mutex<T> {
        pub fn new(t: T) -> Self {
            Self(std::sync::Mutex::new(t))
        }
        pub fn lock(&self) -> std::sync::MutexGuard<'_, T> {
            self.0.lock().unwrap_or_else(|e| e.into_inner())
        }
    }
}

/// What a connection task receives.
#[derive(Debug, Clone)]
pub enum Outbound {
    Dispatch {
        seq: u64,
        event: Arc<Event>,
    },
    /// Close the socket with this code.
    Close(u16, &'static str),
}

const OUTBOUND_QUEUE: usize = 2048;

pub struct SessionState {
    pub user_id: UserId,
    pub auth_session: SessionId,
    seq: u64,
    buffer: VecDeque<(u64, Arc<Event>)>,
    tx: Option<mpsc::Sender<Outbound>>,
    disconnected_at: Option<Instant>,
    pub guilds: std::collections::HashSet<GuildId>,
}

pub struct GatewaySession {
    /// Gateway session id (random string, distinct from the auth session).
    pub id: String,
    pub state: Mutex<SessionState>,
}

impl GatewaySession {
    pub fn user_id(&self) -> UserId {
        self.state.lock().user_id
    }

    /// Append an event and push it to the live socket if connected.
    pub fn push(&self, event: Arc<Event>) {
        let mut s = self.state.lock();
        s.seq += 1;
        let seq = s.seq;
        s.buffer.push_back((seq, event.clone()));
        while s.buffer.len() > GATEWAY_REPLAY_BUFFER {
            s.buffer.pop_front();
        }
        if let Some(tx) = &s.tx
            && tx.try_send(Outbound::Dispatch { seq, event }).is_err()
        {
            // Slow consumer: drop the socket; the client resumes and replays.
            tracing::warn!(session = %self.id, "outbound queue full; disconnecting");
            s.tx = None;
            s.disconnected_at = Some(Instant::now());
        }
    }

    pub fn close(&self, code: u16, reason: &'static str) {
        let s = self.state.lock();
        if let Some(tx) = &s.tx {
            let _ = tx.try_send(Outbound::Close(code, reason));
        }
    }
}

#[derive(Default)]
pub struct Registry {
    sessions: DashMap<String, Arc<GatewaySession>>,
    by_user: DashMap<UserId, DashSet<String>>,
    by_auth: DashMap<SessionId, DashSet<String>>,
    by_guild: DashMap<GuildId, DashSet<UserId>>,
    presences: DashMap<UserId, Presence>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a freshly identified session and return its receiver.
    pub fn register(
        &self,
        user_id: UserId,
        auth_session: SessionId,
        guilds: impl IntoIterator<Item = GuildId>,
    ) -> (Arc<GatewaySession>, mpsc::Receiver<Outbound>) {
        let (tx, rx) = mpsc::channel(OUTBOUND_QUEUE);
        let guilds: std::collections::HashSet<GuildId> = guilds.into_iter().collect();
        for g in &guilds {
            self.by_guild.entry(*g).or_default().insert(user_id);
        }
        let id = crate::util::random_token(18);
        let sess = Arc::new(GatewaySession {
            id: id.clone(),
            state: Mutex::new(SessionState {
                user_id,
                auth_session,
                seq: 0,
                buffer: VecDeque::new(),
                tx: Some(tx),
                disconnected_at: None,
                guilds,
            }),
        });
        self.sessions.insert(id.clone(), sess.clone());
        self.by_user.entry(user_id).or_default().insert(id.clone());
        self.by_auth.entry(auth_session).or_default().insert(id);
        (sess, rx)
    }

    /// Resume: re-attach a socket and get the events after `seq`.
    pub fn resume(
        &self,
        id: &str,
        auth_session: SessionId,
        seq: u64,
    ) -> Option<(
        Arc<GatewaySession>,
        mpsc::Receiver<Outbound>,
        Vec<(u64, Arc<Event>)>,
    )> {
        let sess = self.sessions.get(id)?.clone();
        let (tx, rx) = mpsc::channel(OUTBOUND_QUEUE);
        let missed = {
            let mut s = sess.state.lock();
            if s.auth_session != auth_session {
                return None;
            }
            if seq > s.seq {
                return None;
            }
            // Gap: the oldest buffered event is newer than seq+1.
            if let Some((first, _)) = s.buffer.front() {
                if *first > seq + 1 {
                    return None;
                }
            } else if s.seq != seq {
                return None;
            }
            s.tx = Some(tx);
            s.disconnected_at = None;
            s.buffer.iter().filter(|(n, _)| *n > seq).cloned().collect()
        };
        Some((sess, rx, missed))
    }

    /// Socket dropped: keep the session around for resume.
    /// The socket task ended. Callers must drop their `Receiver` first: we only
    /// detach if the current sender's receiver is gone, so a socket that already
    /// resumed this session (before the server noticed the old one died) keeps
    /// receiving events.
    pub fn mark_disconnected(&self, sess: &GatewaySession) {
        let mut s = sess.state.lock();
        if s.tx.as_ref().is_none_or(|tx| tx.is_closed()) {
            s.tx = None;
            s.disconnected_at = Some(Instant::now());
        }
    }

    /// Remove sessions that have been disconnected longer than the resume window.
    /// Returns users that went fully offline.
    /// Returns `(gateway_session_id, user, went_offline)` for each removed session.
    pub fn sweep(&self) -> Vec<(String, UserId, bool)> {
        let window = Duration::from_secs(GATEWAY_RESUME_WINDOW_SECS);
        let dead: Vec<String> = self
            .sessions
            .iter()
            .filter(|e| {
                e.state
                    .lock()
                    .disconnected_at
                    .is_some_and(|t| t.elapsed() > window)
            })
            .map(|e| e.key().clone())
            .collect();
        let mut out = vec![];
        for id in dead {
            let Some(user) = self.sessions.get(&id).map(|s| s.user_id()) else {
                continue;
            };
            let went_offline = self.remove(&id).is_some();
            out.push((id, user, went_offline));
        }
        out
    }

    /// Remove a session; returns the user id if that was their last session.
    pub fn remove(&self, id: &str) -> Option<UserId> {
        let (_, sess) = self.sessions.remove(id)?;
        let (user, auth, guilds) = {
            let s = sess.state.lock();
            (s.user_id, s.auth_session, s.guilds.clone())
        };
        if let Some(set) = self.by_auth.get(&auth) {
            set.remove(id);
        }
        self.by_auth.remove_if(&auth, |_, s| s.is_empty());
        let last = if let Some(set) = self.by_user.get(&user) {
            set.remove(id);
            set.is_empty()
        } else {
            true
        };
        if last {
            self.by_user.remove_if(&user, |_, s| s.is_empty());
            for g in guilds {
                if let Some(set) = self.by_guild.get(&g) {
                    set.remove(&user);
                }
            }
            self.presences.remove(&user);
            Some(user)
        } else {
            None
        }
    }

    /// Force-close every gateway session tied to an auth session (logout / revoke).
    pub fn disconnect_session(&self, auth: SessionId) {
        let ids: Vec<String> = self
            .by_auth
            .get(&auth)
            .map(|s| s.iter().map(|k| k.clone()).collect())
            .unwrap_or_default();
        for id in ids {
            if let Some(s) = self.sessions.get(&id) {
                s.close(
                    miackalvin_proto::gateway::close::SESSION_REVOKED,
                    "session revoked",
                );
            }
            self.remove(&id);
        }
    }

    pub fn sessions_of(&self, user: UserId) -> Vec<Arc<GatewaySession>> {
        self.by_user
            .get(&user)
            .map(|set| {
                set.iter()
                    .filter_map(|id| self.sessions.get(id.key()).map(|s| s.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn session(&self, id: &str) -> Option<Arc<GatewaySession>> {
        self.sessions.get(id).map(|s| s.clone())
    }

    pub fn is_online(&self, user: UserId) -> bool {
        self.by_user.get(&user).is_some_and(|s| !s.is_empty())
    }

    pub fn online_in_guild(&self, g: GuildId) -> Vec<UserId> {
        self.by_guild
            .get(&g)
            .map(|s| s.iter().map(|u| *u).collect())
            .unwrap_or_default()
    }

    pub fn online_count(&self, g: GuildId) -> usize {
        self.by_guild.get(&g).map(|s| s.len()).unwrap_or(0)
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    /// Call when a user joins a guild while online.
    pub fn join_guild(&self, user: UserId, g: GuildId) {
        if !self.is_online(user) {
            return;
        }
        self.by_guild.entry(g).or_default().insert(user);
        for s in self.sessions_of(user) {
            s.state.lock().guilds.insert(g);
        }
    }

    pub fn leave_guild(&self, user: UserId, g: GuildId) {
        if let Some(set) = self.by_guild.get(&g) {
            set.remove(&user);
        }
        for s in self.sessions_of(user) {
            s.state.lock().guilds.remove(&g);
        }
    }

    pub fn forget_guild(&self, g: GuildId) {
        if let Some((_, users)) = self.by_guild.remove(&g) {
            for u in users.iter() {
                for s in self.sessions_of(*u) {
                    s.state.lock().guilds.remove(&g);
                }
            }
        }
    }

    pub fn set_presence(&self, p: Presence) {
        self.presences.insert(p.user_id, p);
    }

    /// Presence as visible to others (invisible → offline).
    pub fn presence(&self, user: UserId) -> Presence {
        match self.presences.get(&user) {
            Some(p) if p.status != Status::Invisible => p.clone(),
            _ => Presence {
                user_id: user,
                status: Status::Offline,
                custom_status: None,
                activities: vec![],
            },
        }
    }

    /// All users currently online anywhere.
    pub fn online_users(&self) -> Vec<UserId> {
        self.by_user.iter().map(|e| *e.key()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_proto::ChannelId;

    fn ev() -> Arc<Event> {
        Arc::new(Event::TypingStart {
            channel_id: ChannelId::NIL,
            user_id: UserId::NIL,
            at: chrono::Utc::now(),
        })
    }

    #[tokio::test]
    async fn push_resume_replay() {
        let r = Registry::new();
        let u = UserId::new();
        let auth = SessionId::new();
        let (s, mut rx) = r.register(u, auth, []);
        s.push(ev());
        assert!(matches!(
            rx.recv().await,
            Some(Outbound::Dispatch { seq: 1, .. })
        ));
        drop(rx);
        r.mark_disconnected(&s);
        s.push(ev());
        s.push(ev());
        let (_, mut rx2, missed) = r.resume(&s.id, auth, 1).unwrap();
        assert_eq!(missed.iter().map(|m| m.0).collect::<Vec<_>>(), vec![2, 3]);
        s.push(ev());
        assert!(matches!(
            rx2.recv().await,
            Some(Outbound::Dispatch { seq: 4, .. })
        ));
        // wrong auth session cannot hijack
        assert!(r.resume(&s.id, SessionId::new(), 4).is_none());
        // future seq is rejected
        assert!(r.resume(&s.id, auth, 99).is_none());
    }

    #[tokio::test]
    async fn stale_socket_cleanup_does_not_detach_resumed_socket() {
        let r = Registry::new();
        let auth = SessionId::new();
        let (s, rx_old) = r.register(UserId::new(), auth, []);
        // Client resumes on a new socket before the old task has noticed the drop.
        let (_, mut rx_new, _) = r.resume(&s.id, auth, 0).unwrap();
        // Old socket task finally ends: drops its receiver, then marks disconnected.
        drop(rx_old);
        r.mark_disconnected(&s);
        s.push(ev());
        assert!(
            matches!(rx_new.recv().await, Some(Outbound::Dispatch { seq: 1, .. })),
            "resumed socket must still get events"
        );
        // When the live socket goes away, the session is detached for real.
        drop(rx_new);
        r.mark_disconnected(&s);
        assert!(s.state.lock().disconnected_at.is_some());
    }

    #[test]
    fn guild_membership_tracking() {
        let r = Registry::new();
        let u = UserId::new();
        let g = GuildId::new();
        let (s, _rx) = r.register(u, SessionId::new(), [g]);
        assert_eq!(r.online_in_guild(g), vec![u]);
        r.leave_guild(u, g);
        assert!(r.online_in_guild(g).is_empty());
        assert_eq!(r.remove(&s.id), Some(u));
        assert!(!r.is_online(u));
    }
}
