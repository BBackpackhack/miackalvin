//! Native voice engine hosted by the shell.
//!
//! Some WebKitGTK builds have no WebRTC (Arch's `webkit2gtk-4.1` 2.54 is built
//! without `ENABLE_WEB_RTC`): `RTCPeerConnection` doesn't exist, so the
//! browser engine (`miackalvin-voice-web`) can't connect. The shell then runs
//! `miackalvin-voice-native` — str0m WebRTC, cpal audio, Opus, RNNoise, VAD /
//! push-to-talk, soundboard mixing — and the UI drives it over IPC
//! (`DesktopNativeEngine` in `apps/ui/src/voice/native.rs`). Users can also
//! pick it on purpose (Voice & Video → "Use native audio engine").
//!
//! * The `voice_*` commands mirror the [`VoiceEngine`] trait. Every argument
//!   is validated here (sizes, volume / threshold ranges, device ids) — the
//!   webview is not trusted to stay within the engine's assumptions.
//! * Every [`EngineEvent`] goes to the main window as a [`VOICE_EVENT`]
//!   (`{"type": …, "data": …}`, the serde form of `EngineEvent`). Signals
//!   among them are relayed to the gateway by the UI, as with the browser
//!   engine; the shell never talks to the server itself.
//!
//! The engine runs on its own thread (the `NativeEngine` worker); commands
//! only enqueue work, so they run synchronously (on the main thread, in the
//! order the UI sent them). The only blocking operation, probing audio
//! devices, happens on the engine thread or — for `voice_capabilities` — on
//! the blocking pool.
//!
//! Audio I/O ([`HostBackend`]): cpal devices. When cpal finds no microphone
//! and/or no speaker (headless machine, container, broken sound server) that
//! side runs silent instead and `voice_capabilities` carries a warning the UI
//! shows. A device id unknown to this machine (preferences are synced, and
//! the browser engine uses different ids) falls back to the system default.
//! Output is metered (frames, loud frames, level) for `voice_stats`.

use base64::Engine as _;
use futures_util::StreamExt;
use miackalvin_voice_api::vad::{SILENCE_DB, rms_db};
use miackalvin_voice_api::{
    AudioSettings, Capabilities, DeviceInfo, DeviceKind, InputMode, JoinOptions, UserId,
    VoiceEngine, VoiceSignal, VoiceStats,
};
use miackalvin_voice_native::audio::AudioError;
use miackalvin_voice_native::{
    AudioBackend, AudioSink, AudioSource, NativeConfig, NativeEngine, NullAudio,
};
use serde::Serialize;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Runtime, State};

/// Tauri event carrying one serialized [`EngineEvent`].
pub const VOICE_EVENT: &str = "voice-event";
/// Microphone-test level (dBFS, `f32`) for the Voice & Video settings meter.
pub const MIC_LEVEL_EVENT: &str = "voice-mic-level";
/// Only the main window drives voice.
const MAIN: &str = "main";

/// Soundboard clips (and chimes) handed to `voice_play_clip`.
pub const MAX_CLIP_BYTES: usize = 1024 * 1024;
pub const MAX_DEVICE_ID: usize = 512;
/// One SDP (offer / answer); the gateway's frame limit is 256 KiB.
pub const MAX_SDP: usize = 128 * 1024;
const MAX_CANDIDATE: usize = 2048;
const MAX_MID: usize = 64;
const MAX_LIST: usize = 1024;
const MAX_ICE_SERVERS: usize = 16;
const MAX_ICE_URLS: usize = 16;
const MAX_ICE_FIELD: usize = 1024;
/// Linear gains (volumes) accepted from the UI: 0 = silent, 1 = unchanged.
pub const MAX_GAIN: f32 = 2.0;
/// VAD thresholds in dBFS.
pub const MIN_THRESHOLD_DB: f32 = -100.0;
pub const MAX_THRESHOLD_DB: f32 = 0.0;
/// A played frame louder than this counts as "audible" in [`OutputStats`].
const LOUD_DB: f32 = -40.0;

