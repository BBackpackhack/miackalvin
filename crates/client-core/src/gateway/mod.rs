//! Realtime gateway client.
//!
//! [`spawn`] starts a background task that owns the WebSocket and runs the
//! protocol from [`miackalvin_proto::gateway`]:
//!
//! * `Hello` → `Identify` (or `Resume` with the stored session id + last seq)
//! * heartbeats every `heartbeat_ms` (first one jittered), zombie detection when
//!   an ack is missing
//! * automatic reconnect with exponential backoff + jitter; resume after a
//!   dropped socket so no events are missed; re-identify on
//!   `InvalidSession { resumable: false }`
//! * close-code handling via [`close::should_reconnect`] (auth failures are fatal)
//! * "sticky" state (presence, guild subscriptions) re-sent after re-identify
//!
//! Output (dispatches and connection-state changes) is delivered to a callback.

#[cfg(not(target_arch = "wasm32"))]
mod socket_native;
#[cfg(target_arch = "wasm32")]
mod socket_web;

#[cfg(not(target_arch = "wasm32"))]
use socket_native::{SocketRx, SocketTx, connect};
#[cfg(target_arch = "wasm32")]
use socket_web::{SocketRx, SocketTx, connect};

use crate::platform::{self, MaybeSend};
use futures::channel::mpsc;
use futures::{FutureExt, StreamExt};
use miackalvin_proto::gateway::{
    ClientMessage, ClientProperties, Event, Identify, Resume, ServerMessage, Subscribe,
    UpdatePresence, UpdateVoiceState, close, codec,
};
use miackalvin_proto::models::VoiceSignal;
use miackalvin_proto::{GuildId, PROTOCOL_VERSION, UserId};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Frames from the transport.
pub(crate) enum SocketEvent {
    Text(String),
    #[allow(dead_code)]
    Binary(Vec<u8>),
    Closed {
        code: Option<u16>,
        reason: String,
    },
    Error(String),
}

#[derive(Clone, Debug)]
pub struct GatewayOptions {
    /// `ws(s)://host/gateway?encoding=json`
    pub url: String,
    /// Session token; `""` makes the server use the HttpOnly cookie (web).
    pub token: String,
    pub properties: ClientProperties,
    /// Initial presence sent with `Identify`.
    pub presence: Option<UpdatePresence>,
    pub min_backoff: Duration,
    pub max_backoff: Duration,
    /// How long to wait for `Hello` after the socket opens.
    pub hello_timeout: Duration,
}

impl GatewayOptions {
    pub fn new(url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            token: token.into(),
            properties: ClientProperties {
                os: platform::os_name().into(),
                client: "miackalvin".into(),
                client_version: env!("CARGO_PKG_VERSION").into(),
            },
            presence: None,
            min_backoff: Duration::from_millis(750),
            max_backoff: Duration::from_secs(30),
            hello_timeout: Duration::from_secs(20),
        }
    }
}

/// Connection lifecycle as shown to the user ("Reconnecting…" banner etc.).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ConnectionState {
    #[default]
    Idle,
    Connecting {
        attempt: u32,
    },
    Identifying,
    Resuming,
    Connected {
        resumed: bool,
    },
    Reconnecting {
        attempt: u32,
        delay_ms: u64,
        reason: String,
    },
    /// Not retrying (authentication failed, session revoked, protocol mismatch).
    Failed {
        code: Option<u16>,
        reason: String,
    },
    Closed,
}

impl ConnectionState {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }
    /// True while a (re)connection is in progress.
    pub fn is_pending(&self) -> bool {
        matches!(
            self,
            Self::Connecting { .. }
                | Self::Identifying
                | Self::Resuming
                | Self::Reconnecting { .. }
        )
    }
}

/// What the gateway task reports.
#[derive(Clone, Debug)]
pub enum GatewayOutput {
    State(ConnectionState),
    Dispatch { seq: u64, event: Box<Event> },
}

/// Counters for diagnostics and tests.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GatewayStats {
    pub connects: u32,
    pub identifies: u32,
    pub resume_attempts: u32,
    pub resumes: u32,
    pub last_seq: u64,
    pub session_id: Option<String>,
    pub latency_ms: Option<f64>,
    pub heartbeats: u32,
}

enum Command {
    Send(Box<ClientMessage>),
    /// Drop the socket abruptly (no close frame) and reconnect after `delay`.
    ForceDrop(Duration),
    /// Reconnect now (resuming if possible), e.g. when the network comes back.
    Reconnect,
    Shutdown,
}

#[derive(Default)]
struct Sticky {
    presence: Option<UpdatePresence>,
    subscriptions: BTreeMap<GuildId, Subscribe>,
}

