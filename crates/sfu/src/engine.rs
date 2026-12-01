//! The SFU run loop and its (synchronous) state machine.
//!
//! str0m contract: every mutation of an `Rtc` (input, write, SDP change,
//! candidate) is followed by a full drain of `poll_output` before the next
//! mutation of the same `Rtc`. Events collected while draining go into a
//! work queue processed after the mutation, so forwarding media from A to B
//! (a mutation of B) never interleaves with A's drain.

use crate::policy::{self, Publish, Subscriber};
use crate::{
    Command, ParticipantId, ParticipantInfo, RoomId, SfuConfig, SfuError, SfuEvent, SfuStats,
};
use miackalvin_proto::UserId;
use miackalvin_proto::models::{TrackInfo, TrackKind, VoiceSignal};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::crypto::CryptoProvider;
use str0m::media::{
    Direction, KeyframeRequest, KeyframeRequestKind, MediaAdded, MediaChanged, MediaData,
    MediaKind, Mid, Rid,
};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

/// Housekeeping interval (speaking detection, timeouts).
const TICK: Duration = Duration::from_millis(50);
/// Minimum spacing of keyframe requests per source layer.
const KEYFRAME_THROTTLE: Duration = Duration::from_millis(500);
/// Remote ICE candidates accepted per media session. We are ICE-lite and
/// never send checks to them, so a few suffice; the cap bounds the state a
/// client can make str0m keep.
pub(crate) const MAX_REMOTE_CANDIDATES: usize = 32;

type Key = u64;
type TrackId = u64;

pub(crate) async fn run(
    cfg: SfuConfig,
    socket: std::net::UdpSocket,
    candidate_addr: SocketAddr,
    mut rx: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<SfuEvent>,
) {
    let socket = match UdpSocket::from_std(socket) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            tracing::error!(?e, "SFU socket registration failed");
            return;
        }
    };
    let mut engine = Engine::new(cfg, socket.clone(), candidate_addr, events);
    let mut buf = vec![0u8; 2000];
    loop {
        let deadline = tokio::time::Instant::from_std(engine.next_deadline());
        tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(cmd) => engine.command(cmd, Instant::now()),
                None => break,
            },
            r = socket.recv_from(&mut buf) => match r {
                Ok((n, source)) => engine.datagram(&buf[..n], source, Instant::now()),
                Err(e) => tracing::trace!(?e, "SFU recv error"),
            },
            _ = tokio::time::sleep_until(deadline) => {}
        }
        engine.timeouts(Instant::now());
    }
    engine.shutdown(Instant::now());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutState {
    /// Wanted; needs an m-line in the next server offer.
    ToOpen,
    /// Offered, waiting for the client's answer.
    Negotiating(Mid),
    Open(Mid),
    /// No longer wanted; stop the m-line in the next server offer.
    ToStop(Mid),
    NegotiatingStop(Mid),
}

/// A track published by a participant.
struct TrackIn {
    id: TrackId,
    mid: Mid,
    media_kind: MediaKind,
    kind: TrackKind,
    /// Remote currently sends on this m-line.
    active: bool,
    /// Over the per-participant track limit: never forwarded.
    ignored: bool,
    /// Simulcast layers and when they were last seen.
    layers: Vec<(Rid, Instant)>,
    last_keyframe_request: Vec<(Option<Rid>, Instant)>,
}

/// A remote track forwarded to a participant.
struct TrackOut {
    source: TrackId,
    source_key: Key,
    source_user: UserId,
    kind: TrackKind,
    media_kind: MediaKind,
    state: OutState,
    /// Simulcast layer currently forwarded / the one we switch to on its next keyframe.
    current_rid: Option<Rid>,
    target_rid: Option<Rid>,
    /// Drop video until a keyframe arrives (fresh subscription).
    waiting_keyframe: bool,
}

struct Part {
    id: ParticipantId,
    room: RoomId,
    rtc: Option<Rtc>,
    /// `a=fingerprint` of the peer connection the Rtc belongs to.
    remote_fingerprint: Option<String>,
    timeout: Option<Instant>,
    /// When the current media session started (connect timeout).
    media_started: Instant,
    connected: bool,
    connected_once: bool,
    disconnected_since: Option<Instant>,
    pending: Option<SdpPendingOffer>,
    ins: Vec<TrackIn>,
    outs: Vec<TrackOut>,
    declared: HashMap<String, TrackKind>,
    publish: Publish,
    sub: Subscriber,
    last_loud: Option<Instant>,
    last_track_map: Option<Vec<TrackInfo>>,
    frames_received: u64,
    frames_published: u64,
    /// Remote candidates added to the current `rtc`.
    remote_candidates: usize,
}

impl Part {
    fn new(id: ParticipantId, room: RoomId, now: Instant) -> Self {
        Self {
            id,
            room,
            rtc: None,
            remote_fingerprint: None,
            timeout: None,
            media_started: now,
            connected: false,
            connected_once: false,
            disconnected_since: None,
            pending: None,
            ins: vec![],
            outs: vec![],
            declared: HashMap::new(),
            publish: Publish::default(),
            sub: Subscriber::default(),
            last_loud: None,
            last_track_map: None,
            frames_received: 0,
            frames_published: 0,
            remote_candidates: 0,
        }
    }

    fn alive(&self) -> bool {
        self.rtc.as_ref().is_some_and(Rtc::is_alive)
    }
}

