//! Engine-facing voice API shared by every Miackalvin media engine.
//!
//! Two engines implement [`VoiceEngine`]:
//! - `miackalvin-voice-web`: the browser/webview WebRTC engine (web app and
//!   the Tauri desktop shell). Audio + camera + screen share.
//! - `miackalvin-voice-native`: a native Rust audio-only engine (headless
//!   clients, bots, Linux fallback and end-to-end SFU tests).
//!
//! # Driving an engine
//!
//! The engine never talks to the gateway itself; the application relays:
//!
//! 1. Send `UpdateVoiceState { channel_id: Some(..) }` on the gateway.
//! 2. On `Event::VoiceReady(info)` call
//!    [`VoiceEngine::join`]`(JoinOptions::from_ready(&info, me))`.
//! 3. Forward every gateway `Event::VoiceSignal(sig)` to
//!    [`VoiceEngine::handle_signal`].
//! 4. Read [`EngineEvent`]s from the stream returned by
//!    [`VoiceEngine::take_events`]; send every [`EngineEvent::Signal`] to the
//!    gateway as `ClientMessage::VoiceSignal`, and use the rest for UI
//!    (speaking rings, remote video tiles, errors).
//! 5. On leaving (`UpdateVoiceState { channel_id: None }` or a
//!    `VoiceStateUpdate` with `channel_id == None` for ourselves) call
//!    [`VoiceEngine::leave`].
//!
//! Every method is synchronous and cheap: work that is inherently async on
//! some platform (device permission prompts, `getDisplayMedia`, audio
//! decoding) completes in the background and reports through events. This
//! keeps the trait object-safe, `wasm32` compatible and independent of any
//! async runtime.
#![forbid(unsafe_code)]

pub mod tracks;
pub mod vad;

pub use miackalvin_proto::models::{
    IceServer, TrackInfo, TrackKind, VideoQuality, VoiceJoinInfo, VoiceSignal,
};
pub use miackalvin_proto::{ChannelId, UserId};

use serde::{Deserialize, Serialize};

/// 48 kHz is the only sample rate engines use internally.
pub const SAMPLE_RATE: u32 = 48_000;
/// 20 ms audio frames.
pub const FRAME_MS: u32 = 20;
/// Samples per mono 20 ms frame at 48 kHz.
pub const FRAME_SAMPLES: usize = (SAMPLE_RATE / 1000 * FRAME_MS) as usize;

/// Parameters for one voice session, normally built from `VOICE_READY`.
///
/// Serializable so that a UI can hand it to an engine running in another
/// process (the desktop shell's native engine, `voice_join` command).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JoinOptions {
    pub channel_id: ChannelId,
    /// Our own user id (used to ignore our own tracks / speaking state).
    pub user_id: UserId,
    pub ice_servers: Vec<IceServer>,
    /// Target Opus bitrate in bits per second.
    pub bitrate: u32,
}

impl JoinOptions {
    pub fn from_ready(info: &VoiceJoinInfo, me: UserId) -> Self {
        Self {
            channel_id: info.channel_id,
            user_id: me,
            ice_servers: info.ice_servers.clone(),
            bitrate: info.bitrate,
        }
    }
}

/// How the microphone is gated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    /// Transmit while the voice activity detector hears speech.
    #[default]
    VoiceActivity,
    /// Transmit only while the push-to-talk key is held ([`VoiceEngine::set_ptt`]).
    PushToTalk,
}

/// User-facing audio preferences. Engines start from [`AudioSettings::default`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub input_mode: InputMode,
    /// VAD threshold in dBFS (RMS). Typical range -70 (very sensitive) .. -20.
    pub vad_threshold_db: f32,
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub auto_gain_control: bool,
    /// Linear input gain (1.0 = unchanged).
    pub input_volume: f32,
    /// Linear master output gain (1.0 = unchanged).
    pub output_volume: f32,
    /// Linear gain for soundboard clips (on top of the per-clip volume).
    pub soundboard_volume: f32,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            input_mode: InputMode::VoiceActivity,
            vad_threshold_db: vad::DEFAULT_THRESHOLD_DB,
            noise_suppression: true,
            echo_cancellation: true,
            auto_gain_control: true,
            input_volume: 1.0,
            output_volume: 1.0,
            soundboard_volume: 1.0,
            input_device: None,
            output_device: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    AudioInput,
    AudioOutput,
    VideoInput,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// Opaque id to pass back to `set_input_device` / `set_output_device` / `start_video`.
    pub id: String,
    pub label: String,
    pub kind: DeviceKind,
    pub is_default: bool,
}