#[derive(Default)]
struct Shared {
    state: ConnectionState,
    stats: GatewayStats,
    sticky: Sticky,
    /// `(session_id, last_seq)` of the resumable session.
    session: Option<(String, u64)>,
}

/// Handle to the background gateway task (cheap to clone).
#[derive(Clone)]
pub struct GatewayHandle {
    tx: mpsc::UnboundedSender<Command>,
    shared: Arc<Mutex<Shared>>,
}

impl GatewayHandle {
    fn with_shared<R>(&self, f: impl FnOnce(&mut Shared) -> R) -> Option<R> {
        self.shared.lock().ok().map(|mut g| f(&mut g))
    }

    pub fn state(&self) -> ConnectionState {
        self.with_shared(|s| s.state.clone()).unwrap_or_default()
    }

    pub fn stats(&self) -> GatewayStats {
        self.with_shared(|s| s.stats.clone()).unwrap_or_default()
    }

    /// Send a raw client message (queued while disconnected).
    pub fn send(&self, msg: ClientMessage) {
        match &msg {
            ClientMessage::UpdatePresence(p) => {
                let p = p.clone();
                self.with_shared(|s| s.sticky.presence = Some(p));
            }
            ClientMessage::Subscribe(sub) => {
                let sub = sub.clone();
                self.with_shared(|s| s.sticky.subscriptions.insert(sub.guild_id, sub));
            }
            _ => {}
        }
        let _ = self.tx.unbounded_send(Command::Send(Box::new(msg)));
    }

    pub fn update_presence(&self, p: UpdatePresence) {
        self.send(ClientMessage::UpdatePresence(p));
    }

    /// Lazy member list / typing subscription for a guild.
    pub fn subscribe(&self, sub: Subscribe) {
        self.send(ClientMessage::Subscribe(sub));
    }

    pub fn request_members(&self, guild_id: GuildId, user_ids: Vec<UserId>) {
        if !user_ids.is_empty() {
            self.send(ClientMessage::RequestMembers { guild_id, user_ids });
        }
    }

    pub fn update_voice_state(&self, v: UpdateVoiceState) {
        self.send(ClientMessage::UpdateVoiceState(v));
    }

    pub fn voice_signal(&self, s: VoiceSignal) {
        self.send(ClientMessage::VoiceSignal(s));
    }

    /// Simulate a network drop: the socket is discarded without a close
    /// frame and the client reconnects (and resumes) after `delay`.
    pub fn force_drop(&self, delay: Duration) {
        let _ = self.tx.unbounded_send(Command::ForceDrop(delay));
    }

    /// Reconnect immediately (skipping any backoff wait).
    pub fn reconnect_now(&self) {
        let _ = self.tx.unbounded_send(Command::Reconnect);
    }

    /// Close the connection for good.
    pub fn shutdown(&self) {
        let _ = self.tx.unbounded_send(Command::Shutdown);
    }
}

/// Start the gateway task. `on_output` is invoked from the task for every
/// dispatch and state change.
pub fn spawn<F>(opts: GatewayOptions, on_output: F) -> GatewayHandle
where
    F: FnMut(GatewayOutput) + MaybeSend + 'static,
{
    let (tx, rx) = mpsc::unbounded();
    let shared = Arc::new(Mutex::new(Shared {
        sticky: Sticky {
            presence: opts.presence.clone(),
            subscriptions: BTreeMap::new(),
        },
        ..Default::default()
    }));
    let handle = GatewayHandle {
        tx,
        shared: shared.clone(),
    };
    platform::spawn(run(opts, shared, rx, on_output));
    handle
}

enum End {
    Shutdown,
    Fatal {
        code: Option<u16>,
        reason: String,
    },
    Retry {
        reason: String,
        /// Forget the session (re-identify instead of resume).
        invalidate: bool,
        /// Fixed delay instead of exponential backoff.
        delay: Option<Duration>,
    },
}

struct Runner<F> {
    opts: GatewayOptions,
    shared: Arc<Mutex<Shared>>,
    cmds: mpsc::UnboundedReceiver<Command>,
    out: F,
    /// Messages sent while not connected, flushed after READY/RESUMED.
    queue: Vec<ClientMessage>,
    attempt: u32,
}

const QUEUE_MAX: usize = 64;

impl<F: FnMut(GatewayOutput)> Runner<F> {
    fn shared<R>(&self, f: impl FnOnce(&mut Shared) -> R) -> Option<R> {
        self.shared.lock().ok().map(|mut g| f(&mut g))
    }

