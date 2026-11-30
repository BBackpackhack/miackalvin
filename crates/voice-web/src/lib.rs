//! Browser / webview voice + video engine for Miackalvin (wasm, `web-sys`).
//!
//! Used by the web app and the Tauri desktop shell (WebView2 / WKWebView /
//! WebKitGTK with WebRTC enabled). Implements
//! [`miackalvin_voice_api::VoiceEngine`] on top of `RTCPeerConnection` and
//! WebAudio:
//!
//! - microphone via `getUserMedia` with `echoCancellation`,
//!   `noiseSuppression` and `autoGainControl` constraints; gating (mute,
//!   push-to-talk, voice activity from an `AnalyserNode` on a cloned track)
//!   flips `track.enabled`;
//! - remote audio: per-user `GainNode` volume → master gain (deafen = 0) →
//!   speakers; soundboard clips via `decodeAudioData` into the same master;
//! - camera with three simulcast layers (`l`/`m`/`h`), screen share via
//!   `getDisplayMedia` (+ optional system audio); renegotiation with the
//!   SFU's `ServerOffer`s;
//! - remote `MediaStream`s per `(user, TrackKind)` for `<video>`/`<audio>`
//!   elements: [`WebVoiceEngine::remote_stream`], local previews via
//!   [`WebVoiceEngine::local_stream`].
//!
//! Pure negotiation / media-policy logic lives in [`negotiation`] and
//! [`media`] (unit tested natively). Browser behaviour is not tested here.
#![forbid(unsafe_code)]

mod engine;
pub mod media;
pub mod negotiation;

pub use miackalvin_voice_api as api;

use engine::{Op, Shared, State};
use miackalvin_voice_api::{
    AudioSettings, Capabilities, EngineEvent, EngineEvents, InputMode, JoinOptions, TrackKind,
    UserId, VideoQuality, VoiceEngine, VoiceSignal, VoiceStats,
};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen_futures::spawn_local;

pub use web_sys::MediaStream;

/// The browser engine. Cheap to clone (shared state).
#[derive(Clone)]
pub struct WebVoiceEngine {
    shared: Shared,
    events: Rc<RefCell<Option<EngineEvents>>>,
}

impl Default for WebVoiceEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WebVoiceEngine {
    pub fn new() -> Self {
        let (tx, rx) = miackalvin_voice_api::event_channel();
        Self {
            shared: Rc::new(RefCell::new(State::new(tx))),
            events: Rc::new(RefCell::new(Some(rx))),
        }
    }

    fn emit(&self, e: EngineEvent) {
        self.shared.borrow().emit(e);
    }

    /// The remote stream for `user`'s `kind` track (attach to `<video>`
    /// `srcObject`; audio is already played through WebAudio — don't attach
    /// audio streams to unmuted elements or they play twice).
    pub fn remote_stream(&self, user: UserId, kind: TrackKind) -> Option<MediaStream> {
        engine::remote_stream(&self.shared, user, kind)
    }

    /// Local preview stream (camera / screen / microphone).
    pub fn local_stream(&self, kind: TrackKind) -> Option<MediaStream> {
        engine::local_stream(&self.shared, kind)
    }

    /// Resume the `AudioContext` (call from a user gesture if the browser
    /// blocked autoplay).
    pub fn resume_audio(&self) {
        engine::resume_audio(&self.shared);
    }

    pub fn is_joined(&self) -> bool {
        self.shared.borrow().session.is_some()
    }
}