const NO_DEVICES: &str = "No microphone or speakers were found, so voice runs silently: \
    others can't hear you and you won't hear them. Connect an audio device and rejoin the call.";
const NO_MIC: &str = "No microphone was found, so others can't hear you. \
    Connect one and rejoin the call.";
const NO_SPEAKERS: &str = "No speakers or headphones were found, so you won't hear the call. \
    Connect some and rejoin the call.";

// ── validation (pure) ──────────────────────────────────────────────────────

pub fn check_gain(what: &str, v: f32) -> Result<f32, String> {
    if v.is_finite() && (0.0..=MAX_GAIN).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{what} must be between 0 and {MAX_GAIN}"))
    }
}

pub fn check_threshold(db: f32) -> Result<f32, String> {
    if db.is_finite() && (MIN_THRESHOLD_DB..=MAX_THRESHOLD_DB).contains(&db) {
        Ok(db)
    } else {
        Err(format!(
            "threshold must be between {MIN_THRESHOLD_DB} and {MAX_THRESHOLD_DB} dB"
        ))
    }
}

/// `None` / "" = system default.
pub fn check_device(id: Option<String>) -> Result<Option<String>, String> {
    match id {
        None => Ok(None),
        Some(s) if s.is_empty() => Ok(None),
        Some(s) if s.len() > MAX_DEVICE_ID => Err("device id too long".into()),
        Some(s) if s.chars().any(char::is_control) => Err("invalid device id".into()),
        Some(s) => Ok(Some(s)),
    }
}

pub fn check_settings(mut s: AudioSettings) -> Result<AudioSettings, String> {
    s.vad_threshold_db = check_threshold(s.vad_threshold_db)?;
    s.input_volume = check_gain("input volume", s.input_volume)?;
    s.output_volume = check_gain("output volume", s.output_volume)?;
    s.soundboard_volume = check_gain("soundboard volume", s.soundboard_volume)?;
    s.input_device = check_device(s.input_device)?;
    s.output_device = check_device(s.output_device)?;
    Ok(s)
}

fn bounded(what: &str, s: &str, max: usize) -> Result<(), String> {
    if s.len() > max {
        Err(format!("{what} too large"))
    } else {
        Ok(())
    }
}

pub fn check_join(o: &JoinOptions) -> Result<(), String> {
    if !(6_000..=510_000).contains(&o.bitrate) {
        return Err("bitrate out of range".into());
    }
    if o.ice_servers.len() > MAX_ICE_SERVERS {
        return Err("too many ICE servers".into());
    }
    for s in &o.ice_servers {
        if s.urls.is_empty() || s.urls.len() > MAX_ICE_URLS {
            return Err("invalid ICE server".into());
        }
        for u in &s.urls {
            bounded("ICE url", u, MAX_ICE_FIELD)?;
            let scheme = u.split(':').next().unwrap_or_default();
            if !matches!(scheme, "stun" | "stuns" | "turn" | "turns") {
                return Err("ICE urls must be stun: / turn: urls".into());
            }
        }
        for f in [&s.username, &s.credential].into_iter().flatten() {
            bounded("ICE credential", f, MAX_ICE_FIELD)?;
        }
    }
    Ok(())
}

pub fn check_signal(s: &VoiceSignal) -> Result<(), String> {
    match s {
        VoiceSignal::Offer { sdp }
        | VoiceSignal::Answer { sdp }
        | VoiceSignal::ServerOffer { sdp }
        | VoiceSignal::ClientAnswer { sdp } => bounded("sdp", sdp, MAX_SDP),
        VoiceSignal::Candidate { candidate, sdp_mid } => {
            bounded("candidate", candidate, MAX_CANDIDATE)?;
            sdp_mid
                .as_deref()
                .map_or(Ok(()), |m| bounded("mid", m, MAX_MID))
        }
        VoiceSignal::TrackMap { tracks } => {
            if tracks.len() > MAX_LIST {
                return Err("track map too large".into());
            }
            tracks
                .iter()
                .try_for_each(|t| bounded("mid", &t.mid, MAX_MID))
        }
        VoiceSignal::Speaking { users } if users.len() > MAX_LIST => {
            Err("speaking list too large".into())
        }
        _ => Ok(()),
    }
}

