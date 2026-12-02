//! [`DesktopNativeEngine`]: the desktop shell's native voice engine
//! (`apps/desktop/src/voice.rs`, `miackalvin-voice-native`) behind the
//! [`VoiceEngine`] interface.
//!
//! Every trait method becomes a `voice_*` command (fire-and-forget, sent in
//! call order; a rejected call surfaces as an [`EngineEvent::Error`]). The
//! shell's `voice-event`s are the serde form of [`EngineEvent`] and feed the
//! same event stream the browser engine produces, so `VoiceCtl` drives both
//! identically: signals still go through the UI's gateway connection.
//!
//! Audio only: no camera / screen share, and received video can't be shown
//! ([`NATIVE_CAPABILITIES`]). Statistics are fetched in the background and
//! [`VoiceEngine::stats`] returns the latest snapshot.

use crate::platform;
use base64::Engine as _;
use miackalvin_voice_api::{
    AudioSettings, Capabilities, EngineEvent, EngineEventSender, EngineEvents, InputMode,
    JoinOptions, UserId, VideoQuality, VoiceEngine, VoiceSignal, VoiceStats, clamp_volume,
};
use serde::Deserialize;
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// Shell event carrying one serialized [`EngineEvent`].
pub const VOICE_EVENT: &str = "voice-event";
/// The shell rejects bigger clips.
pub const MAX_CLIP_BYTES: usize = 1024 * 1024;

/// What the native engine does (until the shell says otherwise).
pub const NATIVE_CAPABILITIES: Capabilities = Capabilities {
    audio: true,
    video: false,
    screen_share: false,
    noise_suppression: true,
    echo_cancellation: false,
    output_device_selection: true,
};

/// Which audio I/O the shell's engine uses (`voice_capabilities`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct NativeAudio {
    /// "device" | "silent"
    pub input: String,
    pub output: String,
    /// Set when there is no microphone and/or no speaker.
    pub warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct NativeInfo {
    pub capabilities: Capabilities,
    pub audio: NativeAudio,
}

struct Inner {
    tx: EngineEventSender,
    events: RefCell<Option<EngineEvents>>,
    joined: Cell<bool>,
    caps: Cell<Capabilities>,
    stats: RefCell<VoiceStats>,
    stats_pending: Cell<bool>,
}

impl Inner {
    fn emit(&self, e: EngineEvent) {
        let _ = self.tx.unbounded_send(e);
    }
}

/// Cheap to clone (shared state). Dropping the last clone ends its event
/// stream; the shell's engine keeps running (idle) in the background.
#[derive(Clone)]
pub struct DesktopNativeEngine(Rc<Inner>);

impl Default for DesktopNativeEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopNativeEngine {
    pub fn new() -> Self {
        let (tx, rx) = miackalvin_voice_api::event_channel();
        let inner = Rc::new(Inner {
            tx,
            events: RefCell::new(Some(rx)),
            joined: Cell::new(false),
            caps: Cell::new(NATIVE_CAPABILITIES),
            stats: RefCell::new(VoiceStats::default()),
            stats_pending: Cell::new(false),
        });
        // A replaced engine (setting changed) stops receiving: weak handle.
        let weak = Rc::downgrade(&inner);
        platform::on_desktop_event(VOICE_EVENT, move |payload| {
            let Some(inner) = weak.upgrade() else { return };
            match serde_json::from_value::<EngineEvent>(payload) {
                Ok(ev) => inner.emit(ev),
                Err(e) => leptos::logging::warn!("unreadable voice event: {e}"),
            }
        });
        Self(inner)
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    fn emit(&self, e: EngineEvent) {
        self.0.emit(e);
    }

    /// Send a command; a failure becomes an engine error.
    fn call(&self, cmd: &'static str, args: serde_json::Value) {
        let weak = self.weak();
        platform::desktop_invoke(cmd, args, move |res| {
            if let (Err(e), Some(inner)) = (res, weak.upgrade()) {
                inner.emit(EngineEvent::Error(format!("voice engine ({cmd}): {e}")));
            }
        });
    }

    /// Ask the shell what the engine supports and which audio devices it
    /// uses (with a warning when there's no microphone / speaker).
    pub fn load_info(&self, done: impl FnOnce(NativeInfo) + 'static) {
        let weak = self.weak();
        platform::desktop_invoke("voice_capabilities", json!({}), move |res| {
            let Some(inner) = weak.upgrade() else { return };
            let info = res
                .and_then(|v| serde_json::from_value::<NativeInfo>(v).map_err(|e| e.to_string()));
            match info {
                Ok(info) => {
                    inner.caps.set(info.capabilities);
                    done(info);
                }
                Err(e) => inner.emit(EngineEvent::Error(format!("voice engine: {e}"))),
            }
        });
    }

    pub fn is_joined(&self) -> bool {
        self.0.joined.get()
    }

    fn refresh_stats(&self) {
        if self.0.stats_pending.replace(true) {
            return;
        }
        let weak = self.weak();
        platform::desktop_invoke("voice_stats", json!({}), move |res| {
            let Some(inner) = weak.upgrade() else { return };
            inner.stats_pending.set(false);
            if let Ok(s) =
                res.and_then(|v| serde_json::from_value::<VoiceStats>(v).map_err(|e| e.to_string()))
                && inner.joined.get()
            {
                *inner.stats.borrow_mut() = s;
            }
        });
    }
}

impl VoiceEngine for DesktopNativeEngine {
    fn take_events(&self) -> Option<EngineEvents> {
        self.0.events.borrow_mut().take()
    }

