//! A str0m WebRTC client peer for the Miackalvin SFU.
//!
//! Synchronous and single-threaded: the owner calls [`Peer::poll`] in a
//! loop (it blocks on the UDP socket up to a deadline) and reacts to the
//! returned [`PeerEvent`]s. Signalling is plain [`VoiceSignal`]s.
//!
//! Negotiation follows the SFU's rules: the client sends one initial
//! `Offer` (one `sendrecv` Opus m-line, optionally one `sendonly` VP8
//! m-line for externally encoded video); the server answers and then adds
//! remote tracks via `ServerOffer`, which the peer answers with
//! `ClientAnswer`. A `ServerOffer` arriving while our own offer is pending
//! is ignored (the SFU rolls its offer back and re-offers after answering).

use miackalvin_voice_api::tracks::{RemoteTracks, TrackChange};
use miackalvin_voice_api::{ConnectionState, TrackInfo, TrackKind, UserId, VoiceSignal};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, Frequency, KeyframeRequestKind, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

#[derive(Clone, Debug)]
pub struct PeerConfig {
    /// Local UDP bind address (`0.0.0.0:0` by default).
    pub bind: SocketAddr,
    /// Publish a microphone track (one `sendrecv` Opus m-line).
    pub audio: bool,
    /// Publish an externally encoded VP8 video track (`sendonly`).
    pub video: bool,
}

impl Default for PeerConfig {
    fn default() -> Self {
        Self {
            bind: (Ipv4Addr::UNSPECIFIED, 0).into(),
            audio: true,
            video: false,
        }
    }
}

/// Received media frame.
#[derive(Clone, Debug)]
pub struct MediaFrame {
    pub mid: String,
    /// Owner according to the latest `TrackMap` (None if not mapped yet).
    pub user_id: Option<UserId>,
    pub kind: Option<TrackKind>,
    /// RTP timestamp (48 kHz for audio, 90 kHz for video), rollover-extended.
    pub timestamp: u64,
    pub data: Arc<[u8]>,
    /// RFC 6464 level (dBov, negative) if the sender included it.
    pub audio_level: Option<i8>,
    pub keyframe: bool,
}

#[derive(Clone, Debug)]
pub enum PeerEvent {
    /// Send to the SFU through the gateway.
    Signal(VoiceSignal),
    State(ConnectionState),
    Audio(MediaFrame),
    Video(MediaFrame),
    Tracks(Vec<TrackChange>),
    Speaking(Vec<UserId>),
    StreamViewers {
        user_id: UserId,
        count: u32,
    },
}

#[derive(Clone, Debug, Default)]
pub struct PeerStats {
    pub packets_received: u64,
    pub bytes_received: u64,
    pub packets_sent: u64,
    pub bytes_sent: u64,
    pub audio_frames_sent: u64,
    pub video_frames_sent: u64,
}

pub struct Peer {
    rtc: Rtc,
    socket: UdpSocket,
    bound: SocketAddr,
    /// Our host candidate (derived from the route to the SFU).
    local_candidate: Option<SocketAddr>,
    pending: Option<SdpPendingOffer>,
    audio_mid: Option<Mid>,
    video_mid: Option<Mid>,
    audio_pt: Option<Pt>,
    video_pt: Option<Pt>,
    tracks: RemoteTracks,
    me: Option<UserId>,
    state: ConnectionState,
    timeout: Instant,
    buf: Vec<u8>,
    events: Vec<PeerEvent>,
    stats: PeerStats,
    video_start: Option<Instant>,
}