/// Decode a base64 clip and enforce [`MAX_CLIP_BYTES`] (checked before
/// decoding, so an oversized string never gets allocated twice).
pub fn decode_clip(b64: &str) -> Result<Vec<u8>, String> {
    if b64.len() > MAX_CLIP_BYTES.div_ceil(3) * 4 {
        return Err("clip too large".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| "clip is not valid base64".to_string())?;
    if bytes.is_empty() {
        return Err("empty clip".into());
    }
    if bytes.len() > MAX_CLIP_BYTES {
        return Err("clip too large".into());
    }
    Ok(bytes)
}

// ── audio I/O ──────────────────────────────────────────────────────────────

/// Where one direction of audio goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Io {
    /// A real device (cpal).
    Device,
    /// No device: silence in / discarded out.
    Silent,
}

/// Which audio I/O the engine uses, and what to tell the user about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AudioStatus {
    pub input: Io,
    pub output: Io,
    pub warning: Option<String>,
}

/// Pick devices or silence for each direction from what cpal reports.
pub fn select_io(devices: &[DeviceInfo]) -> AudioStatus {
    let has = |k: DeviceKind| devices.iter().any(|d| d.kind == k);
    let (mic, speaker) = (has(DeviceKind::AudioInput), has(DeviceKind::AudioOutput));
    let io = |present: bool| if present { Io::Device } else { Io::Silent };
    let warning = match (mic, speaker) {
        (true, true) => None,
        (false, false) => Some(NO_DEVICES),
        (false, true) => Some(NO_MIC),
        (true, false) => Some(NO_SPEAKERS),
    };
    AudioStatus {
        input: io(mic),
        output: io(speaker),
        warning: warning.map(str::to_string),
    }
}

/// Open `device`, falling back to the system default when this machine
/// doesn't know the id (synced preferences, ids from the browser engine).
fn open_or_default<T>(
    device: Option<&str>,
    open: impl Fn(Option<&str>) -> Result<T, AudioError>,
) -> Result<T, AudioError> {
    match open(device) {
        Err(AudioError::NoDevice(_)) if device.is_some() => {
            log::info!("audio device {device:?} not found; using the default device");
            open(None)
        }
        r => r,
    }
}

/// Output level meter (lock-free; written by the engine thread).
#[derive(Debug)]
pub struct Meter {
    frames: AtomicU64,
    loud_frames: AtomicU64,
    /// Last frame's level in centi-dB.
    level: AtomicI32,
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            frames: AtomicU64::new(0),
            loud_frames: AtomicU64::new(0),
            level: AtomicI32::new((SILENCE_DB * 100.0) as i32),
        }
    }
}

/// Played audio since the engine started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct OutputStats {
    /// 20 ms frames handed to the speaker (or discarded when silent).
    pub frames: u64,
    /// Frames louder than -40 dBFS.
    pub loud_frames: u64,
    /// Level of the last frame (dBFS).
    pub level_db: f32,
}