struct Engine {
    cfg: SfuConfig,
    socket: Arc<UdpSocket>,
    candidate_addr: SocketAddr,
    crypto: Arc<CryptoProvider>,
    events: mpsc::UnboundedSender<SfuEvent>,
    parts: BTreeMap<Key, Part>,
    by_id: HashMap<ParticipantId, Key>,
    by_addr: HashMap<SocketAddr, Key>,
    next_key: Key,
    next_track: TrackId,
    last_tick: Instant,
    speaking: BTreeMap<RoomId, Vec<UserId>>,
    queue: VecDeque<(Key, Event)>,
    dirty_rooms: BTreeSet<RoomId>,
    frames_forwarded: u64,
    bytes_forwarded: u64,
}

/// Drain an `Rtc` until it yields a timeout, transmitting packets and
/// handing events to `on_event`.
fn drain_rtc(
    rtc: &mut Rtc,
    socket: &UdpSocket,
    mut on_event: impl FnMut(Event),
) -> Option<Instant> {
    loop {
        if !rtc.is_alive() {
            return None;
        }
        match rtc.poll_output() {
            Ok(Output::Timeout(t)) => return Some(t),
            Ok(Output::Transmit(t)) => {
                if let Err(e) = socket.try_send_to(&t.contents, t.destination) {
                    tracing::trace!(?e, dest = %t.destination, "SFU send dropped");
                }
            }
            Ok(Output::Event(e)) => on_event(e),
            Err(e) => {
                tracing::debug!(?e, "rtc poll_output failed; disconnecting peer");
                rtc.disconnect();
                return None;
            }
        }
    }
}

/// First `a=fingerprint:` value in an SDP (identifies the peer connection).
fn sdp_fingerprint(sdp: &str) -> Option<String> {
    sdp.lines()
        .find_map(|l| l.trim().strip_prefix("a=fingerprint:"))
        .map(|v| v.trim().to_ascii_lowercase())
}

fn kind_tag(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Audio => "audio",
        TrackKind::Video => "video",
        TrackKind::ScreenVideo => "screen_video",
        TrackKind::ScreenAudio => "screen_audio",
    }
}

impl Engine {
    fn new(
        cfg: SfuConfig,
        socket: Arc<UdpSocket>,
        candidate_addr: SocketAddr,
        events: mpsc::UnboundedSender<SfuEvent>,
    ) -> Self {
        Self {
            cfg,
            socket,
            candidate_addr,
            crypto: Arc::new(str0m::crypto::from_feature_flags()),
            events,
            parts: BTreeMap::new(),
            by_id: HashMap::new(),
            by_addr: HashMap::new(),
            next_key: 1,
            next_track: 1,
            last_tick: Instant::now(),
            speaking: BTreeMap::new(),
            queue: VecDeque::new(),
            dirty_rooms: BTreeSet::new(),
            frames_forwarded: 0,
            bytes_forwarded: 0,
        }
    }

    fn next_deadline(&self) -> Instant {
        let tick = self.last_tick + TICK;
        self.parts
            .values()
            .filter_map(|p| p.timeout)
            .fold(tick, Instant::min)
    }

    /// Participants in `room` watching `target`'s Go Live stream.
    fn viewer_count(&self, room: RoomId, target: UserId) -> u32 {
        self.parts
            .values()
            .filter(|p| p.room == room && p.id.user != target && p.sub.watching.contains(&target))
            .count() as u32
    }

    /// Tell everyone in `room` the current viewer count of `target`'s stream.
    fn broadcast_viewers(&self, room: RoomId, target: UserId) {
        let count = self.viewer_count(room, target);
        for p in self.parts.values().filter(|p| p.room == room) {
            self.emit(
                &p.id,
                VoiceSignal::StreamViewers {
                    user_id: target,
                    count,
                },
            );
        }
    }

    fn emit(&self, to: &ParticipantId, signal: VoiceSignal) {
        let _ = self.events.send(SfuEvent::Signal {
            to: to.clone(),
            signal,
        });
    }

    fn new_rtc(&self, now: Instant) -> Result<Rtc, SfuError> {
        let mut rtc = RtcConfig::new()
            .set_ice_lite(true)
            .set_crypto_provider(self.crypto.clone())
            .clear_codecs()
            .enable_opus(true, false)
            .enable_vp8(true)
            .enable_h264(true)
            .build(now);
        let cand = Candidate::host(self.candidate_addr, "udp")
            .map_err(|e| SfuError::InvalidCandidate(e.to_string()))?;
        rtc.add_local_candidate(cand);
        Ok(rtc)
    }

    /// Drain participant `key`'s Rtc after a mutation.
    fn drain(&mut self, key: Key) {
        let Engine {
            parts,
            socket,
            queue,
            ..
        } = self;
        let Some(part) = parts.get_mut(&key) else {
            return;
        };
        let Some(rtc) = part.rtc.as_mut() else {
            return;
        };
        part.timeout = drain_rtc(rtc, socket, |e| queue.push_back((key, e)));
    }

    // ---------------------------------------------------------------- commands