    fn capabilities(&self) -> Capabilities {
        self.0.caps.get()
    }

    fn join(&self, opts: JoinOptions) {
        self.0.joined.set(true);
        *self.0.stats.borrow_mut() = VoiceStats::default();
        self.call("voice_join", json!({ "opts": opts }));
    }

    fn leave(&self) {
        self.0.joined.set(false);
        *self.0.stats.borrow_mut() = VoiceStats::default();
        self.call("voice_leave", json!({}));
    }

    fn handle_signal(&self, signal: VoiceSignal) {
        self.call("voice_signal", json!({ "signal": signal }));
    }

    fn set_mute(&self, muted: bool) {
        self.call("voice_set_mute", json!({ "muted": muted }));
    }

    fn set_deaf(&self, deafened: bool) {
        self.call("voice_set_deaf", json!({ "deafened": deafened }));
    }

    fn set_input_mode(&self, mode: InputMode) {
        self.call("voice_set_input_mode", json!({ "mode": mode }));
    }

    fn set_ptt(&self, active: bool) {
        self.call("voice_set_ptt", json!({ "active": active }));
    }

    fn set_vad_threshold(&self, threshold_db: f32) {
        self.call(
            "voice_set_vad_threshold",
            json!({ "threshold_db": threshold_db }),
        );
    }

    fn set_noise_suppression(&self, enabled: bool) {
        self.call("voice_set_noise_suppression", json!({ "enabled": enabled }));
    }

    fn apply_settings(&self, settings: &AudioSettings) {
        self.call("voice_apply_settings", json!({ "settings": settings }));
    }

    fn set_input_device(&self, device_id: Option<String>) {
        self.call("voice_set_input_device", json!({ "device_id": device_id }));
    }

    fn set_output_device(&self, device_id: Option<String>) {
        self.call("voice_set_output_device", json!({ "device_id": device_id }));
    }

    fn refresh_devices(&self) {
        self.call("voice_refresh_devices", json!({}));
    }

    fn set_user_volume(&self, user: UserId, volume: f32) {
        self.call(
            "voice_set_user_volume",
            json!({ "user_id": user, "volume": clamp_volume(volume) }),
        );
    }

    fn set_output_volume(&self, volume: f32) {
        self.call(
            "voice_set_output_volume",
            json!({ "volume": clamp_volume(volume) }),
        );
    }

