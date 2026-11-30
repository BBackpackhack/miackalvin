//! Miackalvin SFU: a selective forwarding unit built on [`str0m`] (sans-IO
//! WebRTC).
//!
//! - One UDP socket for every peer (ICE-lite, DTLS-SRTP), demultiplexed by
//!   ICE credentials and remote address.
//! - Rooms are voice channels; participants are `(user, gateway session)`.
//! - Clients publish their tracks with an SDP offer; the SFU answers and
//!   then adds one `sendonly` m-line per forwarded remote track via
//!   server-initiated renegotiation (`ServerOffer` → `ClientAnswer`).
//! - Media is forwarded at frame level (str0m depacketizes and repacketizes),
//!   with payload-type mapping per receiver, keyframe requests when a
//!   receiver starts a video track, simulcast layer selection and speaking
//!   detection from the RFC 6464 audio-level extension.
//!
//! All signalling output (answers, server offers, track maps, speaking) is
//! delivered **in order** on the [`SfuEvent`] stream returned by
//! [`Sfu::start`]; the caller relays it to the participant's gateway session.
//!
//! The SFU runs on its own thread with a private single-threaded tokio
//! runtime; [`Sfu`] is a cheap handle that talks to it over a channel. Dropping
//! the last handle stops the SFU.
#![forbid(unsafe_code)]

mod engine;
pub mod policy;

pub use policy::Publish;

use miackalvin_proto::models::{TrackInfo, TrackKind, VideoQuality, VoiceSignal};
use miackalvin_proto::{ChannelId, UserId};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Rooms are voice channels.
pub type RoomId = ChannelId;

/// A media participant: one user connected through one gateway session.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ParticipantId {
    pub user: UserId,
    pub session: String,
}