    fn command(&mut self, cmd: Command, now: Instant) {
        match cmd {
            Command::Join(room, id, r) => {
                self.join(room, id, now);
                let _ = r.send(Ok(()));
            }
            Command::Leave(id, r) => {
                if let Some(k) = self.by_id.get(&id).copied() {
                    self.remove(k);
                }
                let _ = r.send(Ok(()));
            }
            Command::Offer(id, sdp, r) => {
                let res = self.key(&id).and_then(|k| self.offer(k, &sdp, now));
                let _ = r.send(res);
            }
            Command::Answer(id, sdp, r) => {
                let res = self.key(&id).and_then(|k| self.answer(k, &sdp));
                let _ = r.send(res);
            }
            Command::Candidate(id, c, r) => {
                let res = self.key(&id).and_then(|k| self.candidate(k, &c));
                let _ = r.send(res);
            }
            Command::DeclareTracks(id, tracks, r) => {
                let res = self.key(&id).map(|k| self.declare(k, tracks));
                let _ = r.send(res);
            }
            Command::SetPublish(id, publish, r) => {
                let res = self.key(&id).map(|k| {
                    if let Some(p) = self.parts.get_mut(&k)
                        && p.publish != publish
                    {
                        p.publish = publish;
                        if !publish.audio {
                            p.last_loud = None;
                        }
                        let room = p.room;
                        self.dirty_rooms.insert(room);
                    }
                });
                let _ = r.send(res);
            }
            Command::SetDeaf(id, deaf, r) => {
                let res = self.key(&id).map(|k| {
                    if let Some(p) = self.parts.get_mut(&k) {
                        p.sub.deaf = deaf;
                    }
                });
                let _ = r.send(res);
            }
            Command::Watch(id, target, watch, r) => {
                let res = self.key(&id).map(|k| {
                    if let Some(p) = self.parts.get_mut(&k) {
                        let changed = if watch {
                            p.sub.watching.insert(target)
                        } else {
                            p.sub.watching.remove(&target)
                        };
                        if changed {
                            let room = p.room;
                            self.dirty_rooms.insert(room);
                            self.broadcast_viewers(room, target);
                        }
                    }
                });
                let _ = r.send(res);
            }
            Command::Quality(id, target, q, r) => {
                let res = self.key(&id).map(|k| {
                    if let Some(p) = self.parts.get_mut(&k) {
                        p.sub.quality.insert(target, q);
                    }
                });
                let _ = r.send(res);
            }
            Command::Stats(r) => {
                let _ = r.send(self.stats());
            }
            Command::Info(id, r) => {
                let _ = r.send(self.by_id.get(&id).and_then(|k| self.info(*k)));
            }
            Command::Room(room, r) => {
                let _ = r.send(
                    self.parts
                        .values()
                        .filter(|p| p.room == room)
                        .map(|p| p.id.clone())
                        .collect(),
                );
            }
        }
        self.process_queue(now);
        self.flush_dirty();
    }

    fn key(&self, id: &ParticipantId) -> Result<Key, SfuError> {
        self.by_id
            .get(id)
            .copied()
            .ok_or(SfuError::UnknownParticipant)
    }

    fn join(&mut self, room: RoomId, id: ParticipantId, now: Instant) {
        if let Some(k) = self.by_id.get(&id).copied() {
            if self.parts.get(&k).is_some_and(|p| p.room == room) {
                return;
            }
            // Moving rooms: the client starts a fresh peer connection after VOICE_READY.
            self.remove(k);
        }
        // One media connection per user.
        let stale: Vec<Key> = self
            .parts
            .iter()
            .filter(|(_, p)| p.id.user == id.user)
            .map(|(k, _)| *k)
            .collect();
        for k in stale {
            self.remove(k);
        }
        let key = self.next_key;
        self.next_key += 1;
        self.by_id.insert(id.clone(), key);
        self.parts.insert(key, Part::new(id.clone(), room, now));
        if let Some(users) = self.speaking.get(&room).filter(|u| !u.is_empty()) {
            self.emit(
                &id,
                VoiceSignal::Speaking {
                    users: users.clone(),
                },
            );
        }
        // Current Go Live viewer counts for the newcomer.
        let streamers: std::collections::BTreeSet<UserId> = self
            .parts
            .values()
            .filter(|p| p.room == room)
            .flat_map(|p| p.sub.watching.iter().copied())
            .collect();
        for target in streamers {
            let count = self.viewer_count(room, target);
            if count > 0 {
                self.emit(
                    &id,
                    VoiceSignal::StreamViewers {
                        user_id: target,
                        count,
                    },
                );
            }
        }
        tracing::debug!(user = %id.user, %room, "SFU join");
    }

    /// Remove a participant entirely. Returns its id.
    fn remove(&mut self, key: Key) -> Option<ParticipantId> {
        let mut part = self.parts.remove(&key)?;
        self.by_id.remove(&part.id);
        self.by_addr.retain(|_, k| *k != key);
        self.queue.retain(|(k, _)| *k != key);
        if let Some(rtc) = part.rtc.as_mut() {
            // Best effort: send RTCP BYE / DTLS close_notify so the peer notices.
            if rtc.close().is_ok() {
                drain_rtc(rtc, &self.socket, |_| {});
            }
            rtc.disconnect();
        }
        self.dirty_rooms.insert(part.room);
        for target in &part.sub.watching {
            self.broadcast_viewers(part.room, *target);
        }
        tracing::debug!(user = %part.id.user, room = %part.room, "SFU leave");
        Some(part.id)
    }

    /// Start a fresh media session for `key` (new peer connection).
    fn reset_media(&mut self, key: Key, rtc: Rtc, fingerprint: Option<String>, now: Instant) {
        self.by_addr.retain(|_, k| *k != key);
        self.queue.retain(|(k, _)| *k != key);
        let Some(p) = self.parts.get_mut(&key) else {
            return;
        };
        if let Some(old) = p.rtc.as_mut() {
            old.disconnect();
        }
        p.rtc = Some(rtc);
        p.remote_candidates = 0;
        p.remote_fingerprint = fingerprint;
        p.timeout = None;
        p.media_started = now;
        p.connected = false;
        p.disconnected_since = None;
        p.pending = None;
        p.ins.clear();
        p.outs.clear();
        p.last_track_map = None;
        p.last_loud = None;
        let room = p.room;
        self.dirty_rooms.insert(room);
        self.drain(key);
    }