impl VoiceEngine for WebVoiceEngine {
    fn take_events(&self) -> Option<EngineEvents> {
        self.events.borrow_mut().take()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            audio: true,
            video: true,
            screen_share: true,
            noise_suppression: true,
            echo_cancellation: true,
            output_device_selection: true,
        }
    }

    fn join(&self, opts: JoinOptions) {
        self.leave();
        let generation = {
            let mut st = self.shared.borrow_mut();
            st.generation += 1;
            st.vad.reset();
            st.generation
        };
        match engine::create_session(&self.shared, &opts, generation) {
            Ok(rx) => {
                self.shared.borrow().queue(Op::Start);
                spawn_local(engine::worker(self.shared.clone(), rx, generation));
            }
            Err(e) => {
                self.emit(EngineEvent::Error(format!(
                    "voice connection: {}",
                    engine::js_err(e)
                )));
                self.emit(EngineEvent::ConnectionState(
                    miackalvin_voice_api::ConnectionState::Failed,
                ));
            }
        }
    }

    fn leave(&self) {
        self.shared.borrow_mut().close_session();
    }

    fn handle_signal(&self, signal: VoiceSignal) {
        self.shared.borrow().queue(Op::Signal(signal));
    }

    fn set_mute(&self, muted: bool) {
        let mut st = self.shared.borrow_mut();
        st.gate.muted = muted;
        st.apply_gate_now();
    }

    fn set_deaf(&self, deafened: bool) {
        let mut st = self.shared.borrow_mut();
        st.gate.deafened = deafened;
        st.apply_master_gain();
        st.apply_gate_now();
    }

    fn set_input_mode(&self, mode: InputMode) {
        let mut st = self.shared.borrow_mut();
        st.gate.mode = mode;
        st.settings.input_mode = mode;
        st.apply_gate_now();
    }

    fn set_ptt(&self, active: bool) {
        let mut st = self.shared.borrow_mut();
        st.gate.ptt_active = active;
        st.apply_gate_now();
    }

    fn set_vad_threshold(&self, threshold_db: f32) {
        let mut st = self.shared.borrow_mut();
        st.vad.set_threshold_db(threshold_db);
        st.settings.vad_threshold_db = st.vad.threshold_db();
    }

    fn set_noise_suppression(&self, enabled: bool) {
        let mut st = self.shared.borrow_mut();
        if st.settings.noise_suppression != enabled {
            st.settings.noise_suppression = enabled;
            st.queue(Op::ReplaceMic);
        }
    }

    fn apply_settings(&self, settings: &AudioSettings) {
        let mut st = self.shared.borrow_mut();
        let mic_changed = st.settings.echo_cancellation != settings.echo_cancellation
            || st.settings.noise_suppression != settings.noise_suppression
            || st.settings.auto_gain_control != settings.auto_gain_control
            || st.settings.input_device != settings.input_device;
        let output_changed = st.settings.output_device != settings.output_device;
        st.settings = settings.clone();
        st.gate.mode = settings.input_mode;
        st.vad.set_threshold_db(settings.vad_threshold_db);
        st.apply_master_gain();
        st.apply_gate_now();
        if mic_changed {
            st.queue(Op::ReplaceMic);
        }
        drop(st);
        if output_changed {
            engine::set_sink(&self.shared, settings.output_device.clone());
        }
    }

    fn set_input_device(&self, device_id: Option<String>) {
        let mut st = self.shared.borrow_mut();
        st.settings.input_device = device_id;
        st.queue(Op::ReplaceMic);
    }

    fn set_output_device(&self, device_id: Option<String>) {
        self.shared.borrow_mut().settings.output_device = device_id.clone();
        engine::set_sink(&self.shared, device_id);
    }

    fn refresh_devices(&self) {
        spawn_local(engine::enumerate_devices(self.shared.clone()));
    }

    fn set_user_volume(&self, user: UserId, volume: f32) {
        self.shared.borrow_mut().set_user_volume(user, volume);
    }

    fn set_output_volume(&self, volume: f32) {
        let mut st = self.shared.borrow_mut();
        st.settings.output_volume = volume;
        st.apply_master_gain();
    }

    fn play_clip(&self, bytes: Vec<u8>, volume: f32) {
        spawn_local(engine::play_clip(self.shared.clone(), bytes, volume));
    }

    fn start_video(&self, device_id: Option<String>) {
        self.shared.borrow().queue(Op::StartVideo(device_id));
    }

    fn stop_video(&self) {
        self.shared.borrow().queue(Op::StopVideo);
    }

    fn start_screen_share(&self, with_audio: bool) {
        self.shared.borrow().queue(Op::StartScreen(with_audio));
    }

    fn stop_screen_share(&self) {
        self.shared.borrow().queue(Op::StopScreen);
    }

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
        self.shared.borrow().stats.clone()
    }
}