    fn play_clip(&self, bytes: Vec<u8>, volume: f32) {
        if bytes.is_empty() || bytes.len() > MAX_CLIP_BYTES {
            self.emit(EngineEvent::Error(
                "soundboard clip: too large to play (1 MiB at most)".into(),
            ));
            return;
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        self.call(
            "voice_play_clip",
            json!({ "bytes": b64, "volume": clamp_volume(volume) }),
        );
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
        if self.0.joined.get() {
            self.refresh_stats();
        }
        self.0.stats.borrow().clone()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn drain(e: &mut EngineEvents) -> Vec<EngineEvent> {
        let mut out = vec![];
        while let Ok(ev) = e.try_recv() {
            out.push(ev);
        }
        out
    }

    #[test]
    fn audio_only_capabilities_and_joined_state() {
        let e = DesktopNativeEngine::new();
        let caps = e.capabilities();
        assert!(caps.audio && !caps.video && !caps.screen_share);
        assert!(!e.is_joined());
        // Outside the shell every call fails — as an engine error, never a panic.
        let mut events = e.take_events().unwrap();
        assert!(e.take_events().is_none());
        e.join(JoinOptions {
            channel_id: Default::default(),
            user_id: Default::default(),
            ice_servers: vec![],
            bitrate: 64_000,
        });
        assert!(e.is_joined());
        assert_eq!(e.stats(), VoiceStats::default());
        e.leave();
        assert!(!e.is_joined());
        let errs = drain(&mut events);
        assert!(
            errs.iter()
                .any(|ev| matches!(ev, EngineEvent::Error(m) if m.contains("voice_join"))),
            "{errs:?}"
        );
    }

    #[test]
    fn video_requests_are_refused_and_oversized_clips_never_sent() {
        let e = DesktopNativeEngine::new();
        let mut events = e.take_events().unwrap();
        e.start_video(None);
        e.start_screen_share(true);
        e.play_clip(vec![0; MAX_CLIP_BYTES + 1], 1.0);
        let errs = drain(&mut events);
        assert_eq!(errs.len(), 3, "{errs:?}");
        assert!(matches!(&errs[2], EngineEvent::Error(m) if m.contains("too large")));
    }

    #[test]
    fn native_info_parses_the_shell_answer() {
        let v = json!({
            "capabilities": {
                "audio": true, "video": false, "screen_share": false, "noise_suppression": true,
                "echo_cancellation": false, "output_device_selection": true
            },
            "audio": { "input": "silent", "output": "silent", "warning": "No microphone" }
        });
        let info: NativeInfo = serde_json::from_value(v).unwrap();
        assert_eq!(info.capabilities, NATIVE_CAPABILITIES);
        assert_eq!(info.audio.warning.as_deref(), Some("No microphone"));
        // `voice_stats` = VoiceStats + shell extras.
        let s: VoiceStats = serde_json::from_value(json!({
            "state": "connected", "packets_sent": 5, "packets_received": 7, "bytes_sent": 1,
            "bytes_received": 2, "packets_lost": 0, "rtt_ms": null, "input_level_db": -20.0,
            "transmitting": true, "remote_tracks": 1, "output": { "frames": 3 }, "clips": 0
        }))
        .unwrap();
        assert_eq!(s.packets_received, 7);
    }
}

// ── microphone test (Voice & Video settings) ──────────────────────────────

/// Shell event carrying the native mic-test level (dBFS).
pub const MIC_LEVEL_EVENT: &str = "voice-mic-level";

thread_local! {
    static MIC_LEVEL: std::cell::Cell<f32> = const { std::cell::Cell::new(-100.0) };
    static MIC_LISTENING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// "Let's check" through the desktop shell's native audio path, so the meter
/// and loopback reflect what a native-engine call actually sends. Same shape
/// as the web `MicMonitor`; dropping it stops the test.
pub struct NativeMicMonitor {
    prefs: crate::logic::voice_settings::VoicePrefs,
}

impl NativeMicMonitor {
    fn args(p: &crate::logic::voice_settings::VoicePrefs, volume: f32) -> serde_json::Value {
        serde_json::json!({
            "input_device": p.input_device,
            "output_device": p.output_device,
            "loopback": true,
            "noise_suppression": p.noise_suppression,
            "output_volume": volume,
        })
    }

    pub async fn start(p: &crate::logic::voice_settings::VoicePrefs) -> Result<Self, String> {
        if !MIC_LISTENING.with(|l| l.replace(true)) {
            platform::on_desktop_event(MIC_LEVEL_EVENT, |v| {
                if let Some(db) = v.as_f64() {
                    MIC_LEVEL.with(|l| l.set(db as f32));
                }
            });
        }
        MIC_LEVEL.with(|l| l.set(-100.0));
        let (tx, rx) = futures::channel::oneshot::channel();
        platform::desktop_invoke(
            "voice_mic_test_start",
            Self::args(p, p.output_volume),
            move |r| {
                let _ = tx.send(r);
            },
        );
        rx.await.map_err(|_| "cancelled".to_string())??;
        Ok(Self { prefs: p.clone() })
    }

    pub fn level_db(&self) -> f32 {
        MIC_LEVEL.with(|l| l.get())
    }

    /// Loopback volume: restarts the native test with the new gain.
    pub fn set_loopback(&self, volume: f32) {
        let v = if volume.is_finite() {
            volume.clamp(0.0, 2.0)
        } else {
            1.0
        };
        platform::desktop_invoke("voice_mic_test_start", Self::args(&self.prefs, v), |_| {});
    }
}

impl Drop for NativeMicMonitor {
    fn drop(&mut self) {
        platform::desktop_invoke("voice_mic_test_stop", serde_json::json!({}), |_| {});
    }
}