    fn offer(&mut self, key: Key, sdp: &str, now: Instant) -> Result<(), SfuError> {
        let offer =
            SdpOffer::from_sdp_string(sdp).map_err(|e| SfuError::InvalidSdp(e.to_string()))?;
        let fingerprint = sdp_fingerprint(sdp);
        let part = self.parts.get(&key).ok_or(SfuError::UnknownParticipant)?;
        let fresh = !part.alive() || part.remote_fingerprint != fingerprint;
        if fresh {
            let rtc = self.new_rtc(now)?;
            self.reset_media(key, rtc, fingerprint, now);
        }
        let part = self
            .parts
            .get_mut(&key)
            .ok_or(SfuError::UnknownParticipant)?;
        let rtc = part
            .rtc
            .as_mut()
            .ok_or_else(|| SfuError::Negotiation("no session".into()))?;
        let result = rtc.sdp_api().accept_offer(offer);
        // accept_offer rolls back any pending server offer.
        part.pending = None;
        for out in &mut part.outs {
            match out.state {
                OutState::Negotiating(_) => out.state = OutState::ToOpen,
                OutState::NegotiatingStop(m) => out.state = OutState::ToStop(m),
                _ => {}
            }
        }
        let id = part.id.clone();
        let room = part.room;
        match result {
            Ok(answer) => {
                self.emit(
                    &id,
                    VoiceSignal::Answer {
                        sdp: answer.to_sdp_string(),
                    },
                );
                self.drain(key);
                self.dirty_rooms.insert(room);
                self.sync_track_map(key);
                Ok(())
            }
            Err(e) => {
                self.drain(key);
                Err(SfuError::Negotiation(e.to_string()))
            }
        }
    }

    fn answer(&mut self, key: Key, sdp: &str) -> Result<(), SfuError> {
        let answer =
            SdpAnswer::from_sdp_string(sdp).map_err(|e| SfuError::InvalidSdp(e.to_string()))?;
        let part = self
            .parts
            .get_mut(&key)
            .ok_or(SfuError::UnknownParticipant)?;
        let Some(pending) = part.pending.take() else {
            // Stale answer to an offer rolled back by glare.
            tracing::debug!(user = %part.id.user, "ignoring answer without pending server offer");
            return Ok(());
        };
        let Some(rtc) = part.rtc.as_mut() else {
            return Err(SfuError::Negotiation("no session".into()));
        };
        let result = rtc.sdp_api().accept_answer(pending, answer);
        let mut opened = vec![];
        match &result {
            Ok(()) => {
                for out in &mut part.outs {
                    if let OutState::Negotiating(m) = out.state {
                        out.state = OutState::Open(m);
                        if out.media_kind == MediaKind::Video {
                            out.waiting_keyframe = true;
                            opened.push((out.source_key, out.source));
                        }
                    }
                }
                part.outs
                    .retain(|o| !matches!(o.state, OutState::NegotiatingStop(_)));
            }
            Err(e) => {
                tracing::warn!(?e, user = %part.id.user, "client answer rejected");
                for out in &mut part.outs {
                    match out.state {
                        OutState::Negotiating(_) => out.state = OutState::ToOpen,
                        OutState::NegotiatingStop(m) => out.state = OutState::ToStop(m),
                        _ => {}
                    }
                }
            }
        }
        let room = part.room;
        self.drain(key);
        let now = Instant::now();
        for (src_key, track) in opened {
            self.request_source_keyframe(src_key, track, None, KeyframeRequestKind::Pli, now);
        }
        self.sync_track_map(key);
        self.dirty_rooms.insert(room);
        result.map_err(|e| SfuError::Negotiation(e.to_string()))
    }

    fn candidate(&mut self, key: Key, candidate: &str) -> Result<(), SfuError> {
        let c = candidate.trim();
        let c = c.strip_prefix("a=").unwrap_or(c);
        if c.is_empty() || c == "end-of-candidates" {
            return Ok(());
        }
        let cand =
            Candidate::from_sdp_string(c).map_err(|e| SfuError::InvalidCandidate(e.to_string()))?;
        let Some(part) = self.parts.get_mut(&key) else {
            return Ok(());
        };
        let Some(rtc) = part.rtc.as_mut() else {
            // ICE-lite: remote candidates are optional (peer-reflexive discovery).
            return Ok(());
        };
        if part.remote_candidates >= MAX_REMOTE_CANDIDATES {
            return Err(SfuError::InvalidCandidate("too many candidates".into()));
        }
        part.remote_candidates += 1;
        rtc.add_remote_candidate(cand);
        self.drain(key);
        Ok(())
    }

    fn declare(&mut self, key: Key, tracks: Vec<(String, TrackKind)>) {
        let next_track = &mut self.next_track;
        let Some(p) = self.parts.get_mut(&key) else {
            return;
        };
        for (mid, kind) in tracks.into_iter().take(16) {
            if mid.is_empty() || mid.len() > 16 {
                continue;
            }
            if let Some(t) = p.ins.iter_mut().find(|t| *t.mid == *mid)
                && t.kind != kind
                && policy::kind_matches_media(kind, t.media_kind == MediaKind::Audio)
            {
                // New identity so subscribers re-evaluate (camera ↔ screen).
                t.kind = kind;
                t.id = *next_track;
                *next_track += 1;
                t.layers.clear();
            }
            p.declared.insert(mid, kind);
        }
        if p.declared.len() > 32 {
            p.declared.clear();
        }
        let room = p.room;
        self.dirty_rooms.insert(room);
    }