impl Peer {
    pub fn new(cfg: &PeerConfig, me: Option<UserId>) -> std::io::Result<Self> {
        let socket = UdpSocket::bind(cfg.bind)?;
        let bound = socket.local_addr()?;
        let now = Instant::now();
        let rtc = RtcConfig::new()
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .clear_codecs()
            .enable_opus(true, false)
            .enable_vp8(true)
            .build(now);
        let mut peer = Self {
            rtc,
            socket,
            bound,
            local_candidate: None,
            pending: None,
            audio_mid: None,
            video_mid: None,
            audio_pt: None,
            video_pt: None,
            tracks: RemoteTracks::new(),
            me,
            state: ConnectionState::Connecting,
            timeout: now,
            buf: vec![0; 2000],
            events: vec![],
            stats: PeerStats::default(),
            video_start: None,
        };
        let mut change = peer.rtc.sdp_api();
        if cfg.audio {
            peer.audio_mid =
                Some(change.add_media(MediaKind::Audio, Direction::SendRecv, None, None, None));
        }
        if cfg.video {
            peer.video_mid =
                Some(change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None));
        }
        if !cfg.audio && !cfg.video {
            // A valid offer needs at least one m-line: receive-only audio.
            change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        }
        match change.apply() {
            Some((offer, pending)) => {
                peer.pending = Some(pending);
                peer.events.push(PeerEvent::Signal(VoiceSignal::Offer {
                    sdp: offer.to_sdp_string(),
                }));
            }
            None => {
                return Err(std::io::Error::other("failed to create offer"));
            }
        }
        peer.drain();
        // Declare our track kinds so the SFU never has to guess.
        let mut declared = vec![];
        if let Some(m) = peer.audio_mid {
            declared.push((m, TrackKind::Audio));
        }
        if let Some(m) = peer.video_mid {
            declared.push((m, TrackKind::Video));
        }
        if !declared.is_empty() {
            let tracks = declared
                .into_iter()
                .map(|(m, kind)| TrackInfo {
                    mid: m.to_string(),
                    user_id: me.unwrap_or(UserId::NIL),
                    kind,
                })
                .collect();
            // Sent before the offer is processed? Order: Offer first, then the
            // declaration — the SFU re-labels tracks when declarations arrive.
            peer.events
                .push(PeerEvent::Signal(VoiceSignal::TrackMap { tracks }));
        }
        Ok(peer)
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.bound
    }

    pub fn state(&self) -> ConnectionState {
        self.state
    }

    pub fn tracks(&self) -> &RemoteTracks {
        &self.tracks
    }

    pub fn stats(&self) -> &PeerStats {
        &self.stats
    }

    pub fn is_connected(&self) -> bool {
        self.state == ConnectionState::Connected
    }

    /// Take events produced so far (also returned by [`Self::poll`]).
    pub fn take_events(&mut self) -> Vec<PeerEvent> {
        std::mem::take(&mut self.events)
    }

    fn set_state(&mut self, s: ConnectionState) {
        if self.state != s {
            self.state = s;
            self.events.push(PeerEvent::State(s));
        }
    }

    fn drain(&mut self) {
        loop {
            if !self.rtc.is_alive() {
                self.set_state(ConnectionState::Closed);
                self.timeout = Instant::now() + Duration::from_secs(3600);
                return;
            }
            match self.rtc.poll_output() {
                Ok(Output::Timeout(t)) => {
                    self.timeout = t;
                    return;
                }
                Ok(Output::Transmit(t)) => {
                    self.stats.packets_sent += 1;
                    self.stats.bytes_sent += t.contents.len() as u64;
                    if let Err(e) = self.socket.send_to(&t.contents, t.destination) {
                        tracing::trace!(?e, "peer send failed");
                    }
                }
                Ok(Output::Event(e)) => self.on_event(e),
                Err(e) => {
                    tracing::debug!(?e, "peer poll_output failed");
                    self.rtc.disconnect();
                }
            }
        }
    }

    fn on_event(&mut self, e: Event) {
        match e {
            Event::Connected => self.set_state(ConnectionState::Connected),
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                self.set_state(ConnectionState::Disconnected)
            }
            Event::IceConnectionStateChange(s) if s.is_connected() => {
                if self.rtc.is_connected() {
                    self.set_state(ConnectionState::Connected)
                }
            }
            Event::MediaData(d) => {
                let mid = d.mid.to_string();
                let info = self.tracks.get(&mid);
                let frame = MediaFrame {
                    user_id: info.map(|t| t.user_id),
                    kind: info.map(|t| t.kind),
                    mid,
                    timestamp: d.time.numer(),
                    keyframe: d.is_keyframe(),
                    audio_level: d.ext_vals.audio_level,
                    data: d.data,
                };
                self.stats.packets_received += 1;
                self.stats.bytes_received += frame.data.len() as u64;
                let audio = self
                    .rtc
                    .media(d.mid)
                    .is_some_and(|m| m.kind() == MediaKind::Audio);
                self.events.push(if audio {
                    PeerEvent::Audio(frame)
                } else {
                    PeerEvent::Video(frame)
                });
            }
            _ => {}
        }
    }

    /// Handle a signal from the SFU.
    pub fn handle_signal(&mut self, sig: VoiceSignal) {
        match sig {
            VoiceSignal::Answer { sdp } => self.on_answer(&sdp),
            VoiceSignal::ServerOffer { sdp } => self.on_server_offer(&sdp),
            VoiceSignal::TrackMap { tracks } => {
                let changes = self.tracks.apply(tracks, self.me);
                if !changes.is_empty() {
                    self.events.push(PeerEvent::Tracks(changes));
                }
            }
            VoiceSignal::StreamViewers { user_id, count } => {
                self.events
                    .push(PeerEvent::StreamViewers { user_id, count });
            }
            VoiceSignal::Speaking { users } => {
                let me = self.me;
                self.events.push(PeerEvent::Speaking(
                    users.into_iter().filter(|u| Some(*u) != me).collect(),
                ));
            }
            VoiceSignal::Candidate { candidate, .. } => {
                let c = candidate.trim();
                let c = c.strip_prefix("a=").unwrap_or(c);
                if let Ok(cand) = Candidate::from_sdp_string(c) {
                    self.rtc.add_remote_candidate(cand);
                    self.drain();
                }
            }
            // Client → server only.
            VoiceSignal::Offer { .. }
            | VoiceSignal::ClientAnswer { .. }
            | VoiceSignal::SetVideoQuality { .. }
            | VoiceSignal::WatchStream { .. } => {}
        }
    }

    fn on_answer(&mut self, sdp: &str) {
        let Some(pending) = self.pending.take() else {
            tracing::debug!("answer without pending offer");
            return;
        };
        let answer = match SdpAnswer::from_sdp_string(sdp) {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!(?e, "bad SDP answer");
                self.set_state(ConnectionState::Failed);
                return;
            }
        };
        if let Err(e) = self.rtc.sdp_api().accept_answer(pending, answer) {
            tracing::warn!(?e, "answer rejected");
            self.drain();
            self.set_state(ConnectionState::Failed);
            return;
        }
        self.drain();
        self.add_local_candidates(sdp);
        self.cache_payload_types();
    }

    fn on_server_offer(&mut self, sdp: &str) {
        if self.pending.is_some() {
            // Glare: the SFU rolls back its offer when it gets ours.
            tracing::debug!("ignoring server offer while our offer is pending");
            return;
        }
        let offer = match SdpOffer::from_sdp_string(sdp) {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(?e, "bad server offer");
                return;
            }
        };
        match self.rtc.sdp_api().accept_offer(offer) {
            Ok(answer) => {
                self.events
                    .push(PeerEvent::Signal(VoiceSignal::ClientAnswer {
                        sdp: answer.to_sdp_string(),
                    }));
            }
            Err(e) => tracing::warn!(?e, "server offer rejected"),
        }
        self.drain();
    }

    /// Add a host candidate on the interface that routes to the SFU.
    fn add_local_candidates(&mut self, answer_sdp: &str) {
        if self.local_candidate.is_some() {
            return;
        }
        let remote = answer_sdp
            .lines()
            .filter_map(|l| l.trim().strip_prefix("a="))
            .filter(|l| l.starts_with("candidate:"))
            .filter_map(|l| Candidate::from_sdp_string(l).ok())
            .map(|c| c.addr())
            .next();
        let ip = if !self.bound.ip().is_unspecified() {
            Some(self.bound.ip())
        } else {
            remote.and_then(route_ip)
        };
        let Some(ip) = ip else {
            tracing::warn!("could not determine a local address for the SFU");
            self.set_state(ConnectionState::Failed);
            return;
        };
        let addr = SocketAddr::new(ip, self.bound.port());
        match Candidate::host(addr, "udp") {
            Ok(c) => {
                self.rtc.add_local_candidate(c);
                self.local_candidate = Some(addr);
                self.drain();
            }
            Err(e) => tracing::warn!(?e, %addr, "bad local candidate"),
        }
    }

    fn cache_payload_types(&mut self) {
        let find = |rtc: &mut Rtc, mid: Option<Mid>, codec: Codec| -> Option<Pt> {
            let w = rtc.writer(mid?)?;
            w.payload_params()
                .find(|p| p.spec().codec == codec)
                .map(|p| p.pt())
        };
        self.audio_pt = find(&mut self.rtc, self.audio_mid, Codec::Opus);
        self.video_pt = find(&mut self.rtc, self.video_mid, Codec::Vp8);
    }

    /// Next time [`Self::poll`] must be called by.
    pub fn next_timeout(&self) -> Instant {
        self.timeout
    }

    /// Wait for network input until `until` (or the str0m timeout, whichever
    /// is first), process everything that arrived, and return events.
    pub fn poll(&mut self, until: Instant) -> Vec<PeerEvent> {
        let now = Instant::now();
        let deadline = until.min(self.timeout);
        if deadline > now {
            let wait = (deadline - now).max(Duration::from_millis(1));
            let _ = self.socket.set_read_timeout(Some(wait));
            self.recv_one();
        }
        // Drain whatever else is queued without blocking.
        if self.socket.set_nonblocking(true).is_ok() {
            for _ in 0..256 {
                if !self.recv_one() {
                    break;
                }
            }
            let _ = self.socket.set_nonblocking(false);
        }
        let now = Instant::now();
        if now >= self.timeout {
            if let Err(e) = self.rtc.handle_input(Input::Timeout(now)) {
                tracing::debug!(?e, "peer timeout handling failed");
            }
            self.drain();
        }
        self.take_events()
    }

    /// Receive and handle one datagram. Returns false if nothing was read.
    fn recv_one(&mut self) -> bool {
        let (n, source) = match self.socket.recv_from(&mut self.buf) {
            Ok(v) => v,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return false;
            }
            Err(e) => {
                tracing::trace!(?e, "peer recv error");
                return false;
            }
        };
        let destination = self.local_candidate.unwrap_or(self.bound);
        let now = Instant::now();
        let Ok(contents) = self.buf[..n].try_into() else {
            return true;
        };
        let input = Input::Receive(
            now,
            Receive {
                proto: Protocol::Udp,
                source,
                destination,
                contents,
            },
        );
        if self.rtc.accepts(&input) {
            if let Err(e) = self.rtc.handle_input(input) {
                tracing::debug!(?e, "peer rejected input");
            }
            self.drain();
        }
        true
    }

    /// Send one Opus frame. `rtp_time` is in 48 kHz units, `level_db` is the
    /// frame's dBFS level (for the RFC 6464 extension).
    pub fn send_audio(
        &mut self,
        opus: &[u8],
        rtp_time: u64,
        level_db: f32,
        talkspurt: bool,
    ) -> bool {
        let (Some(mid), Some(pt)) = (self.audio_mid, self.audio_pt) else {
            return false;
        };
        if !self.is_connected() {
            return false;
        }
        let Some(w) = self.rtc.writer(mid) else {
            return false;
        };
        let level = -(miackalvin_voice_api::vad::rfc6464_level(level_db) as i8);
        let w = w
            .audio_level(level, level_db > -60.0)
            .start_of_talkspurt(talkspurt);
        let ok = w
            .write(
                pt,
                Instant::now(),
                MediaTime::new(rtp_time, Frequency::FORTY_EIGHT_KHZ),
                opus.to_vec(),
            )
            .is_ok();
        if ok {
            self.stats.audio_frames_sent += 1;
        }
        self.drain();
        ok
    }

    /// Send one encoded VP8 frame (requires `PeerConfig::video`).
    pub fn send_video(&mut self, frame: &[u8]) -> bool {
        let (Some(mid), Some(pt)) = (self.video_mid, self.video_pt) else {
            return false;
        };
        if !self.is_connected() {
            return false;
        }
        let now = Instant::now();
        let start = *self.video_start.get_or_insert(now);
        let ts = (now - start).as_micros() as u64 * 9 / 100;
        let Some(w) = self.rtc.writer(mid) else {
            return false;
        };
        let ok = w
            .write(
                pt,
                now,
                MediaTime::new(ts, Frequency::NINETY_KHZ),
                frame.to_vec(),
            )
            .is_ok();
        if ok {
            self.stats.video_frames_sent += 1;
        }
        self.drain();
        ok
    }

    /// Ask the SFU for a keyframe on a received video track.
    pub fn request_keyframe(&mut self, mid: &str) {
        let mid = Mid::from(mid);
        if let Some(mut w) = self.rtc.writer(mid)
            && w.is_request_keyframe_possible(KeyframeRequestKind::Pli)
        {
            let _ = w.request_keyframe(None, KeyframeRequestKind::Pli);
        }
        self.drain();
    }

    /// Close the connection (sends DTLS close_notify / RTCP BYE).
    pub fn close(&mut self) {
        if self.rtc.close().is_ok() {
            self.drain();
        }
        self.rtc.disconnect();
        self.set_state(ConnectionState::Closed);
    }
}