impl ParticipantId {
    pub fn new(user: UserId, session: impl Into<String>) -> Self {
        Self {
            user,
            session: session.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SfuConfig {
    /// UDP bind address (port 0 = ephemeral, see [`Sfu::local_addr`]).
    pub bind: SocketAddr,
    /// IP advertised in the host candidate. Defaults to the bind IP, or the
    /// primary interface address when bound to the unspecified address.
    pub public_ip: Option<IpAddr>,
    /// Joined participants whose media hasn't connected within this time are dropped.
    pub connect_timeout: Duration,
    /// Connected participants whose ICE stays disconnected this long are dropped.
    pub disconnect_timeout: Duration,
}

impl Default for SfuConfig {
    fn default() -> Self {
        Self {
            bind: (Ipv4Addr::UNSPECIFIED, 3478).into(),
            public_ip: None,
            connect_timeout: Duration::from_secs(60),
            disconnect_timeout: Duration::from_secs(20),
        }
    }
}

/// Output of the SFU, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum SfuEvent {
    /// Deliver `signal` to the participant's gateway session.
    Signal {
        to: ParticipantId,
        signal: VoiceSignal,
    },
    /// ICE + DTLS established for the participant.
    Connected(ParticipantId),
    /// The participant's media never connected or was lost for too long; it
    /// has been removed from the SFU.
    TimedOut(ParticipantId),
}

#[derive(Debug, thiserror::Error)]
pub enum SfuError {
    #[error("unknown participant")]
    UnknownParticipant,
    #[error("invalid SDP: {0}")]
    InvalidSdp(String),
    #[error("negotiation failed: {0}")]
    Negotiation(String),
    #[error("invalid candidate: {0}")]
    InvalidCandidate(String),
    #[error("SFU stopped")]
    Stopped,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Aggregate statistics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SfuStats {
    pub rooms: usize,
    pub participants: usize,
    pub connected: usize,
    pub tracks_in: usize,
    pub tracks_out: usize,
    pub frames_forwarded: u64,
    pub bytes_forwarded: u64,
}

/// Inspection data for one participant (tests, admin tooling).
#[derive(Clone, Debug, PartialEq)]
pub struct ParticipantInfo {
    pub room: RoomId,
    pub connected: bool,
    /// Tracks published by the participant: (mid, kind, active).
    pub tracks_in: Vec<(String, TrackKind, bool)>,
    /// Tracks forwarded to the participant (open m-lines).
    pub tracks_out: Vec<TrackInfo>,
    /// Frames forwarded *to* this participant.
    pub frames_received: u64,
    /// Frames this participant published that were forwarded to someone.
    pub frames_published: u64,
    pub publish: Publish,
    pub deaf: bool,
}

pub(crate) type Reply<T> = oneshot::Sender<Result<T, SfuError>>;

pub(crate) enum Command {
    Join(RoomId, ParticipantId, Reply<()>),
    Leave(ParticipantId, Reply<()>),
    Offer(ParticipantId, String, Reply<()>),
    Answer(ParticipantId, String, Reply<()>),
    Candidate(ParticipantId, String, Reply<()>),
    DeclareTracks(ParticipantId, Vec<(String, TrackKind)>, Reply<()>),
    SetPublish(ParticipantId, Publish, Reply<()>),
    SetDeaf(ParticipantId, bool, Reply<()>),
    Watch(ParticipantId, UserId, bool, Reply<()>),
    Quality(ParticipantId, UserId, VideoQuality, Reply<()>),
    Stats(oneshot::Sender<SfuStats>),
    Info(ParticipantId, oneshot::Sender<Option<ParticipantInfo>>),
    Room(RoomId, oneshot::Sender<Vec<ParticipantId>>),
}

/// Handle to a running SFU.
#[derive(Clone)]
pub struct Sfu {
    tx: mpsc::UnboundedSender<Command>,
    local_addr: SocketAddr,
    candidate_addr: SocketAddr,
}

impl Sfu {
    /// Bind the UDP socket and start the SFU thread. Returns the handle and
    /// the ordered event stream.
    pub fn start(cfg: SfuConfig) -> Result<(Sfu, mpsc::UnboundedReceiver<SfuEvent>), SfuError> {
        let socket = UdpSocket::bind(cfg.bind)?;
        socket.set_nonblocking(true)?;
        let local_addr = socket.local_addr()?;
        let ip = cfg
            .public_ip
            .unwrap_or_else(|| detect_host_ip(local_addr.ip()));
        let candidate_addr = SocketAddr::new(ip, local_addr.port());
        let (tx, rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let engine_cfg = cfg.clone();
        std::thread::Builder::new()
            .name("miackalvin-sfu".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        tracing::error!(?e, "failed to start SFU runtime");
                        return;
                    }
                };
                rt.block_on(engine::run(engine_cfg, socket, candidate_addr, rx, ev_tx));
            })?;
        tracing::info!(%local_addr, %candidate_addr, "SFU listening");
        Ok((
            Sfu {
                tx,
                local_addr,
                candidate_addr,
            },
            ev_rx,
        ))
    }

    /// The bound UDP address (actual port when bound to port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The address advertised to clients in the host candidate.
    pub fn candidate_addr(&self) -> SocketAddr {
        self.candidate_addr
    }

    async fn call<T>(&self, f: impl FnOnce(Reply<T>) -> Command) -> Result<T, SfuError> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(f(tx)).map_err(|_| SfuError::Stopped)?;
        rx.await.map_err(|_| SfuError::Stopped)?
    }