impl Meter {
    pub fn record(&self, frame: &[f32]) {
        let db = rms_db(frame);
        self.frames.fetch_add(1, Ordering::Relaxed);
        if db > LOUD_DB {
            self.loud_frames.fetch_add(1, Ordering::Relaxed);
        }
        self.level.store((db * 100.0) as i32, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> OutputStats {
        OutputStats {
            frames: self.frames.load(Ordering::Relaxed),
            loud_frames: self.loud_frames.load(Ordering::Relaxed),
            level_db: self.level.load(Ordering::Relaxed) as f32 / 100.0,
        }
    }
}

struct MeteredSink {
    inner: Box<dyn AudioSink>,
    meter: Arc<Meter>,
}

impl AudioSink for MeteredSink {
    fn write_frame(&mut self, frame: &[f32]) {
        self.meter.record(frame);
        self.inner.write_frame(frame);
    }
}

type SourceFactory = Box<dyn Fn() -> Result<Box<dyn AudioSource>, AudioError> + Send + Sync>;

/// The engine's [`AudioBackend`]: real devices with a silent fallback per
/// direction, re-evaluated whenever the engine opens audio (each join), so
/// plugging a headset in and rejoining just works.
pub struct HostBackend {
    devices: Arc<dyn AudioBackend>,
    /// Stands in for a missing microphone.
    no_mic: SourceFactory,
    meter: Arc<Meter>,
}

impl HostBackend {
    /// Production: cpal devices, silence when there are none.
    pub fn system() -> Self {
        Self::new(
            Arc::new(miackalvin_voice_native::cpal_backend::CpalAudio::new()),
            Box::new(|| NullAudio.open_input(None)),
        )
    }

    pub fn new(devices: Arc<dyn AudioBackend>, no_mic: SourceFactory) -> Self {
        Self {
            devices,
            no_mic,
            meter: Arc::default(),
        }
    }

    pub fn status(&self) -> AudioStatus {
        select_io(&self.devices.devices())
    }

    pub fn meter(&self) -> &Arc<Meter> {
        &self.meter
    }
}

impl AudioBackend for HostBackend {
    fn open_input(&self, device: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        match self.status().input {
            Io::Device => open_or_default(device, |d| self.devices.open_input(d)),
            Io::Silent => (self.no_mic)(),
        }
    }

    fn open_output(&self, device: Option<&str>) -> Result<Box<dyn AudioSink>, AudioError> {
        let inner = match self.status().output {
            Io::Device => open_or_default(device, |d| self.devices.open_output(d))?,
            Io::Silent => NullAudio.open_output(None)?,
        };
        Ok(Box::new(MeteredSink {
            inner,
            meter: Arc::clone(&self.meter),
        }))
    }

    fn devices(&self) -> Vec<DeviceInfo> {
        self.devices.devices()
    }
}

// ── host ───────────────────────────────────────────────────────────────────

/// Managed state: the (lazily started) engine and its audio backend.
pub struct VoiceHost {
    backend: Arc<HostBackend>,
    engine: Mutex<Option<Arc<NativeEngine>>>,
    clips: AtomicU64,
    mic_test: Mutex<Option<miackalvin_voice_native::MicTest>>,
}

/// `voice_capabilities` answer.
#[derive(Clone, Debug, Serialize)]
pub struct NativeInfo {
    pub capabilities: Capabilities,
    pub audio: AudioStatus,
}

/// `voice_stats` answer: [`VoiceStats`] (flattened, so the UI can read it as
/// one) plus what the shell measures itself.
#[derive(Clone, Debug, Serialize)]
pub struct NativeStats {
    #[serde(flatten)]
    pub stats: VoiceStats,
    pub output: OutputStats,
    /// Soundboard clips / chimes accepted by `voice_play_clip`.
    pub clips: u64,
}

impl VoiceHost {
    pub fn new(backend: HostBackend) -> Self {
        Self {
            backend: Arc::new(backend),
            engine: Mutex::new(None),
            clips: AtomicU64::new(0),
            mic_test: Mutex::new(None),
        }
    }

    /// The engine, started on first use; its events are forwarded to the
    /// main window from then on.
    fn engine<R: Runtime>(&self, app: &AppHandle<R>) -> Result<Arc<NativeEngine>, String> {
        let mut slot = self
            .engine
            .lock()
            .map_err(|_| "voice engine lock poisoned")?;
        if let Some(e) = slot.as_ref() {
            return Ok(Arc::clone(e));
        }
        let backend: Arc<dyn AudioBackend> = self.backend.clone();
        let engine = Arc::new(
            NativeEngine::new(NativeConfig::default(), backend)
                .map_err(|e| format!("couldn't start the voice engine: {e}"))?,
        );
        if let Some(mut events) = engine.take_events() {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(ev) = events.next().await {
                    if let Err(e) = app.emit_to(MAIN, VOICE_EVENT, &ev) {
                        log::warn!("couldn't forward a voice event: {e}");
                    }
                }
            });
        }
        *slot = Some(Arc::clone(&engine));
        Ok(engine)
    }