    // --------------------------------------------------------------- network

    fn datagram(&mut self, buf: &[u8], source: SocketAddr, now: Instant) {
        let Ok(contents) = buf.try_into() else {
            return;
        };
        let input = Input::Receive(
            now,
            Receive {
                proto: Protocol::Udp,
                source,
                destination: self.candidate_addr,
                contents,
            },
        );
        let accepts = |p: &Part| {
            p.rtc
                .as_ref()
                .is_some_and(|r| r.is_alive() && r.accepts(&input))
        };
        let key = self
            .by_addr
            .get(&source)
            .copied()
            .filter(|k| self.parts.get(k).is_some_and(accepts))
            .or_else(|| self.parts.iter().find(|(_, p)| accepts(p)).map(|(k, _)| *k));
        let Some(key) = key else {
            tracing::trace!(%source, "no participant accepts datagram");
            return;
        };
        self.by_addr.insert(source, key);
        if let Some(rtc) = self.parts.get_mut(&key).and_then(|p| p.rtc.as_mut())
            && let Err(e) = rtc.handle_input(input)
        {
            tracing::debug!(?e, %source, "rtc rejected input");
        }
        self.drain(key);
        self.process_queue(now);
        self.flush_dirty();
    }

    fn timeouts(&mut self, now: Instant) {
        let due: Vec<Key> = self
            .parts
            .iter()
            .filter(|(_, p)| p.timeout.is_some_and(|t| t <= now))
            .map(|(k, _)| *k)
            .collect();
        for k in due {
            if let Some(rtc) = self.parts.get_mut(&k).and_then(|p| p.rtc.as_mut())
                && let Err(e) = rtc.handle_input(Input::Timeout(now))
            {
                tracing::debug!(?e, "rtc timeout handling failed");
            }
            self.drain(k);
        }
        self.process_queue(now);
        if now >= self.last_tick + TICK {
            self.last_tick = now;
            self.tick(now);
        }
        self.flush_dirty();
    }

    // ---------------------------------------------------------------- events

    fn process_queue(&mut self, now: Instant) {
        while let Some((key, ev)) = self.queue.pop_front() {
            match ev {
                Event::Connected => {
                    if let Some(p) = self.parts.get_mut(&key) {
                        p.connected = true;
                        p.connected_once = true;
                        p.disconnected_since = None;
                        let id = p.id.clone();
                        tracing::debug!(user = %id.user, "SFU peer connected");
                        let _ = self.events.send(SfuEvent::Connected(id));
                    }
                }
                Event::IceConnectionStateChange(s) => {
                    if let Some(p) = self.parts.get_mut(&key) {
                        if s.is_disconnected() {
                            p.connected = false;
                            p.disconnected_since.get_or_insert(now);
                        } else if s.is_connected() {
                            p.connected = p.connected_once;
                            p.disconnected_since = None;
                        }
                    }
                }
                Event::MediaAdded(e) => self.media_added(key, e),
                Event::MediaChanged(e) => self.media_changed(key, e),
                Event::MediaData(d) => self.forward(key, d, now),
                Event::KeyframeRequest(r) => self.keyframe_from_subscriber(key, r, now),
                _ => {}
            }
        }
    }

    fn media_added(&mut self, key: Key, e: MediaAdded) {
        // Our own sendonly m-lines are reported too; only track what the peer sends.
        if !e.direction.is_receiving() {
            return;
        }
        self.add_track_in(key, e.mid, e.kind);
    }

    fn add_track_in(&mut self, key: Key, mid: Mid, media_kind: MediaKind) {
        let id = self.next_track;
        let Some(p) = self.parts.get_mut(&key) else {
            return;
        };
        if p.ins.iter().any(|t| t.mid == mid) || p.outs.iter().any(|o| o.mid() == Some(mid)) {
            return;
        }
        let is_audio = media_kind == MediaKind::Audio;
        let same_media = p.ins.iter().filter(|t| t.media_kind == media_kind).count();
        let existing: Vec<TrackKind> = p
            .ins
            .iter()
            .filter(|t| !t.ignored)
            .map(|t| t.kind)
            .collect();
        let kind = p
            .declared
            .get(&*mid)
            .copied()
            .filter(|k| policy::kind_matches_media(*k, is_audio))
            .unwrap_or_else(|| policy::default_kind(is_audio, &existing));
        let ignored = same_media >= policy::MAX_TRACKS_PER_MEDIA_KIND;
        if ignored {
            tracing::warn!(user = %p.id.user, %mid, "track limit reached; not forwarding");
        }
        p.ins.push(TrackIn {
            id,
            mid,
            media_kind,
            kind,
            active: true,
            ignored,
            layers: vec![],
            last_keyframe_request: vec![],
        });
        self.next_track += 1;
        let room = p.room;
        self.dirty_rooms.insert(room);
    }

    fn media_changed(&mut self, key: Key, e: MediaChanged) {
        let Some(p) = self.parts.get_mut(&key) else {
            return;
        };
        if let Some(t) = p.ins.iter_mut().find(|t| t.mid == e.mid) {
            let active = e.direction.is_receiving();
            if t.active != active {
                t.active = active;
                t.layers.clear();
                let room = p.room;
                self.dirty_rooms.insert(room);
            }
            return;
        }
        if e.direction.is_receiving() {
            let kind = p
                .rtc
                .as_ref()
                .and_then(|r| r.media(e.mid))
                .map(|m| m.kind());
            if let Some(kind) = kind {
                self.add_track_in(key, e.mid, kind);
            }
        }
    }

