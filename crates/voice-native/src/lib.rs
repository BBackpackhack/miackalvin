//! Native (non-browser) voice engine for Miackalvin.
//!
//! - WebRTC via [`str0m`] ([`peer::Peer`]), talking to the Miackalvin SFU.
//! - Opus encode/decode (libopus), 48 kHz mono, 20 ms frames.
//! - `nnnoiseless` noise suppression, energy VAD with hangover, push-to-talk.
//! - Per-user volume, jitter buffer with packet-loss concealment, and a
//!   mixer for remote audio plus soundboard clips (Ogg/Opus, WAV, MP3, FLAC,
//!   Ogg/Vorbis).
//! - Pluggable audio I/O ([`audio::AudioBackend`]): `cpal` devices (feature
//!   `cpal`, default) or [`audio::MemoryAudio`] for tests and bots.
//!
//! Video: there is no camera capture or video codec here. With
//! [`NativeConfig::publish_video`] the engine publishes a VP8 track fed with
//! *already encoded* frames ([`NativeEngine::push_video_frame`]) and hands
//! received encoded frames out through [`NativeEngine::take_video_frames`]
//! (bots, recorders, tests).
//!
//! Our code is `forbid(unsafe_code)`; `unsafe` lives only in the libopus /
//! cpal bindings we depend on.
#![forbid(unsafe_code)]

pub mod audio;
pub mod clips;
#[cfg(feature = "cpal")]
pub mod cpal_backend;
pub mod jitter;
pub mod mic_test;
pub mod peer;
mod worker;

pub use audio::{AudioBackend, AudioSink, AudioSource, MemoryAudio, NullAudio};
pub use miackalvin_voice_api as api;
pub use mic_test::{MicTest, MicTestOptions};

use miackalvin_voice_api::{
    AudioSettings, Capabilities, EngineEvent, EngineEventSender, EngineEvents, InputMode,
    JoinOptions, TrackKind, UserId, VideoQuality, VoiceEngine, VoiceSignal, VoiceStats,
};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use worker::{Cmd, Worker};

/// Engine configuration.
#[derive(Clone, Debug)]
pub struct NativeConfig {
    /// Local UDP bind address for media.
    pub bind: SocketAddr,
    /// Initial audio settings.
    pub settings: AudioSettings,
    /// Publish a VP8 track fed by [`NativeEngine::push_video_frame`].
    pub publish_video: bool,
}

impl Default for NativeConfig {
    fn default() -> Self {
        Self {
            bind: (Ipv4Addr::UNSPECIFIED, 0).into(),
            settings: AudioSettings::default(),
            publish_video: false,
        }
    }
}

/// An encoded video frame received from the SFU.
#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub user_id: UserId,
    pub kind: TrackKind,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

/// The native engine. All methods are non-blocking; work happens on a
/// dedicated thread that stops when the engine is dropped.
pub struct NativeEngine {
    tx: Mutex<mpsc::Sender<Cmd>>,
    events_tx: EngineEventSender,
    events: Mutex<Option<EngineEvents>>,
    video: Mutex<Option<mpsc::Receiver<VideoFrame>>>,
    stats: Arc<Mutex<VoiceStats>>,
}

impl NativeEngine {
    pub fn new(config: NativeConfig, backend: Arc<dyn AudioBackend>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (events_tx, events) = miackalvin_voice_api::event_channel();
        let (video_tx, video_rx) = mpsc::channel();
        let stats = Arc::new(Mutex::new(VoiceStats::default()));
        let worker = Worker::new(
            rx,
            events_tx.clone(),
            stats.clone(),
            video_tx,
            backend,
            config,
        );
        std::thread::Builder::new()
            .name("miackalvin-voice".into())
            .spawn(move || worker.run())?;
        Ok(Self {
            tx: Mutex::new(tx),
            events_tx,
            events: Mutex::new(Some(events)),
            video: Mutex::new(Some(video_rx)),
            stats,
        })
    }