    async fn query<T>(&self, f: impl FnOnce(oneshot::Sender<T>) -> Command) -> Result<T, SfuError> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(f(tx)).map_err(|_| SfuError::Stopped)?;
        rx.await.map_err(|_| SfuError::Stopped)
    }

    /// Add a participant to a room (moves it if it is in another room).
    pub async fn join(&self, room: RoomId, p: ParticipantId) -> Result<(), SfuError> {
        self.call(|r| Command::Join(room, p, r)).await
    }

    /// Remove a participant and stop forwarding its media.
    pub async fn leave(&self, p: ParticipantId) -> Result<(), SfuError> {
        self.call(|r| Command::Leave(p, r)).await
    }

    /// Apply a client SDP offer. The answer is emitted as
    /// `SfuEvent::Signal { signal: VoiceSignal::Answer { .. } }` (in order
    /// with any following server offer).
    pub async fn handle_offer(&self, p: ParticipantId, sdp: String) -> Result<(), SfuError> {
        self.call(|r| Command::Offer(p, sdp, r)).await
    }

    /// Apply the client's answer to a `ServerOffer`.
    pub async fn handle_answer(&self, p: ParticipantId, sdp: String) -> Result<(), SfuError> {
        self.call(|r| Command::Answer(p, sdp, r)).await
    }

    /// Trickled remote ICE candidate (`candidate:...`; empty = end of candidates).
    pub async fn handle_candidate(
        &self,
        p: ParticipantId,
        candidate: String,
    ) -> Result<(), SfuError> {
        self.call(|r| Command::Candidate(p, candidate, r)).await
    }

    /// Declare which of the participant's own mids carry which kind (e.g.
    /// screen share). Undeclared tracks default to microphone / camera.
    pub async fn declare_tracks(
        &self,
        p: ParticipantId,
        tracks: Vec<(String, TrackKind)>,
    ) -> Result<(), SfuError> {
        self.call(|r| Command::DeclareTracks(p, tracks, r)).await
    }

    /// What the participant may publish (audio is dropped when muted).
    pub async fn set_publish(&self, p: ParticipantId, publish: Publish) -> Result<(), SfuError> {
        self.call(|r| Command::SetPublish(p, publish, r)).await
    }

    /// Server mute: drop the participant's microphone audio.
    pub async fn set_server_mute(&self, p: ParticipantId, muted: bool) -> Result<(), SfuError> {
        let mut publish = self
            .info(p.clone())
            .await?
            .ok_or(SfuError::UnknownParticipant)?
            .publish;
        publish.audio = !muted;
        self.set_publish(p, publish).await
    }

    /// Deafen: stop forwarding audio to the participant.
    pub async fn set_deaf(&self, p: ParticipantId, deaf: bool) -> Result<(), SfuError> {
        self.call(|r| Command::SetDeaf(p, deaf, r)).await
    }

    /// Subscribe / unsubscribe `target`'s Go Live stream.
    pub async fn watch_stream(
        &self,
        p: ParticipantId,
        target: UserId,
        watch: bool,
    ) -> Result<(), SfuError> {
        self.call(|r| Command::Watch(p, target, watch, r)).await
    }

    /// Choose the simulcast layer forwarded from `target`.
    pub async fn set_video_quality(
        &self,
        p: ParticipantId,
        target: UserId,
        quality: VideoQuality,
    ) -> Result<(), SfuError> {
        self.call(|r| Command::Quality(p, target, quality, r)).await
    }

    pub async fn stats(&self) -> Result<SfuStats, SfuError> {
        self.query(Command::Stats).await
    }

    pub async fn info(&self, p: ParticipantId) -> Result<Option<ParticipantInfo>, SfuError> {
        self.query(|r| Command::Info(p, r)).await
    }

    pub async fn room(&self, room: RoomId) -> Result<Vec<ParticipantId>, SfuError> {
        self.query(|r| Command::Room(room, r)).await
    }
}

/// Address to advertise when bound to `bind_ip`.
fn detect_host_ip(bind_ip: IpAddr) -> IpAddr {
    if !bind_ip.is_unspecified() {
        return bind_ip;
    }
    // Ask the OS which interface routes to a public address (no packets sent).
    let probe = || -> std::io::Result<IpAddr> {
        let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        s.connect((Ipv4Addr::new(192, 0, 2, 1), 9))?;
        Ok(s.local_addr()?.ip())
    };
    match probe() {
        Ok(ip) if !ip.is_unspecified() => ip,
        _ => {
            tracing::warn!(
                "could not detect a host IP for the SFU; advertising 127.0.0.1 (set voice.public_ip)"
            );
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        }
    }
}