    fn set_state(&mut self, st: ConnectionState) {
        let changed = self
            .shared(|s| {
                let changed = s.state != st;
                s.state = st.clone();
                changed
            })
            .unwrap_or(false);
        if changed {
            (self.out)(GatewayOutput::State(st));
        }
    }

    fn enqueue(&mut self, msg: ClientMessage) {
        // Sticky messages are replayed from `Sticky`; stale voice signalling is useless.
        if matches!(
            msg,
            ClientMessage::UpdatePresence(_)
                | ClientMessage::Subscribe(_)
                | ClientMessage::VoiceSignal(_)
                | ClientMessage::Heartbeat { .. }
        ) {
            return;
        }
        if self.queue.len() < QUEUE_MAX {
            self.queue.push(msg);
        }
    }

    /// Sleep for `d`, still servicing commands. Returns false on shutdown.
    async fn wait(&mut self, d: Duration) -> bool {
        let mut timer = platform::sleep(d).fuse();
        loop {
            futures::select_biased! {
                cmd = self.cmds.next() => match cmd {
                    None | Some(Command::Shutdown) => return false,
                    Some(Command::Reconnect) => return true,
                    Some(Command::Send(m)) => self.enqueue(*m),
                    Some(Command::ForceDrop(_)) => {}
                },
                _ = timer => return true,
            }
        }
    }

    async fn run(mut self) {
        loop {
            self.set_state(ConnectionState::Connecting {
                attempt: self.attempt,
            });
            let connected = {
                let mut timeout = platform::sleep(Duration::from_secs(15)).fuse();
                let mut conn = Box::pin(connect(&self.opts.url)).fuse();
                futures::select_biased! {
                    r = conn => Some(r),
                    _ = timeout => None,
                }
            };
            let end = match connected {
                Some(Ok((tx, rx))) => {
                    self.shared(|s| s.stats.connects += 1);
                    self.session(tx, rx).await
                }
                Some(Err(e)) => End::Retry {
                    reason: e.to_string(),
                    invalidate: false,
                    delay: None,
                },
                None => End::Retry {
                    reason: "connection timed out".into(),
                    invalidate: false,
                    delay: None,
                },
            };
            match end {
                End::Shutdown => {
                    self.set_state(ConnectionState::Closed);
                    return;
                }
                End::Fatal { code, reason } => {
                    tracing::warn!(?code, %reason, "gateway closed permanently");
                    self.shared(|s| s.session = None);
                    self.set_state(ConnectionState::Failed { code, reason });
                    // Park until someone explicitly asks to reconnect.
                    loop {
                        match self.cmds.next().await {
                            None | Some(Command::Shutdown) => {
                                self.set_state(ConnectionState::Closed);
                                return;
                            }
                            Some(Command::Reconnect) => {
                                self.attempt = 0;
                                break;
                            }
                            Some(Command::Send(m)) => self.enqueue(*m),
                            Some(Command::ForceDrop(_)) => {}
                        }
                    }
                }
                End::Retry {
                    reason,
                    invalidate,
                    delay,
                } => {
                    if invalidate {
                        self.shared(|s| s.session = None);
                    }
                    let d = delay.unwrap_or_else(|| {
                        platform::backoff(
                            self.attempt,
                            self.opts.min_backoff,
                            self.opts.max_backoff,
                        )
                    });
                    self.attempt = self.attempt.saturating_add(1);
                    tracing::debug!(%reason, delay_ms = d.as_millis() as u64, "gateway reconnecting");
                    self.set_state(ConnectionState::Reconnecting {
                        attempt: self.attempt,
                        delay_ms: d.as_millis() as u64,
                        reason,
                    });
                    if !d.is_zero() && !self.wait(d).await {
                        self.set_state(ConnectionState::Closed);
                        return;
                    }
                }
            }
        }
    }

    async fn send_msg(tx: &mut SocketTx, msg: &ClientMessage) -> Result<(), String> {
        let text = serde_json::to_string(msg).map_err(|e| e.to_string())?;
        tx.send_text(text).await.map_err(|e| e.to_string())
    }