    fn forward(&mut self, src_key: Key, data: MediaData, now: Instant) {
        let Some(src) = self.parts.get_mut(&src_key) else {
            return;
        };
        let Some(tin) = src.ins.iter_mut().find(|t| t.mid == data.mid) else {
            return;
        };
        if !tin.active || tin.ignored {
            return;
        }
        let (kind, track, mid) = (tin.kind, tin.id, tin.mid);
        let audio = policy::is_audio(kind);
        if let Some(rid) = data.rid {
            if let Some(l) = tin.layers.iter_mut().find(|(r, _)| *r == rid) {
                l.1 = now;
            } else if tin.layers.len() < 4 {
                tin.layers.push((rid, now));
            }
        }
        let layers: Vec<Rid> = tin
            .layers
            .iter()
            .filter(|(_, t)| now.saturating_duration_since(*t) < policy::LAYER_EXPIRY)
            .map(|(r, _)| *r)
            .collect();
        let allowed = src.publish.allows(kind);
        if kind == TrackKind::Audio
            && allowed
            && policy::is_loud(data.ext_vals.audio_level, data.data.len())
        {
            src.last_loud = Some(now);
        }
        let src_user = src.id.user;
        let room = src.room;
        let mut keyframes: Vec<Option<Rid>> = vec![];
        if !audio && !data.contiguous {
            keyframes.push(data.rid);
        }
        if !allowed {
            self.request_keyframes(src_key, track, keyframes, now);
            return;
        }
        let keyframe = data.is_keyframe();
        let layer_names: Vec<&str> = layers.iter().map(|r| &**r).collect();
        let subs: Vec<Key> = self
            .parts
            .iter()
            .filter(|(k, p)| {
                **k != src_key
                    && p.room == room
                    && p.sub.receives(kind)
                    && p.outs
                        .iter()
                        .any(|o| o.source == track && matches!(o.state, OutState::Open(_)))
            })
            .map(|(k, _)| *k)
            .collect();
        let mut published = false;
        for k in subs {
            let Some(sub) = self.parts.get_mut(&k) else {
                continue;
            };
            let desired = sub.sub.quality_for(src_user);
            let Some(out) = sub
                .outs
                .iter_mut()
                .find(|o| o.source == track && matches!(o.state, OutState::Open(_)))
            else {
                continue;
            };
            let OutState::Open(out_mid) = out.state else {
                continue;
            };
            if !audio {
                if let Some(rid) = data.rid {
                    let target = policy::choose_layer(&layer_names, desired)
                        .and_then(|name| layers.iter().find(|r| &***r == name).copied());
                    if target != out.target_rid {
                        out.target_rid = target;
                        if target != out.current_rid {
                            keyframes.push(target);
                        }
                    }
                    if Some(rid) != out.current_rid {
                        // Switch layers only on a keyframe of the target layer.
                        if Some(rid) == out.target_rid && keyframe {
                            out.current_rid = Some(rid);
                            out.waiting_keyframe = false;
                        } else {
                            continue;
                        }
                    }
                }
                if out.waiting_keyframe {
                    if keyframe {
                        out.waiting_keyframe = false;
                    } else {
                        keyframes.push(data.rid);
                        continue;
                    }
                }
            }
            let Some(rtc) = sub.rtc.as_mut().filter(|r| r.is_alive()) else {
                continue;
            };
            let Some(writer) = rtc.writer(out_mid) else {
                continue;
            };
            let Some(pt) = writer.match_params(data.params) else {
                continue;
            };
            let writer = match (data.ext_vals.audio_level, data.ext_vals.voice_activity) {
                (Some(level), Some(va)) => writer.audio_level(level, va),
                _ => writer,
            };
            match writer.write(pt, data.network_time, data.time, data.data.clone()) {
                Ok(()) => {
                    sub.frames_received += 1;
                    published = true;
                    self.frames_forwarded += 1;
                    self.bytes_forwarded += data.data.len() as u64;
                }
                Err(e) => tracing::debug!(?e, %mid, "forward write failed"),
            }
            self.drain(k);
        }
        if published && let Some(src) = self.parts.get_mut(&src_key) {
            src.frames_published += 1;
        }
        self.request_keyframes(src_key, track, keyframes, now);
    }

    fn request_keyframes(
        &mut self,
        src_key: Key,
        track: TrackId,
        mut rids: Vec<Option<Rid>>,
        now: Instant,
    ) {
        rids.dedup();
        for rid in rids {
            self.request_source_keyframe(src_key, track, rid, KeyframeRequestKind::Pli, now);
        }
    }

    /// Ask the publisher of `track` for a keyframe (throttled per layer).
    fn request_source_keyframe(
        &mut self,
        src_key: Key,
        track: TrackId,
        rid: Option<Rid>,
        kind: KeyframeRequestKind,
        now: Instant,
    ) {
        let Some(src) = self.parts.get_mut(&src_key) else {
            return;
        };
        let Some(tin) = src.ins.iter_mut().find(|t| t.id == track) else {
            return;
        };
        if tin.media_kind != MediaKind::Video {
            return;
        }
        // Simulcast sources need a concrete layer.
        let rids: Vec<Option<Rid>> = match rid {
            Some(r) => vec![Some(r)],
            None if !tin.layers.is_empty() => tin.layers.iter().map(|(r, _)| Some(*r)).collect(),
            None => vec![None],
        };
        let mid = tin.mid;
        let mut to_send = vec![];
        for rid in rids {
            let recent = tin
                .last_keyframe_request
                .iter()
                .any(|(r, t)| *r == rid && now.saturating_duration_since(*t) < KEYFRAME_THROTTLE);
            if recent {
                continue;
            }
            tin.last_keyframe_request.retain(|(r, _)| *r != rid);
            tin.last_keyframe_request.push((rid, now));
            to_send.push(rid);
        }
        for rid in to_send {
            let Some(rtc) = self
                .parts
                .get_mut(&src_key)
                .and_then(|p| p.rtc.as_mut())
                .filter(|r| r.is_alive())
            else {
                return;
            };
            let Some(mut w) = rtc.writer(mid) else {
                return;
            };
            let kind = if w.is_request_keyframe_possible(kind) {
                kind
            } else if w.is_request_keyframe_possible(KeyframeRequestKind::Fir) {
                KeyframeRequestKind::Fir
            } else {
                return;
            };
            if let Err(e) = w.request_keyframe(rid, kind) {
                tracing::trace!(?e, "keyframe request failed");
            }
            self.drain(src_key);
        }
    }