/// Media connection state (ICE + DTLS).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    #[default]
    Idle,
    Connecting,
    Connected,
    /// Temporarily lost; the engine keeps trying.
    Disconnected,
    Failed,
    Closed,
}

/// Snapshot of transport + audio statistics.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VoiceStats {
    pub state: ConnectionState,
    pub packets_sent: u64,
    pub packets_received: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    /// Remote audio frames lost/concealed by the jitter buffer.
    pub packets_lost: u64,
    pub rtt_ms: Option<f32>,
    /// Current microphone level (dBFS, after processing).
    pub input_level_db: f32,
    /// Whether we are currently transmitting audio.
    pub transmitting: bool,
    /// Number of remote tracks currently received.
    pub remote_tracks: usize,
}

/// What an engine can do on this platform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub audio: bool,
    pub video: bool,
    pub screen_share: bool,
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub output_device_selection: bool,
}

/// Events emitted by an engine.
///
/// Serialized adjacently tagged (`{"type": "connection_state", "data":
/// "connected"}`) when an engine runs out of process: the desktop shell
/// forwards its native engine's events to the webview as `voice-event`s.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum EngineEvent {
    /// Send to the gateway as `ClientMessage::VoiceSignal(..)`.
    Signal(VoiceSignal),
    ConnectionState(ConnectionState),
    /// Our own transmit state changed (after mute / PTT / VAD gating).
    LocalSpeaking(bool),
    /// Users currently speaking, as reported by the SFU (excludes us; use
    /// [`EngineEvent::LocalSpeaking`] for the local user).
    Speaking(Vec<UserId>),
    /// A remote track can now be rendered (`voice-web`: fetch it with
    /// `WebVoiceEngine::remote_stream(user, kind)`).
    RemoteTrackAdded {
        user_id: UserId,
        kind: TrackKind,
    },
    RemoteTrackRemoved {
        user_id: UserId,
        kind: TrackKind,
    },
    /// A local camera / screen / microphone track started (permission granted).
    LocalTrackStarted(TrackKind),
    /// A local track stopped (by the user, the browser "stop sharing" bar, or a device loss).
    LocalTrackStopped(TrackKind),
    /// Result of [`VoiceEngine::refresh_devices`] (or a device change).
    Devices(Vec<DeviceInfo>),
    /// Go Live viewer count for `user_id`'s stream changed (from the SFU).
    StreamViewers {
        user_id: UserId,
        count: u32,
    },
    /// Something went wrong; human-readable.
    Error(String),
}

/// Receiving end of an engine's event stream (runtime-agnostic, wasm-friendly).
pub type EngineEvents = futures_channel::mpsc::UnboundedReceiver<EngineEvent>;
/// Sending end used by engine implementations.
pub type EngineEventSender = futures_channel::mpsc::UnboundedSender<EngineEvent>;

/// Create an event channel (helper for engine implementations).
pub fn event_channel() -> (EngineEventSender, EngineEvents) {
    futures_channel::mpsc::unbounded()
}

/// Common interface of the voice engines. All methods take `&self` (engines
/// use interior mutability) and never block.
pub trait VoiceEngine {
    /// Take the event stream. Returns `None` after the first call.
    fn take_events(&self) -> Option<EngineEvents>;
    /// What this engine supports.
    fn capabilities(&self) -> Capabilities;

    /// Start a media session (after `VOICE_READY`). Emits the initial
    /// [`VoiceSignal::Offer`] through [`EngineEvent::Signal`]. Joining while
    /// already joined restarts the session (e.g. after a channel move).
    fn join(&self, opts: JoinOptions);
    /// Tear down the media session and release devices.
    fn leave(&self);
    /// Feed a `VOICE_SIGNAL` from the gateway (answer, server offer,
    /// candidates, track map, speaking).
    fn handle_signal(&self, signal: VoiceSignal);

    /// Self-mute: stop transmitting audio. (Also send `UpdateVoiceState` so
    /// others see the icon; the SFU drops audio from self-muted users too.)
    fn set_mute(&self, muted: bool);
    /// Self-deafen: silence all received audio (and imply mute in the UI).
    fn set_deaf(&self, deafened: bool);
    fn set_input_mode(&self, mode: InputMode);
    /// Push-to-talk key state (only used in [`InputMode::PushToTalk`]).
    fn set_ptt(&self, active: bool);
    /// VAD threshold in dBFS.
    fn set_vad_threshold(&self, threshold_db: f32);
    fn set_noise_suppression(&self, enabled: bool);
    /// Apply all audio settings at once.
    fn apply_settings(&self, settings: &AudioSettings);
    /// `None` = system default.
    fn set_input_device(&self, device_id: Option<String>);
    /// `None` = system default.
    fn set_output_device(&self, device_id: Option<String>);
    /// Enumerate devices; the result arrives as [`EngineEvent::Devices`].
    fn refresh_devices(&self);