    async fn session(&mut self, mut tx: SocketTx, rx: SocketRx) -> End {
        let mut rx = rx.fuse();

        // ── Hello ──
        let heartbeat_ms = {
            let mut timeout = platform::sleep(self.opts.hello_timeout).fuse();
            loop {
                futures::select_biased! {
                    ev = rx.next() => match ev {
                        Some(SocketEvent::Text(t)) => match codec::decode_text::<ServerMessage>(&t) {
                            Ok(ServerMessage::Hello { heartbeat_ms, .. }) => break heartbeat_ms,
                            Ok(_) => continue,
                            Err(e) => tracing::warn!(%e, "undecodable frame before hello"),
                        },
                        Some(SocketEvent::Binary(_)) => continue,
                        Some(SocketEvent::Closed { code, reason }) => return classify_close(code, reason),
                        Some(SocketEvent::Error(e)) => return retry(e),
                        None => return retry("connection lost before hello"),
                    },
                    cmd = self.cmds.next() => match cmd {
                        None | Some(Command::Shutdown) => { tx.close(1000, "bye").await; return End::Shutdown; }
                        Some(Command::Send(m)) => self.enqueue(*m),
                        Some(Command::Reconnect) => return End::Retry { reason: "reconnect requested".into(), invalidate: false, delay: Some(Duration::ZERO) },
                        Some(Command::ForceDrop(d)) => { drop(tx); return End::Retry { reason: "connection dropped".into(), invalidate: false, delay: Some(d) }; }
                    },
                    _ = timeout => return retry("timed out waiting for hello"),
                }
            }
        };

        // ── Identify / Resume ──
        let session = self.shared(|s| s.session.clone()).flatten();
        let first = match session {
            Some((session_id, seq)) => {
                self.set_state(ConnectionState::Resuming);
                self.shared(|s| s.stats.resume_attempts += 1);
                ClientMessage::Resume(Resume {
                    token: self.opts.token.clone(),
                    session_id,
                    seq,
                })
            }
            None => {
                self.set_state(ConnectionState::Identifying);
                self.shared(|s| s.stats.identifies += 1);
                let presence = self
                    .shared(|s| s.sticky.presence.clone())
                    .flatten()
                    .or_else(|| self.opts.presence.clone());
                ClientMessage::Identify(Identify {
                    token: self.opts.token.clone(),
                    protocol_version: PROTOCOL_VERSION,
                    properties: self.opts.properties.clone(),
                    presence,
                })
            }
        };
        if let Err(e) = Self::send_msg(&mut tx, &first).await {
            return retry(e);
        }

        // ── main loop ──
        let interval = Duration::from_millis(heartbeat_ms.max(1_000));
        let mut hb = platform::sleep(interval.mul_f64(platform::random().clamp(0.05, 1.0))).fuse();
        let mut awaiting_ack = false;
        let mut beat_sent_at = 0.0_f64;
        let mut ready = false;

        loop {
            futures::select_biased! {
                ev = rx.next() => {
                    let text = match ev {
                        Some(SocketEvent::Text(t)) => t,
                        Some(SocketEvent::Binary(_)) => continue,
                        Some(SocketEvent::Closed { code, reason }) => return classify_close(code, reason),
                        Some(SocketEvent::Error(e)) => return retry(e),
                        None => return retry("connection lost"),
                    };
                    let msg = match codec::decode_text::<ServerMessage>(&text) {
                        Ok(m) => m,
                        Err(e) => {
                            tracing::warn!(%e, "undecodable gateway frame");
                            continue;
                        }
                    };
                    match msg {
                        ServerMessage::Hello { .. } => {}
                        ServerMessage::HeartbeatAck => {
                            awaiting_ack = false;
                            let rtt = platform::now_ms() - beat_sent_at;
                            self.shared(|s| s.stats.latency_ms = Some(rtt.max(0.0)));
                        }
                        ServerMessage::Dispatch { seq, event } => {
                            let mut became_ready = None;
                            match &*event {
                                Event::Ready(r) => {
                                    let sid = r.session_id.clone();
                                    self.shared(|s| {
                                        s.session = Some((sid.clone(), seq));
                                        s.stats.session_id = Some(sid);
                                    });
                                    became_ready = Some(false);
                                }
                                Event::Resumed => became_ready = Some(true),
                                _ => {}
                            }
                            self.shared(|s| {
                                s.stats.last_seq = seq;
                                if let Some((_, last)) = s.session.as_mut() {
                                    *last = seq;
                                }
                                if became_ready == Some(true) {
                                    s.stats.resumes += 1;
                                }
                            });
                            (self.out)(GatewayOutput::Dispatch { seq, event });
                            if let Some(resumed) = became_ready {
                                ready = true;
                                self.attempt = 0;
                                self.set_state(ConnectionState::Connected { resumed });
                                let mut flush: Vec<ClientMessage> = Vec::new();
                                if !resumed {
                                    // New server session: replay sticky subscriptions.
                                    if let Some(subs) = self.shared(|s| s.sticky.subscriptions.values().cloned().collect::<Vec<_>>()) {
                                        flush.extend(subs.into_iter().map(ClientMessage::Subscribe));
                                    }
                                }
                                flush.append(&mut self.queue);
                                for m in flush {
                                    if let Err(e) = Self::send_msg(&mut tx, &m).await {
                                        return retry(e);
                                    }
                                }
                            }
                        }
                        ServerMessage::InvalidSession { resumable } => {
                            let jitter = Duration::from_millis(250 + (platform::random() * 1500.0) as u64);
                            return End::Retry {
                                reason: "session invalidated".into(),
                                invalidate: !resumable,
                                delay: Some(jitter),
                            };
                        }
                        ServerMessage::Reconnect => {
                            tx.close(4000, "reconnect requested").await;
                            return End::Retry {
                                reason: "server requested reconnect".into(),
                                invalidate: false,
                                delay: Some(Duration::ZERO),
                            };
                        }
                    }
                },
                _ = hb => {
                    if awaiting_ack {
                        // Zombie connection: no ack for the previous beat.
                        tx.close(4000, "heartbeat ack missing").await;
                        return retry("heartbeat acknowledgement missing");
                    }
                    let seq = self.shared(|s| s.stats.last_seq).filter(|s| *s > 0);
                    if let Err(e) = Self::send_msg(&mut tx, &ClientMessage::Heartbeat { seq }).await {
                        return retry(e);
                    }
                    self.shared(|s| s.stats.heartbeats += 1);
                    awaiting_ack = true;
                    beat_sent_at = platform::now_ms();
                    hb = platform::sleep(interval).fuse();
                },
                cmd = self.cmds.next() => match cmd {
                    None | Some(Command::Shutdown) => {
                        tx.close(1000, "client shutdown").await;
                        return End::Shutdown;
                    }
                    Some(Command::Send(m)) => {
                        if ready {
                            if let Err(e) = Self::send_msg(&mut tx, &m).await {
                                self.enqueue(*m);
                                return retry(e);
                            }
                        } else {
                            self.enqueue(*m);
                        }
                    }
                    Some(Command::Reconnect) => {
                        tx.close(4000, "reconnecting").await;
                        return End::Retry { reason: "reconnect requested".into(), invalidate: false, delay: Some(Duration::ZERO) };
                    }
                    Some(Command::ForceDrop(d)) => {
                        drop(tx);
                        return End::Retry { reason: "connection dropped".into(), invalidate: false, delay: Some(d) };
                    }
                },
            }
        }
    }
}