    fn keyframe_from_subscriber(&mut self, key: Key, req: KeyframeRequest, now: Instant) {
        let Some(p) = self.parts.get(&key) else {
            return;
        };
        let Some(out) = p.outs.iter().find(|o| o.mid() == Some(req.mid)) else {
            return;
        };
        let (src_key, track, rid) = (out.source_key, out.source, out.current_rid);
        self.request_source_keyframe(src_key, track, rid, req.kind, now);
    }

    // ------------------------------------------------------------ negotiation

    fn flush_dirty(&mut self) {
        while let Some(room) = self.dirty_rooms.pop_first() {
            let keys: Vec<Key> = self
                .parts
                .iter()
                .filter(|(_, p)| p.room == room)
                .map(|(k, _)| *k)
                .collect();
            for k in keys {
                self.reconcile(k);
                self.negotiate(k);
            }
        }
    }

    /// Bring participant `key`'s forwarded tracks in line with what it should receive.
    fn reconcile(&mut self, key: Key) {
        let Some(sub) = self.parts.get(&key) else {
            return;
        };
        let (room, sub_user) = (sub.room, sub.id.user);
        struct Want {
            track: TrackId,
            src_key: Key,
            src_user: UserId,
            kind: TrackKind,
            media_kind: MediaKind,
        }
        let mut wanted: Vec<Want> = vec![];
        for (k, p) in &self.parts {
            if *k == key || p.room != room || !p.alive() {
                continue;
            }
            for t in &p.ins {
                let publishable = t.kind == TrackKind::Audio || p.publish.allows(t.kind);
                if t.active
                    && !t.ignored
                    && publishable
                    && sub.sub.subscribes(sub_user, p.id.user, t.kind)
                {
                    wanted.push(Want {
                        track: t.id,
                        src_key: *k,
                        src_user: p.id.user,
                        kind: t.kind,
                        media_kind: t.media_kind,
                    });
                }
            }
        }
        let Some(sub) = self.parts.get_mut(&key) else {
            return;
        };
        sub.outs
            .retain(|o| o.state != OutState::ToOpen || wanted.iter().any(|w| w.track == o.source));
        for o in &mut sub.outs {
            let is_wanted = wanted.iter().any(|w| w.track == o.source);
            match o.state {
                OutState::Open(m) if !is_wanted => o.state = OutState::ToStop(m),
                OutState::ToStop(m) if is_wanted => {
                    o.state = OutState::Open(m);
                    o.waiting_keyframe = o.media_kind == MediaKind::Video;
                }
                _ => {}
            }
        }
        for w in wanted {
            let have = sub.outs.iter().any(|o| {
                o.source == w.track
                    && matches!(
                        o.state,
                        OutState::ToOpen | OutState::Negotiating(_) | OutState::Open(_)
                    )
            });
            if !have {
                sub.outs.push(TrackOut {
                    source: w.track,
                    source_key: w.src_key,
                    source_user: w.src_user,
                    kind: w.kind,
                    media_kind: w.media_kind,
                    state: OutState::ToOpen,
                    current_rid: None,
                    target_rid: None,
                    waiting_keyframe: w.media_kind == MediaKind::Video,
                });
            }
        }
    }

    /// Send a server offer if participant `key` has track changes and no
    /// negotiation in flight.
    fn negotiate(&mut self, key: Key) {
        let Some(part) = self.parts.get_mut(&key) else {
            return;
        };
        if part.pending.is_some() || !part.alive() {
            return;
        }
        if !part
            .outs
            .iter()
            .any(|o| matches!(o.state, OutState::ToOpen | OutState::ToStop(_)))
        {
            return;
        }
        let Part { rtc, outs, .. } = part;
        let Some(rtc) = rtc.as_mut() else {
            return;
        };
        let mut change = rtc.sdp_api();
        for o in outs.iter_mut() {
            match o.state {
                OutState::ToOpen => {
                    let mid = change.add_media(
                        o.media_kind,
                        Direction::SendOnly,
                        Some(o.source_user.to_string()),
                        Some(format!("{}-{}", o.source_user, kind_tag(o.kind))),
                        None,
                    );
                    o.state = OutState::Negotiating(mid);
                }
                OutState::ToStop(m) => {
                    change.stop_media(m);
                    o.state = OutState::NegotiatingStop(m);
                }
                _ => {}
            }
        }
        let applied = change.apply();
        let Some((offer, pending)) = applied else {
            for o in outs.iter_mut() {
                match o.state {
                    OutState::Negotiating(_) => o.state = OutState::ToOpen,
                    OutState::NegotiatingStop(m) => o.state = OutState::ToStop(m),
                    _ => {}
                }
            }
            self.drain(key);
            return;
        };
        part.pending = Some(pending);
        let id = part.id.clone();
        self.drain(key);
        // Track map first so the client knows the owners when tracks appear.
        self.sync_track_map(key);
        self.emit(
            &id,
            VoiceSignal::ServerOffer {
                sdp: offer.to_sdp_string(),
            },
        );
    }

