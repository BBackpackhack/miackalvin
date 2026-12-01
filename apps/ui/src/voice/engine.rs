//! [`UiEngine`]: the media engine the UI drives — the browser's WebRTC
//! engine or the desktop shell's native engine (see
//! `logic::voice_engine::select_engine`). Both implement [`VoiceEngine`];
//! the extras the call view needs (`MediaStream`s for `<video>`, resuming
//! the `AudioContext`) are no-ops for the native engine, which plays audio
//! itself and has no video.

use super::native::DesktopNativeEngine;
use crate::logic::voice_engine::EngineKind;
use miackalvin_voice_api::{
    AudioSettings, Capabilities, EngineEvents, InputMode, JoinOptions, TrackKind, UserId,
    VideoQuality, VoiceEngine, VoiceSignal, VoiceStats,
};
use miackalvin_voice_web::{MediaStream, WebVoiceEngine};

#[derive(Clone)]
pub enum UiEngine {
    Web(WebVoiceEngine),
    Native(DesktopNativeEngine),
}

/// Call the same method on whichever engine this is.
macro_rules! each {
    ($self:ident, $e:ident => $body:expr) => {
        match $self {
            UiEngine::Web($e) => $body,
            UiEngine::Native($e) => $body,
        }
    };
}

impl UiEngine {
    pub fn new(kind: EngineKind) -> Self {
        match kind {
            EngineKind::Web => Self::Web(WebVoiceEngine::new()),
            EngineKind::Native => Self::Native(DesktopNativeEngine::new()),
        }
    }

    pub fn kind(&self) -> EngineKind {
        match self {
            Self::Web(_) => EngineKind::Web,
            Self::Native(_) => EngineKind::Native,
        }
    }

    /// A remote camera / screen stream to attach to a `<video>` (web only).
    pub fn remote_stream(&self, user: UserId, kind: TrackKind) -> Option<MediaStream> {
        match self {
            Self::Web(e) => e.remote_stream(user, kind),
            Self::Native(_) => None,
        }
    }

    /// Local camera / screen preview (web only).
    pub fn local_stream(&self, kind: TrackKind) -> Option<MediaStream> {
        match self {
            Self::Web(e) => e.local_stream(kind),
            Self::Native(_) => None,
        }
    }

    /// Resume WebAudio after a user gesture (the native engine plays itself).
    pub fn resume_audio(&self) {
        if let Self::Web(e) = self {
            e.resume_audio();
        }
    }

    pub fn is_joined(&self) -> bool {
        each!(self, e => e.is_joined())
    }
}

impl VoiceEngine for UiEngine {
    fn take_events(&self) -> Option<EngineEvents> {
        each!(self, e => e.take_events())
    }
    fn capabilities(&self) -> Capabilities {
        each!(self, e => e.capabilities())
    }
    fn join(&self, opts: JoinOptions) {
        each!(self, e => e.join(opts))
    }
    fn leave(&self) {
        each!(self, e => e.leave())
    }
    fn handle_signal(&self, signal: VoiceSignal) {
        each!(self, e => e.handle_signal(signal))
    }
    fn set_mute(&self, muted: bool) {
        each!(self, e => e.set_mute(muted))
    }
    fn set_deaf(&self, deafened: bool) {
        each!(self, e => e.set_deaf(deafened))
    }
    fn set_input_mode(&self, mode: InputMode) {
        each!(self, e => e.set_input_mode(mode))
    }
    fn set_ptt(&self, active: bool) {
        each!(self, e => e.set_ptt(active))
    }
    fn set_vad_threshold(&self, threshold_db: f32) {
        each!(self, e => e.set_vad_threshold(threshold_db))
    }
    fn set_noise_suppression(&self, enabled: bool) {
        each!(self, e => e.set_noise_suppression(enabled))
    }
    fn apply_settings(&self, settings: &AudioSettings) {
        each!(self, e => e.apply_settings(settings))
    }
    fn set_input_device(&self, device_id: Option<String>) {
        each!(self, e => e.set_input_device(device_id))
    }
    fn set_output_device(&self, device_id: Option<String>) {
        each!(self, e => e.set_output_device(device_id))
    }
    fn refresh_devices(&self) {
        each!(self, e => e.refresh_devices())
    }
    fn set_user_volume(&self, user: UserId, volume: f32) {
        each!(self, e => e.set_user_volume(user, volume))
    }
    fn set_output_volume(&self, volume: f32) {
        each!(self, e => e.set_output_volume(volume))
    }
    fn play_clip(&self, bytes: Vec<u8>, volume: f32) {
        each!(self, e => e.play_clip(bytes, volume))
    }
    fn start_video(&self, device_id: Option<String>) {
        each!(self, e => e.start_video(device_id))
    }
    fn stop_video(&self) {
        each!(self, e => e.stop_video())
    }
    fn start_screen_share(&self, with_audio: bool) {
        each!(self, e => e.start_screen_share(with_audio))
    }
    fn stop_screen_share(&self) {
        each!(self, e => e.stop_screen_share())
    }
    fn set_video_quality(&self, user: UserId, quality: VideoQuality) {
        each!(self, e => e.set_video_quality(user, quality))
    }
    fn watch_stream(&self, user: UserId, watch: bool) {
        each!(self, e => e.watch_stream(user, watch))
    }
    fn stats(&self) -> VoiceStats {
        each!(self, e => e.stats())
    }
}