fn retry(reason: impl Into<String>) -> End {
    End::Retry {
        reason: reason.into(),
        invalidate: false,
        delay: None,
    }
}

fn classify_close(code: Option<u16>, reason: String) -> End {
    match code {
        Some(c) if !close::should_reconnect(c) => End::Fatal {
            code,
            reason: if reason.is_empty() {
                format!("closed with code {c}")
            } else {
                reason
            },
        },
        Some(close::INVALID_SEQ | close::SESSION_TIMED_OUT | close::NOT_AUTHENTICATED) => {
            End::Retry {
                reason: format!("session closed ({reason})"),
                invalidate: true,
                delay: None,
            }
        }
        _ => End::Retry {
            reason: if reason.is_empty() {
                "connection closed".into()
            } else {
                reason
            },
            invalidate: false,
            delay: None,
        },
    }
}

async fn run<F>(
    opts: GatewayOptions,
    shared: Arc<Mutex<Shared>>,
    cmds: mpsc::UnboundedReceiver<Command>,
    out: F,
) where
    F: FnMut(GatewayOutput) + MaybeSend + 'static,
{
    Runner {
        opts,
        shared,
        cmds,
        out,
        queue: Vec::new(),
        attempt: 0,
    }
    .run()
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_codes() {
        assert!(matches!(
            classify_close(Some(close::AUTH_FAILED), String::new()),
            End::Fatal { .. }
        ));
        assert!(matches!(
            classify_close(Some(close::SESSION_REVOKED), "revoked".into()),
            End::Fatal { .. }
        ));
        assert!(matches!(
            classify_close(Some(close::INVALID_SEQ), String::new()),
            End::Retry {
                invalidate: true,
                ..
            }
        ));
        assert!(matches!(
            classify_close(Some(close::HEARTBEAT_TIMEOUT), String::new()),
            End::Retry {
                invalidate: false,
                ..
            }
        ));
        assert!(matches!(
            classify_close(None, String::new()),
            End::Retry {
                invalidate: false,
                ..
            }
        ));
    }

    #[test]
    fn connection_state_helpers() {
        assert!(ConnectionState::Connected { resumed: true }.is_connected());
        assert!(ConnectionState::Resuming.is_pending());
        assert!(!ConnectionState::Closed.is_pending());
    }
}