    /// Local per-user playback volume (linear, 0.0 = muted, 1.0 = unchanged, up to 2.0).
    fn set_user_volume(&self, user: UserId, volume: f32);
    /// Master output volume (linear).
    fn set_output_volume(&self, volume: f32);
    /// Play a soundboard clip (Ogg/Opus, WAV, MP3, …) mixed into the output.
    fn play_clip(&self, bytes: Vec<u8>, volume: f32);

    /// Start the camera (`None` = default camera). Unsupported engines emit an error.
    fn start_video(&self, device_id: Option<String>);
    fn stop_video(&self);
    /// Start screen share / Go Live (optionally with system audio).
    fn start_screen_share(&self, with_audio: bool);
    fn stop_screen_share(&self);
    /// Choose the simulcast layer received from `user`.
    fn set_video_quality(&self, user: UserId, quality: VideoQuality);
    /// Subscribe / unsubscribe `user`'s Go Live stream.
    fn watch_stream(&self, user: UserId, watch: bool);

    /// Latest statistics snapshot.
    fn stats(&self) -> VoiceStats;
}

/// Clamp a user-supplied linear volume to the supported range.
pub fn clamp_volume(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 2.0)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_constants() {
        assert_eq!(FRAME_SAMPLES, 960);
    }

    #[test]
    fn clamp() {
        assert_eq!(clamp_volume(3.0), 2.0);
        assert_eq!(clamp_volume(-1.0), 0.0);
        assert_eq!(clamp_volume(f32::NAN), 1.0);
        assert_eq!(clamp_volume(0.5), 0.5);
    }

    #[test]
    fn engine_events_roundtrip_as_json() {
        let user = UserId(uuid::Uuid::from_u128(7));
        let events = vec![
            EngineEvent::Signal(VoiceSignal::Offer { sdp: "v=0".into() }),
            EngineEvent::ConnectionState(ConnectionState::Connected),
            EngineEvent::LocalSpeaking(true),
            EngineEvent::Speaking(vec![user]),
            EngineEvent::RemoteTrackAdded {
                user_id: user,
                kind: TrackKind::Audio,
            },
            EngineEvent::RemoteTrackRemoved {
                user_id: user,
                kind: TrackKind::Video,
            },
            EngineEvent::LocalTrackStarted(TrackKind::ScreenVideo),
            EngineEvent::LocalTrackStopped(TrackKind::Video),
            EngineEvent::Devices(vec![DeviceInfo {
                id: "hw:0".into(),
                label: "Mic".into(),
                kind: DeviceKind::AudioInput,
                is_default: true,
            }]),
            EngineEvent::StreamViewers {
                user_id: user,
                count: 3,
            },
            EngineEvent::Error("boom".into()),
        ];
        for e in events {
            let json = serde_json::to_string(&e).unwrap();
            let back: EngineEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(back, e, "{json}");
        }
        let json =
            serde_json::to_value(EngineEvent::ConnectionState(ConnectionState::Failed)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"type": "connection_state", "data": "failed"})
        );
    }

    #[test]
    fn join_options_roundtrip_as_json() {
        let opts = JoinOptions {
            channel_id: ChannelId(uuid::Uuid::from_u128(1)),
            user_id: UserId(uuid::Uuid::from_u128(2)),
            ice_servers: vec![IceServer {
                urls: vec!["stun:example.org".into()],
                username: None,
                credential: None,
            }],
            bitrate: 64_000,
        };
        let json = serde_json::to_string(&opts).unwrap();
        assert_eq!(serde_json::from_str::<JoinOptions>(&json).unwrap(), opts);
    }

    #[test]
    fn settings_roundtrip_with_defaults() {
        let s: AudioSettings = serde_json::from_str(r#"{"input_mode":"push_to_talk"}"#).unwrap();
        assert_eq!(s.input_mode, InputMode::PushToTalk);
        assert!(s.noise_suppression);
        assert_eq!(s.vad_threshold_db, vad::DEFAULT_THRESHOLD_DB);
    }
}