    /// Engine using the default cpal audio devices.
    #[cfg(feature = "cpal")]
    pub fn with_default_devices(config: NativeConfig) -> std::io::Result<Self> {
        Self::new(config, Arc::new(cpal_backend::CpalAudio::new()))
    }

    fn send(&self, cmd: Cmd) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(cmd);
        }
    }

    fn emit(&self, e: EngineEvent) {
        let _ = self.events_tx.unbounded_send(e);
    }

    /// Queue an encoded VP8 frame for the published video track.
    pub fn push_video_frame(&self, frame: Vec<u8>) {
        self.send(Cmd::Video(frame));
    }

    /// Take the stream of received encoded video frames (once).
    pub fn take_video_frames(&self) -> Option<mpsc::Receiver<VideoFrame>> {
        self.video.lock().ok()?.take()
    }
}

impl Drop for NativeEngine {
    fn drop(&mut self) {
        self.send(Cmd::Shutdown);
    }
}

impl VoiceEngine for NativeEngine {
    fn take_events(&self) -> Option<EngineEvents> {
        self.events.lock().ok()?.take()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            audio: true,
            video: false,
            screen_share: false,
            noise_suppression: true,
            echo_cancellation: false,
            output_device_selection: true,
        }
    }

    fn join(&self, opts: JoinOptions) {
        self.send(Cmd::Join(opts));
    }

    fn leave(&self) {
        self.send(Cmd::Leave);
    }

    fn handle_signal(&self, signal: VoiceSignal) {
        self.send(Cmd::Signal(signal));
    }

    fn set_mute(&self, muted: bool) {
        self.send(Cmd::Mute(muted));
    }

    fn set_deaf(&self, deafened: bool) {
        self.send(Cmd::Deaf(deafened));
    }

    fn set_input_mode(&self, mode: InputMode) {
        self.send(Cmd::InputMode(mode));
    }

    fn set_ptt(&self, active: bool) {
        self.send(Cmd::Ptt(active));
    }

    fn set_vad_threshold(&self, threshold_db: f32) {
        self.send(Cmd::VadThreshold(threshold_db));
    }

    fn set_noise_suppression(&self, enabled: bool) {
        self.send(Cmd::NoiseSuppression(enabled));
    }

    fn apply_settings(&self, settings: &AudioSettings) {
        self.send(Cmd::Settings(settings.clone()));
    }

    fn set_input_device(&self, device_id: Option<String>) {
        self.send(Cmd::InputDevice(device_id));
    }

    fn set_output_device(&self, device_id: Option<String>) {
        self.send(Cmd::OutputDevice(device_id));
    }

    fn refresh_devices(&self) {
        self.send(Cmd::RefreshDevices);
    }

    fn set_user_volume(&self, user: UserId, volume: f32) {
        self.send(Cmd::UserVolume(user, volume));
    }

    fn set_output_volume(&self, volume: f32) {
        self.send(Cmd::OutputVolume(volume));
    }

    fn play_clip(&self, bytes: Vec<u8>, volume: f32) {
        self.send(Cmd::Clip(bytes, volume));
    }

    fn start_video(&self, _device_id: Option<String>) {
        self.emit(EngineEvent::Error(
            "camera capture is not supported by the native engine".into(),
        ));
    }

    fn stop_video(&self) {}

    fn start_screen_share(&self, _with_audio: bool) {
        self.emit(EngineEvent::Error(
            "screen share is not supported by the native engine".into(),
        ));
    }

    fn stop_screen_share(&self) {}

    fn set_video_quality(&self, user: UserId, quality: VideoQuality) {
        self.emit(EngineEvent::Signal(VoiceSignal::SetVideoQuality {
            user_id: user,
            quality,
        }));
    }

    fn watch_stream(&self, user: UserId, watch: bool) {
        self.emit(EngineEvent::Signal(VoiceSignal::WatchStream {
            user_id: user,
            watch,
        }));
    }

    fn stats(&self) -> VoiceStats {
        self.stats.lock().map(|s| s.clone()).unwrap_or_default()
    }
}