    /// The engine if it was started (leaving / stats never start it).
    fn running(&self) -> Option<Arc<NativeEngine>> {
        self.engine.lock().ok()?.clone()
    }

    pub fn stats(&self) -> NativeStats {
        NativeStats {
            stats: self.running().map(|e| e.stats()).unwrap_or_default(),
            output: self.backend.meter().snapshot(),
            clips: self.clips.load(Ordering::Relaxed),
        }
    }
}

type Host<'a> = State<'a, Arc<VoiceHost>>;

fn with_engine<R: Runtime>(
    app: &AppHandle<R>,
    host: &VoiceHost,
    f: impl FnOnce(&NativeEngine),
) -> Result<(), String> {
    f(host.engine(app)?.as_ref());
    Ok(())
}

/// What the native engine supports, and which audio I/O it uses (with a
/// warning for the user when there is no microphone / speaker).
#[tauri::command(rename_all = "snake_case")]
pub async fn voice_capabilities(app: AppHandle, host: Host<'_>) -> Result<NativeInfo, String> {
    let capabilities = host.engine(&app)?.capabilities();
    let backend = Arc::clone(&host.backend);
    // Device enumeration can block (ALSA / sound-server round trips).
    let audio = tauri::async_runtime::spawn_blocking(move || backend.status())
        .await
        .map_err(|e| e.to_string())?;
    Ok(NativeInfo {
        capabilities,
        audio,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_join(app: AppHandle, host: Host<'_>, opts: JoinOptions) -> Result<(), String> {
    check_join(&opts)?;
    with_engine(&app, &host, |e| e.join(opts))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_leave(host: Host<'_>) {
    if let Some(e) = host.running() {
        e.leave();
    }
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_signal(app: AppHandle, host: Host<'_>, signal: VoiceSignal) -> Result<(), String> {
    check_signal(&signal)?;
    with_engine(&app, &host, |e| e.handle_signal(signal))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_mute(app: AppHandle, host: Host<'_>, muted: bool) -> Result<(), String> {
    with_engine(&app, &host, |e| e.set_mute(muted))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_deaf(app: AppHandle, host: Host<'_>, deafened: bool) -> Result<(), String> {
    with_engine(&app, &host, |e| e.set_deaf(deafened))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_input_mode(app: AppHandle, host: Host<'_>, mode: InputMode) -> Result<(), String> {
    with_engine(&app, &host, |e| e.set_input_mode(mode))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_ptt(app: AppHandle, host: Host<'_>, active: bool) -> Result<(), String> {
    with_engine(&app, &host, |e| e.set_ptt(active))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_vad_threshold(
    app: AppHandle,
    host: Host<'_>,
    threshold_db: f32,
) -> Result<(), String> {
    let t = check_threshold(threshold_db)?;
    with_engine(&app, &host, |e| e.set_vad_threshold(t))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_noise_suppression(
    app: AppHandle,
    host: Host<'_>,
    enabled: bool,
) -> Result<(), String> {
    with_engine(&app, &host, |e| e.set_noise_suppression(enabled))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_apply_settings(
    app: AppHandle,
    host: Host<'_>,
    settings: AudioSettings,
) -> Result<(), String> {
    let s = check_settings(settings)?;
    with_engine(&app, &host, |e| e.apply_settings(&s))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_input_device(
    app: AppHandle,
    host: Host<'_>,
    device_id: Option<String>,
) -> Result<(), String> {
    let d = check_device(device_id)?;
    with_engine(&app, &host, |e| e.set_input_device(d))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_output_device(
    app: AppHandle,
    host: Host<'_>,
    device_id: Option<String>,
) -> Result<(), String> {
    let d = check_device(device_id)?;
    with_engine(&app, &host, |e| e.set_output_device(d))
}

/// The list arrives as a `devices` voice event.
#[tauri::command(rename_all = "snake_case")]
pub fn voice_refresh_devices(app: AppHandle, host: Host<'_>) -> Result<(), String> {
    with_engine(&app, &host, |e| e.refresh_devices())
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_user_volume(
    app: AppHandle,
    host: Host<'_>,
    user_id: UserId,
    volume: f32,
) -> Result<(), String> {
    let v = check_gain("volume", volume)?;
    with_engine(&app, &host, |e| e.set_user_volume(user_id, v))
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_set_output_volume(app: AppHandle, host: Host<'_>, volume: f32) -> Result<(), String> {
    let v = check_gain("volume", volume)?;
    with_engine(&app, &host, |e| e.set_output_volume(v))
}

/// Play a soundboard clip / chime (`bytes`: base64 of an Ogg/Opus, WAV, MP3,
/// FLAC or Ogg/Vorbis file of at most 1 MiB) mixed into the output.
#[tauri::command(rename_all = "snake_case")]
pub fn voice_play_clip(
    app: AppHandle,
    host: Host<'_>,
    bytes: String,
    volume: f32,
) -> Result<(), String> {
    let v = check_gain("volume", volume)?;
    let clip = decode_clip(&bytes)?;
    with_engine(&app, &host, |e| e.play_clip(clip, v))?;
    host.clips.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// Start the settings-page microphone test through the native engine's audio
/// path (replacing a running one). Levels arrive as [`MIC_LEVEL_EVENT`]s.
#[tauri::command(rename_all = "snake_case")]
pub fn voice_mic_test_start(
    app: AppHandle,
    host: Host<'_>,
    input_device: Option<String>,
    output_device: Option<String>,
    loopback: bool,
    noise_suppression: bool,
    output_volume: f32,
) -> Result<(), String> {
    let opts = miackalvin_voice_native::MicTestOptions {
        input_device: check_device(input_device)?,
        output_device: check_device(output_device)?,
        loopback,
        noise_suppression,
        output_volume: check_gain("output_volume", output_volume)?,
    };
    let mut slot = host.mic_test.lock().map_err(|_| "mic test lock poisoned")?;
    slot.take(); // stop the previous test first (releases the devices)
    let backend: Arc<dyn AudioBackend> = host.backend.clone();
    let emitter = app.clone();
    let test = miackalvin_voice_native::MicTest::start(backend, opts, move |db| {
        let _ = emitter.emit_to(MAIN, MIC_LEVEL_EVENT, db);
    })
    .map_err(|e| e.to_string())?;
    *slot = Some(test);
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_mic_test_stop(host: Host<'_>) -> Result<(), String> {
    host.mic_test
        .lock()
        .map_err(|_| "mic test lock poisoned")?
        .take();
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub fn voice_stats(host: Host<'_>) -> NativeStats {
    host.stats()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use miackalvin_voice_api::EngineEvent;
    use miackalvin_voice_api::{
        ChannelId, ConnectionState, FRAME_SAMPLES, IceServer, TrackInfo, TrackKind,
    };
    use miackalvin_voice_native::{MemoryAudio, audio};

    fn dev(id: &str, kind: DeviceKind) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            label: id.into(),
            kind,
            is_default: true,
        }
    }

    #[test]
    fn io_selection_falls_back_to_silence_per_direction() {
        let both = [
            dev("mic", DeviceKind::AudioInput),
            dev("spk", DeviceKind::AudioOutput),
        ];
        let s = select_io(&both);
        assert_eq!(
            (s.input, s.output, s.warning),
            (Io::Device, Io::Device, None)
        );
        let s = select_io(&[]);
        assert_eq!((s.input, s.output), (Io::Silent, Io::Silent));
        assert_eq!(s.warning.as_deref(), Some(NO_DEVICES));
        let s = select_io(&[dev("spk", DeviceKind::AudioOutput)]);
        assert_eq!((s.input, s.output), (Io::Silent, Io::Device));
        assert_eq!(s.warning.as_deref(), Some(NO_MIC));
        // A camera is not a microphone.
        let s = select_io(&[
            dev("mic", DeviceKind::AudioInput),
            dev("cam", DeviceKind::VideoInput),
        ]);
        assert_eq!((s.input, s.output), (Io::Device, Io::Silent));
        assert_eq!(s.warning.as_deref(), Some(NO_SPEAKERS));
    }

    /// Devices that exist only under the ids in `known`.
    struct Picky {
        known: &'static [&'static str],
        mem: MemoryAudio,
    }

    impl AudioBackend for Picky {
        fn open_input(&self, d: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
            match d {
                Some(id) if !self.known.contains(&id) => Err(AudioError::NoDevice(id.into())),
                _ => self.mem.open_input(d),
            }
        }
        fn open_output(&self, d: Option<&str>) -> Result<Box<dyn AudioSink>, AudioError> {
            match d {
                Some(id) if !self.known.contains(&id) => Err(AudioError::NoDevice(id.into())),
                _ => self.mem.open_output(d),
            }
        }
        fn devices(&self) -> Vec<DeviceInfo> {
            self.mem.devices()
        }
    }

    #[test]
    fn unknown_device_ids_fall_back_to_the_default_and_output_is_metered() {
        let mem = MemoryAudio::new();
        let b = HostBackend::new(
            Arc::new(Picky {
                known: &["memory-in", "memory-out"],
                mem: mem.clone(),
            }),
            Box::new(|| Err(AudioError::Backend("unused".into()))),
        );
        assert!(b.open_input(Some("browser-device-id")).is_ok());
        assert!(b.open_input(Some("memory-in")).is_ok());
        let mut out = b.open_output(Some("gone")).unwrap();
        out.write_frame(&vec![0.5; FRAME_SAMPLES]);
        out.write_frame(&vec![0.0; FRAME_SAMPLES]);
        let m = b.meter().snapshot();
        assert_eq!((m.frames, m.loud_frames), (2, 1));
        assert!(m.level_db <= SILENCE_DB + 0.01);
        // The real sink got the audio too.
        assert_eq!(mem.frames_written(), 2);
    }

    #[test]
    fn no_devices_means_silent_io_with_the_stand_in_microphone() {
        let tone = MemoryAudio::new();
        tone.set_generator(Some(audio::tone(440.0, 0.5)));
        let t = tone.clone();
        let b = HostBackend::new(Arc::new(NullAudio), Box::new(move || t.open_input(None)));
        assert_eq!(b.status().warning.as_deref(), Some(NO_DEVICES));
        let mut src = b.open_input(Some("whatever")).unwrap();
        let mut f = audio::frame();
        assert!(src.read_frame(&mut f));
        assert!(rms_db(&f) > -10.0);
        let mut out = b.open_output(None).unwrap();
        out.write_frame(&f);
        assert_eq!(b.meter().snapshot().loud_frames, 1);
    }

    #[test]
    fn gains_thresholds_and_devices_are_validated() {
        assert_eq!(check_gain("v", 0.0), Ok(0.0));
        assert_eq!(check_gain("v", 2.0), Ok(2.0));
        for bad in [-0.01, 2.01, f32::NAN, f32::INFINITY] {
            assert!(check_gain("v", bad).is_err(), "{bad}");
        }
        assert!(check_threshold(-50.0).is_ok());
        for bad in [-100.5, 0.5, f32::NAN] {
            assert!(check_threshold(bad).is_err(), "{bad}");
        }
        assert_eq!(check_device(None), Ok(None));
        assert_eq!(check_device(Some(String::new())), Ok(None));
        assert_eq!(
            check_device(Some("hw:1,0".into())),
            Ok(Some("hw:1,0".into()))
        );
        assert!(check_device(Some("a\nb".into())).is_err());
        assert!(check_device(Some("x".repeat(MAX_DEVICE_ID + 1))).is_err());
        let ok = AudioSettings {
            input_device: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(check_settings(ok).unwrap().input_device, None);
        let bad = AudioSettings {
            output_volume: 9.0,
            ..Default::default()
        };
        assert!(check_settings(bad).is_err());
        let bad = AudioSettings {
            vad_threshold_db: 10.0,
            ..Default::default()
        };
        assert!(check_settings(bad).is_err());
    }

    #[test]
    fn join_options_and_signals_are_bounded() {
        let mut o = JoinOptions {
            channel_id: ChannelId::new(),
            user_id: UserId::new(),
            ice_servers: vec![IceServer {
                urls: vec![
                    "stun:stun.example.org:3478".into(),
                    "turns:t.example:443".into(),
                ],
                username: Some("u".into()),
                credential: Some("c".into()),
            }],
            bitrate: 64_000,
        };
        assert!(check_join(&o).is_ok());
        o.ice_servers[0].urls.push("javascript:alert(1)".into());
        assert!(check_join(&o).is_err());
        o.ice_servers[0].urls.pop();
        o.bitrate = 1;
        assert!(check_join(&o).is_err());

        assert!(check_signal(&VoiceSignal::Offer { sdp: "v=0".into() }).is_ok());
        assert!(
            check_signal(&VoiceSignal::Answer {
                sdp: "x".repeat(MAX_SDP + 1)
            })
            .is_err()
        );
        assert!(
            check_signal(&VoiceSignal::Candidate {
                candidate: "c".repeat(MAX_CANDIDATE + 1),
                sdp_mid: None
            })
            .is_err()
        );
        let tracks = (0..=MAX_LIST)
            .map(|i| TrackInfo {
                mid: i.to_string(),
                user_id: UserId::NIL,
                kind: TrackKind::Audio,
            })
            .collect();
        assert!(check_signal(&VoiceSignal::TrackMap { tracks }).is_err());
    }

    #[test]
    fn clips_are_size_checked_base64() {
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        assert_eq!(decode_clip(&b64(b"RIFF")).unwrap(), b"RIFF");
        assert!(decode_clip("").is_err());
        assert!(decode_clip("not base64!").is_err());
        assert!(decode_clip(&b64(&vec![0; MAX_CLIP_BYTES])).is_ok());
        assert!(decode_clip(&b64(&vec![0; MAX_CLIP_BYTES + 1])).is_err());
    }

    /// `EngineEvent` keeps the wire shape the UI parses.
    #[test]
    fn voice_events_use_the_adjacently_tagged_wire_form() {
        let event_json = |e: &EngineEvent| serde_json::to_value(e).unwrap();
        assert_eq!(
            event_json(&EngineEvent::ConnectionState(ConnectionState::Connected)),
            serde_json::json!({ "type": "connection_state", "data": "connected" })
        );
        assert_eq!(
            event_json(&EngineEvent::LocalSpeaking(true)),
            serde_json::json!({ "type": "local_speaking", "data": true })
        );
    }

    #[test]
    fn stats_flatten_voice_stats_for_the_ui() {
        let host = VoiceHost::new(HostBackend::new(
            Arc::new(NullAudio),
            Box::new(|| NullAudio.open_input(None)),
        ));
        let v = serde_json::to_value(host.stats()).unwrap();
        // The UI deserializes `VoiceStats` from the same object.
        let s: VoiceStats = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(s, VoiceStats::default());
        assert_eq!(v["output"]["frames"], 0);
        assert_eq!(v["clips"], 0);
    }
}