/// Which local IP the OS would use to reach `remote` (no packets are sent).
pub fn route_ip(remote: SocketAddr) -> Option<IpAddr> {
    let bind: SocketAddr = if remote.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let s = UdpSocket::bind(bind).ok()?;
    s.connect(remote).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_to_loopback() {
        assert_eq!(
            route_ip("127.0.0.1:9".parse().unwrap()),
            Some(IpAddr::V4(Ipv4Addr::LOCALHOST))
        );
    }

    #[test]
    fn initial_offer_and_declaration() {
        let me = UserId::new();
        let mut p = Peer::new(
            &PeerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                audio: true,
                video: true,
            },
            Some(me),
        )
        .unwrap();
        let ev = p.take_events();
        let Some(PeerEvent::Signal(VoiceSignal::Offer { sdp })) = ev.first() else {
            panic!("{ev:?}")
        };
        assert!(sdp.contains("m=audio"));
        assert!(sdp.contains("m=video"));
        assert!(sdp.contains("opus"));
        let Some(PeerEvent::Signal(VoiceSignal::TrackMap { tracks })) = ev.get(1) else {
            panic!("{ev:?}")
        };
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[1].kind, TrackKind::Video);
        // Not connected yet: sending is refused.
        assert!(!p.send_audio(&[1, 2, 3], 0, -20.0, true));
    }
}