    fn sync_track_map(&mut self, key: Key) {
        let Some(p) = self.parts.get_mut(&key) else {
            return;
        };
        let tracks: Vec<TrackInfo> = p
            .outs
            .iter()
            .filter_map(|o| match o.state {
                OutState::Negotiating(m) | OutState::Open(m) => Some(TrackInfo {
                    mid: m.to_string(),
                    user_id: o.source_user,
                    kind: o.kind,
                }),
                _ => None,
            })
            .collect();
        if p.last_track_map.as_ref() == Some(&tracks) {
            return;
        }
        p.last_track_map = Some(tracks.clone());
        let id = p.id.clone();
        self.emit(&id, VoiceSignal::TrackMap { tracks });
    }

    // ------------------------------------------------------------ housekeeping

    fn tick(&mut self, now: Instant) {
        let mut timed_out = vec![];
        for (k, p) in &mut self.parts {
            if p.rtc.is_some() && !p.alive() && p.disconnected_since.is_none() {
                p.connected = false;
                p.disconnected_since = Some(now);
            }
            let expired = if p.connected_once {
                p.disconnected_since
                    .is_some_and(|t| now.saturating_duration_since(t) > self.cfg.disconnect_timeout)
            } else {
                now.saturating_duration_since(p.media_started) > self.cfg.connect_timeout
            };
            if expired {
                timed_out.push(*k);
            }
        }
        for k in timed_out {
            if let Some(id) = self.remove(k) {
                tracing::info!(user = %id.user, "SFU participant timed out");
                let _ = self.events.send(SfuEvent::TimedOut(id));
            }
        }

        let mut rooms: BTreeMap<RoomId, Vec<UserId>> = BTreeMap::new();
        for p in self.parts.values() {
            let users = rooms.entry(p.room).or_default();
            let has_mic = p
                .ins
                .iter()
                .any(|t| t.kind == TrackKind::Audio && t.active && !t.ignored);
            if p.publish.audio && has_mic && policy::is_speaking(p.last_loud, now) {
                users.push(p.id.user);
            }
        }
        for (room, mut users) in rooms.clone() {
            users.sort();
            let prev = self.speaking.get(&room).cloned().unwrap_or_default();
            if prev != users {
                for p in self.parts.values().filter(|p| p.room == room) {
                    self.emit(
                        &p.id,
                        VoiceSignal::Speaking {
                            users: users.clone(),
                        },
                    );
                }
                self.speaking.insert(room, users);
            }
        }
        self.speaking.retain(|r, _| rooms.contains_key(r));
    }

    fn stats(&self) -> SfuStats {
        let rooms: BTreeSet<RoomId> = self.parts.values().map(|p| p.room).collect();
        SfuStats {
            rooms: rooms.len(),
            participants: self.parts.len(),
            connected: self.parts.values().filter(|p| p.connected).count(),
            tracks_in: self
                .parts
                .values()
                .map(|p| p.ins.iter().filter(|t| t.active).count())
                .sum(),
            tracks_out: self
                .parts
                .values()
                .map(|p| {
                    p.outs
                        .iter()
                        .filter(|o| matches!(o.state, OutState::Open(_)))
                        .count()
                })
                .sum(),
            frames_forwarded: self.frames_forwarded,
            bytes_forwarded: self.bytes_forwarded,
        }
    }

    fn info(&self, key: Key) -> Option<ParticipantInfo> {
        let p = self.parts.get(&key)?;
        Some(ParticipantInfo {
            room: p.room,
            connected: p.connected,
            tracks_in: p
                .ins
                .iter()
                .map(|t| (t.mid.to_string(), t.kind, t.active && !t.ignored))
                .collect(),
            tracks_out: p
                .outs
                .iter()
                .filter_map(|o| match o.state {
                    OutState::Open(m) => Some(TrackInfo {
                        mid: m.to_string(),
                        user_id: o.source_user,
                        kind: o.kind,
                    }),
                    _ => None,
                })
                .collect(),
            frames_received: p.frames_received,
            frames_published: p.frames_published,
            publish: p.publish,
            deaf: p.sub.deaf,
        })
    }

    fn shutdown(&mut self, _now: Instant) {
        let keys: Vec<Key> = self.parts.keys().copied().collect();
        for k in keys {
            self.remove(k);
        }
    }
}

impl TrackOut {
    fn mid(&self) -> Option<Mid> {
        match self.state {
            OutState::ToOpen => None,
            OutState::Negotiating(m)
            | OutState::Open(m)
            | OutState::ToStop(m)
            | OutState::NegotiatingStop(m) => Some(m),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_extraction() {
        let sdp = "v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\na=fingerprint:sha-256 AB:CD\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n";
        assert_eq!(sdp_fingerprint(sdp).as_deref(), Some("sha-256 ab:cd"));
        assert_eq!(sdp_fingerprint("v=0\r\n"), None);
    }

    #[test]
    fn kind_tags_are_token_chars() {
        for k in [
            TrackKind::Audio,
            TrackKind::Video,
            TrackKind::ScreenAudio,
            TrackKind::ScreenVideo,
        ] {
            assert!(
                kind_tag(k)
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            );
        }
    }
}
