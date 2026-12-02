//! Voice facade — the single place the UI talks to voice.
//!
//! [`VoiceCtl`] owns the media engine ([`UiEngine`]: the browser/webview
//! WebRTC engine `miackalvin_voice_web::WebVoiceEngine`, or — in the desktop
//! app when the webview has no `RTCPeerConnection` or the user asks for it —
//! the shell's native engine [`native::DesktopNativeEngine`]; see
//! `logic::voice_engine`) and implements the wiring contract of
//! `miackalvin_voice_api`, identically for both:
//!
//! * join: `UpdateVoiceState{channel_id}` over the gateway; on `VOICE_READY`
//!   → [`VoiceEngine::join`] with [`JoinOptions::from_ready`]
//! * gateway `VOICE_SIGNAL` → [`VoiceEngine::handle_signal`]; engine
//!   [`EngineEvent::Signal`]s → `ClientMessage::VoiceSignal`
//! * `SOUNDBOARD_PLAY` → fetch `/media/{key}` → [`VoiceEngine::play_clip`]
//! * mute / deafen / push-to-talk → engine + `UpdateVoiceState` flags
//! * camera / screen share: `UpdateVoiceState{self_video|self_stream}` (the
//!   SFU only forwards those tracks while the flag is set) + engine
//!   `start_video` / `start_screen_share`; Go Live viewers `watch_stream`
//!   (web engine only: [`VoiceCtl::caps`] says what the engine can do)
//!
//! Engine state (speaking users, remote tracks, connection state, stats,
//! devices) is mirrored into signals for the call UI in `screens::voice`;
//! [`VoiceCtl::engine`] exposes the engine for `remote_stream` /
//! `local_stream`. User preferences ([`VoicePrefs`]) are synced in
//! `UserSettings.extra["voice"]`, cached locally and applied to the engine
//! on change and before every join.

pub mod dom;
pub mod engine;
pub mod native;

use crate::logic::voice_engine::{
    EngineEnv, EngineKind, EngineReason, PREFER_NATIVE_KEY, parse_prefer_native, select_engine,
};
use crate::logic::voice_layout::{TileKey, quality_for_height};
use crate::logic::voice_media::{
    Chime, EngineErrorSource, MediaErrorKind, MediaSource, chime_wav, classify_media_error,
    engine_error_source, media_error_keys,
};
use crate::logic::voice_settings::{AutoSensitivity, Keybind, VoicePrefs};
use crate::state::AppCtx;
pub use engine::UiEngine;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::gateway::{Event, UpdateVoiceState};
use miackalvin_proto::models::{Sound, VideoQuality};
use miackalvin_proto::rest::{Patch, PlaySoundRequest, UpdateVoiceStateRequest};
use miackalvin_proto::*;
pub use miackalvin_voice_api::{
    Capabilities, ConnectionState as MediaState, DeviceInfo, DeviceKind, EngineEvent, InputMode,
    JoinOptions, TrackKind, VoiceEngine, VoiceStats,
};
use std::collections::HashMap;
use std::time::Duration;

/// Local cache of [`VoicePrefs`] (instant apply before READY).
const PREFS_KEY: &str = "voice_prefs";
/// Shared with the Keybinds settings page.
const PTT_KV_KEY: &str = "ptt_shortcut";
const POLL_MS: u64 = 100;

/// Open participant context menu (voice tile / sidebar participant).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticipantMenu {
    pub user: UserId,
    pub channel: ChannelId,
    pub x: f64,
    pub y: f64,
}

/// Call view layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CallLayout {
    #[default]
    Grid,
    /// One large tile + a strip of the others.
    Focus,
}

#[derive(Clone, Copy)]
pub struct VoiceCtl {
    pub muted: RwSignal<bool>,
    pub deafened: RwSignal<bool>,
    /// Remote users the SFU reports as speaking.
    pub speaking: RwSignal<Vec<UserId>>,
    /// Go Live viewer counts per streamer (from the SFU).
    pub stream_viewers: RwSignal<std::collections::BTreeMap<UserId, u32>>,
    /// Whether we are currently transmitting.
    pub local_speaking: RwSignal<bool>,
    /// Media engine present and able to do audio.
    pub has_media: RwSignal<bool>,
    pub media_state: RwSignal<MediaState>,
    /// Remote tracks available for rendering (`engine().remote_stream`).
    pub remote_tracks: RwSignal<Vec<(UserId, TrackKind)>>,
    /// Local camera is live.
    pub camera_on: RwSignal<bool>,
    /// Local screen share (Go Live) is live.
    pub screen_on: RwSignal<bool>,
    /// The screen share carries system audio.
    pub screen_audio: RwSignal<bool>,
    /// A camera / screen capture waiting for permission.
    pub pending: RwSignal<Option<TrackKind>>,
    /// Go Live streams we subscribed to.
    pub watching: RwSignal<Vec<UserId>>,
    /// Manual simulcast choice per publisher (`None` = automatic by tile size).
    pub quality: RwSignal<HashMap<UserId, VideoQuality>>,
    /// Latest transport stats (refreshed every second while connected).
    pub stats: RwSignal<VoiceStats>,
    /// Microphone level in dBFS while connected (every 100 ms).
    pub input_level: RwSignal<f32>,
    /// Threshold currently applied (manual or automatic sensitivity).
    pub vad_threshold: RwSignal<f32>,
    pub devices: RwSignal<Vec<DeviceInfo>>,
    pub prefs: RwSignal<VoicePrefs>,
    pub ptt_held: RwSignal<bool>,
    /// Settings page is capturing a keybind (PTT is suspended).
    pub recording_key: RwSignal<bool>,
    // call view state
    pub pinned: RwSignal<Option<TileKey>>,
    pub layout: RwSignal<CallLayout>,
    pub chat_open: RwSignal<bool>,
    pub menu: RwSignal<Option<ParticipantMenu>>,
    /// Soundboard popover anchor (viewport coordinates).
    pub soundboard: RwSignal<Option<(f64, f64)>>,
    /// DM call ringing for us.
    pub incoming: RwSignal<Option<ChannelId>>,
    /// Instance default sounds (`None` = not loaded yet).
    pub default_sounds: RwSignal<Option<Vec<Sound>>>,
    /// Which engine runs voice, and why.
    pub engine_kind: RwSignal<Option<EngineKind>>,
    pub engine_reason: RwSignal<Option<EngineReason>>,
    /// What the engine can do (the native engine is audio only).
    pub caps: RwSignal<Capabilities>,
    /// Native engine without microphone and/or speakers (shown in settings
    /// and once per session when joining).
    pub audio_warning: RwSignal<Option<String>>,
    /// Desktop: "Use native audio engine" (local to this device).
    pub prefer_native: RwSignal<bool>,
    /// The engine changes once the current call ends.
    pub engine_swap_pending: RwSignal<bool>,
    engine: StoredValue<Option<UiEngine>, LocalStorage>,
    audio_warned: StoredValue<bool>,
    me: RwSignal<UserId>,
    /// Start the camera as soon as the next `VOICE_READY` arrives.
    video_on_join: RwSignal<bool>,
    /// We asked to leave (vs. being disconnected by a moderator).
    leaving: RwSignal<bool>,
    /// This tab owns the media session (got `VOICE_READY`). The server can
    /// still list us in a channel after a reload or from another tab.
    pub joined_here: RwSignal<bool>,
    auto: StoredValue<AutoSensitivity>,
    ptt_gen: StoredValue<u64>,
    persist_gen: StoredValue<u64>,
    sent_quality: StoredValue<HashMap<UserId, VideoQuality>>,
    registered_ptt: StoredValue<Option<String>>,
    ticks: StoredValue<u64>,
    /// Set by [`VoiceCtl::install`] (gateway hooks have no context).
    ctx: StoredValue<Option<AppCtx>>,
}

impl Default for VoiceCtl {
    fn default() -> Self {
        Self::new()
    }
}

fn state_req() -> UpdateVoiceStateRequest {
    UpdateVoiceStateRequest {
        channel_id: Patch::Keep,
        mute: None,
        deaf: None,
        suppress: None,
        request_to_speak: None,
    }
}

impl VoiceCtl {
    pub fn new() -> Self {
        Self {
            muted: RwSignal::new(false),
            deafened: RwSignal::new(false),
            speaking: RwSignal::new(vec![]),
            stream_viewers: RwSignal::new(Default::default()),
            local_speaking: RwSignal::new(false),
            has_media: RwSignal::new(false),
            media_state: RwSignal::new(MediaState::Idle),
            remote_tracks: RwSignal::new(vec![]),
            camera_on: RwSignal::new(false),
            screen_on: RwSignal::new(false),
            screen_audio: RwSignal::new(false),
            pending: RwSignal::new(None),
            watching: RwSignal::new(vec![]),
            quality: RwSignal::new(HashMap::new()),
            stats: RwSignal::new(VoiceStats::default()),
            input_level: RwSignal::new(-100.0),
            vad_threshold: RwSignal::new(miackalvin_voice_api::vad::DEFAULT_THRESHOLD_DB),
            devices: RwSignal::new(vec![]),
            prefs: RwSignal::new(VoicePrefs::default()),
            ptt_held: RwSignal::new(false),
            recording_key: RwSignal::new(false),
            pinned: RwSignal::new(None),
            layout: RwSignal::new(CallLayout::Grid),
            chat_open: RwSignal::new(false),
            menu: RwSignal::new(None),
            soundboard: RwSignal::new(None),
            incoming: RwSignal::new(None),
            default_sounds: RwSignal::new(None),
            engine_kind: RwSignal::new(None),
            engine_reason: RwSignal::new(None),
            caps: RwSignal::new(Capabilities::default()),
            audio_warning: RwSignal::new(None),
            prefer_native: RwSignal::new(false),
            engine_swap_pending: RwSignal::new(false),
            engine: StoredValue::new_local(None),
            audio_warned: StoredValue::new(false),
            me: RwSignal::new(UserId::NIL),
            video_on_join: RwSignal::new(false),
            leaving: RwSignal::new(false),
            joined_here: RwSignal::new(false),
            auto: StoredValue::new(AutoSensitivity::new()),
            ptt_gen: StoredValue::new(0),
            persist_gen: StoredValue::new(0),
            sent_quality: StoredValue::new(HashMap::new()),
            registered_ptt: StoredValue::new(None),
            ticks: StoredValue::new(0),
            ctx: StoredValue::new(None),
        }
    }

    /// The media engine (for video elements / previews).
    pub fn engine(&self) -> Option<UiEngine> {
        self.engine.get_value()
    }

    /// Voice runs on the desktop shell's native (audio-only) engine (tracked).
    pub fn is_native_untracked(&self) -> bool {
        self.engine_kind.get_untracked() == Some(EngineKind::Native)
    }

    pub fn is_native(&self) -> bool {
        self.engine_kind.get() == Some(EngineKind::Native)
    }

    /// Whether a media session is running.
    pub fn is_joined(&self) -> bool {
        self.engine
            .with_value(|e| e.as_ref().is_some_and(|e| e.is_joined()))
    }

    /// Create the media engine and pump its events (browser / webview only).
    pub fn install(&self, ctx: AppCtx) {
        if !cfg!(target_arch = "wasm32") {
            return;
        }
        self.ctx.set_value(Some(ctx));
        if let Some(cached) = crate::platform::kv()
            .get(PREFS_KEY)
            .and_then(|s| serde_json::from_str::<VoicePrefs>(&s).ok())
        {
            self.prefs.set(cached.sanitized());
        }
        self.prefer_native.set(parse_prefer_native(
            crate::platform::kv().get(PREFER_NATIVE_KEY).as_deref(),
        ));
        self.adopt_keybinds_page_shortcut();
        self.install_engine(ctx);
        self.install_effects(ctx);
        self.install_keys();
        let this = *self;
        let poll = set_interval_with_handle(move || this.poll(), Duration::from_millis(POLL_MS));
        on_cleanup(move || {
            if let Ok(h) = poll {
                h.clear();
            }
        });
    }

    fn engine_env(&self) -> EngineEnv {
        EngineEnv {
            desktop: crate::platform::is_desktop(),
            webrtc: crate::platform::has_webrtc(),
            prefer_native: self.prefer_native.get_untracked(),
        }
    }

    /// Create the engine [`select_engine`] picks, apply the preferences and
    /// pump its events into the UI.
    fn install_engine(&self, ctx: AppCtx) {
        let (kind, reason) = select_engine(self.engine_env());
        let engine = UiEngine::new(kind);
        let caps = engine.capabilities();
        self.engine_kind.set(Some(kind));
        self.engine_reason.set(Some(reason));
        self.caps.set(caps);
        self.has_media.set(caps.audio);
        self.audio_warning.set(None);
        if let Some(root) = crate::platform::document().and_then(|d| d.document_element()) {
            let _ = root.set_attribute("data-voice-engine", kind.as_str());
        }
        let events = engine.take_events();
        if let UiEngine::Native(native) = &engine {
            let this = *self;
            native.load_info(move |info| {
                this.caps.set(info.capabilities);
                this.has_media.set(info.capabilities.audio);
                this.audio_warning.set(info.audio.warning);
                if this.joined_here.get_untracked() {
                    this.warn_audio();
                }
            });
        }
        self.engine.set_value(Some(engine));
        self.apply_prefs(None);
        self.with_engine(|e| e.refresh_devices());
        if let Some(mut events) = events {
            let this = *self;
            leptos::task::spawn_local(async move {
                use futures::StreamExt;
                while let Some(ev) = events.next().await {
                    this.on_engine_event(&ctx, ev);
                }
            });
        }
    }

    /// Desktop: turn "Use native audio engine" on / off. Takes effect now,
    /// or once the current call ends.
    pub fn set_prefer_native(&self, ctx: &AppCtx, on: bool) {
        self.prefer_native.set(on);
        crate::platform::kv().set(PREFER_NATIVE_KEY, if on { "1" } else { "0" });
        self.reselect_engine(ctx);
    }

    fn reselect_engine(&self, ctx: &AppCtx) {
        let (kind, reason) = select_engine(self.engine_env());
        if self.engine_kind.get_untracked() == Some(kind) {
            self.engine_reason.set(Some(reason));
            self.engine_swap_pending.set(false);
            return;
        }
        if self.is_joined() {
            self.engine_swap_pending.set(true);
            return;
        }
        self.engine_swap_pending.set(false);
        self.with_engine(|e| e.leave());
        // Dropping the old engine ends its event pump.
        self.engine.set_value(None);
        self.install_engine(*ctx);
    }

    /// The native engine has no microphone / speakers: say so (once).
    fn warn_audio(&self) {
        let Some(w) = self.audio_warning.get_untracked() else {
            return;
        };
        if self.audio_warned.get_value() {
            return;
        }
        self.audio_warned.set_value(true);
        if let Some(ctx) = self.ctx.get_value() {
            ctx.toaster.warning(crate::t!("voice.native.no_devices"), w);
        }
    }

    fn with_engine(&self, f: impl FnOnce(&UiEngine)) {
        self.engine.with_value(|e| {
            if let Some(e) = e {
                f(e)
            }
        });
    }

    fn on_engine_event(&self, ctx: &AppCtx, ev: EngineEvent) {
        match ev {
            EngineEvent::Signal(s) => {
                if let Some(g) = ctx.client().and_then(|c| c.gateway()) {
                    g.voice_signal(s);
                }
            }
            EngineEvent::ConnectionState(s) => {
                if s == MediaState::Failed && self.media_state.get_untracked() != s {
                    ctx.toaster.error(
                        crate::t!("voice.err.connection"),
                        crate::t!("voice.err.connection_body"),
                    );
                }
                self.media_state.set(s);
            }
            EngineEvent::LocalSpeaking(b) => self.local_speaking.set(b),
            EngineEvent::StreamViewers { user_id, count } => self.stream_viewers.update(|m| {
                if count == 0 {
                    m.remove(&user_id);
                } else {
                    m.insert(user_id, count);
                }
            }),
            EngineEvent::Speaking(users) => {
                if self.speaking.with_untracked(|s| *s != users) {
                    self.speaking.set(users);
                }
            }
            EngineEvent::RemoteTrackAdded { user_id, kind } => self.remote_tracks.update(|t| {
                if !t.contains(&(user_id, kind)) {
                    t.push((user_id, kind));
                }
            }),
            EngineEvent::RemoteTrackRemoved { user_id, kind } => self
                .remote_tracks
                .update(|t| t.retain(|x| *x != (user_id, kind))),
            EngineEvent::LocalTrackStarted(kind) => match kind {
                TrackKind::Video => {
                    self.camera_on.set(true);
                    self.clear_pending(TrackKind::Video);
                    self.send_media_flags(ctx, Some(true), None);
                }
                TrackKind::ScreenVideo => {
                    self.screen_on.set(true);
                    self.clear_pending(TrackKind::ScreenVideo);
                    self.send_media_flags(ctx, None, Some(true));
                }
                TrackKind::ScreenAudio => self.screen_audio.set(true),
                TrackKind::Audio => {}
            },
            EngineEvent::LocalTrackStopped(kind) => match kind {
                TrackKind::Video => {
                    self.camera_on.set(false);
                    self.send_media_flags(ctx, Some(false), None);
                }
                TrackKind::ScreenVideo => {
                    self.screen_on.set(false);
                    self.screen_audio.set(false);
                    self.send_media_flags(ctx, None, Some(false));
                }
                TrackKind::ScreenAudio => self.screen_audio.set(false),
                TrackKind::Audio => {}
            },
            EngineEvent::Devices(d) => self.devices.set(d),
            EngineEvent::Error(e) => self.on_engine_error(ctx, &e),
        }
    }

    fn clear_pending(&self, kind: TrackKind) {
        if self.pending.get_untracked() == Some(kind) {
            self.pending.set(None);
        }
    }

    /// Turn raw engine errors into friendly toasts.
    fn on_engine_error(&self, ctx: &AppCtx, raw: &str) {
        let toast = |source: MediaSource, kind: MediaErrorKind| {
            let (t, b) = media_error_keys(source, kind);
            let (t, b) = (crate::i18n::tr(t), crate::i18n::tr(b));
            if kind == MediaErrorKind::Cancelled {
                ctx.toaster.info(b);
            } else {
                ctx.toaster.error(t, b);
            }
        };
        match engine_error_source(raw) {
            EngineErrorSource::Microphone => {
                toast(
                    MediaSource::Microphone,
                    classify_media_error(MediaSource::Microphone, raw),
                );
            }
            EngineErrorSource::Unattributed if self.pending.get_untracked().is_some() => {
                let pending = self.pending.get_untracked();
                self.pending.set(None);
                if pending == Some(TrackKind::Video) {
                    toast(
                        MediaSource::Camera,
                        classify_media_error(MediaSource::Camera, raw),
                    );
                    self.send_media_flags(ctx, Some(false), None);
                } else {
                    toast(
                        MediaSource::Screen,
                        classify_media_error(MediaSource::Screen, raw),
                    );
                    self.send_media_flags(ctx, None, Some(false));
                }
            }
            EngineErrorSource::OutputDevice => {
                ctx.toaster.warning(
                    crate::t!("voice.title"),
                    crate::t!("voice.err.output_device"),
                );
            }
            _ => ctx.toaster.error(crate::t!("voice.title"), raw.to_string()),
        }
    }

    // ── session ──────────────────────────────────────────────────────────

    /// Join (or move to) a voice channel. Call from a user gesture so the
    /// browser lets audio play.
    pub fn join(&self, ctx: &AppCtx, guild: Option<GuildId>, channel: ChannelId) {
        self.with_engine(|e| e.resume_audio());
        self.leaving.set(false);
        if let Some(c) = ctx.client() {
            // A stale state for this very channel (reload / other tab) would
            // make the server skip VOICE_READY: leave first, then rejoin.
            let stale = ctx.peek(|s| s.my_voice_state().and_then(|v| v.channel_id))
                == Some(channel)
                && !self.joined_here.get_untracked();
            if stale {
                c.leave_voice();
            }
            c.join_voice(
                guild,
                channel,
                self.muted.get_untracked() || self.deafened.get_untracked(),
                self.deafened.get_untracked(),
            );
        }
    }

    /// Join and turn the camera on once connected (DM video calls).
    pub fn join_with_video(&self, ctx: &AppCtx, guild: Option<GuildId>, channel: ChannelId) {
        self.video_on_join.set(self.caps.get_untracked().video);
        self.join(ctx, guild, channel);
    }

    pub fn leave(&self, ctx: &AppCtx) {
        self.leaving.set(true);
        if let Some(c) = ctx.client() {
            c.leave_voice();
        }
        self.with_engine(|e| e.leave());
        self.reset_session_state();
        if self.engine_swap_pending.get_untracked() {
            self.reselect_engine(ctx);
        }
    }

    fn reset_session_state(&self) {
        self.joined_here.set(false);
        self.speaking.set(vec![]);
        self.stream_viewers.set(Default::default());
        self.remote_tracks.set(vec![]);
        self.camera_on.set(false);
        self.screen_on.set(false);
        self.screen_audio.set(false);
        self.pending.set(None);
        self.watching.set(vec![]);
        self.pinned.set(None);
        self.layout.set(CallLayout::Grid);
        self.soundboard.set(None);
        self.menu.set(None);
        self.stats.set(VoiceStats::default());
        self.local_speaking.set(false);
        self.video_on_join.set(false);
        self.sent_quality.set_value(HashMap::new());
        self.auto.update_value(|a| a.reset());
    }

    /// Our current voice channel.
    pub fn current_channel(&self, ctx: &AppCtx) -> Option<ChannelId> {
        ctx.store(Slices::VOICE, |s| {
            s.my_voice_state().and_then(|v| v.channel_id)
        })
    }

    pub fn toggle_mute(&self, ctx: &AppCtx) {
        let m = !self.muted.get_untracked();
        // Unmuting while deafened also undeafens.
        if !m && self.deafened.get_untracked() {
            self.deafened.set(false);
            self.with_engine(|e| e.set_deaf(false));
        }
        self.muted.set(m);
        self.with_engine(|e| e.set_mute(m));
        self.sync(ctx);
    }

    pub fn toggle_deaf(&self, ctx: &AppCtx) {
        let d = !self.deafened.get_untracked();
        self.deafened.set(d);
        let muted = self.muted.get_untracked();
        self.with_engine(|e| {
            e.set_deaf(d);
            e.set_mute(d || muted);
        });
        self.sync(ctx);
    }

    /// Push-to-talk key state (keyboard, desktop global shortcut). Releases
    /// are delayed by `ptt_release_ms` so word endings aren't clipped.
    pub fn set_ptt(&self, pressed: bool) {
        self.ptt_gen.update_value(|g| *g += 1);
        let generation = self.ptt_gen.get_value();
        if pressed {
            if !self.ptt_held.get_untracked() {
                self.ptt_held.set(true);
            }
            self.with_engine(|e| e.set_ptt(true));
            return;
        }
        let delay = self.prefs.with_untracked(|p| p.ptt_release_ms);
        let this = *self;
        let release = move || {
            if this.ptt_gen.get_value() == generation {
                this.ptt_held.set(false);
                this.with_engine(|e| e.set_ptt(false));
            }
        };
        if delay == 0 {
            release();
        } else {
            set_timeout(release, Duration::from_millis(u64::from(delay)));
        }
    }

    fn sync(&self, ctx: &AppCtx) {
        if let Some(c) = ctx.client() {
            c.set_voice_flags(
                self.muted.get_untracked() || self.deafened.get_untracked(),
                self.deafened.get_untracked(),
            );
        }
    }

    /// Update `self_video` / `self_stream` (keeping everything else).
    fn send_media_flags(&self, ctx: &AppCtx, video: Option<bool>, stream: Option<bool>) {
        let Some(c) = ctx.client() else { return };
        let Some(v) = ctx.peek(|s| s.my_voice_state().cloned()) else {
            return;
        };
        let (video, stream) = (video.unwrap_or(v.video), stream.unwrap_or(v.streaming));
        if v.channel_id.is_none() || (video == v.video && stream == v.streaming) {
            return;
        }
        if let Some(g) = c.gateway() {
            g.update_voice_state(UpdateVoiceState {
                guild_id: v.guild_id,
                channel_id: v.channel_id,
                self_mute: self.muted.get_untracked() || self.deafened.get_untracked(),
                self_deaf: self.deafened.get_untracked(),
                self_video: video,
                self_stream: stream,
            });
        }
    }

    // ── camera / screen ──────────────────────────────────────────────────

    pub fn toggle_camera(&self, ctx: &AppCtx) {
        if self.camera_on.get_untracked() || self.pending.get_untracked() == Some(TrackKind::Video)
        {
            self.clear_pending(TrackKind::Video);
            self.with_engine(|e| e.stop_video());
            self.camera_on.set(false);
            self.send_media_flags(ctx, Some(false), None);
            return;
        }
        if !self.is_joined() || !self.caps.get_untracked().video {
            return;
        }
        self.send_media_flags(ctx, Some(true), None);
        self.pending.set(Some(TrackKind::Video));
        let device = self.prefs.with_untracked(|p| p.video_device.clone());
        self.with_engine(|e| e.start_video(device));
    }

    /// Start Go Live (call from a click: `getDisplayMedia` needs a gesture).
    pub fn start_screen(&self, ctx: &AppCtx, with_audio: bool) {
        if !self.is_joined() || !self.caps.get_untracked().screen_share {
            return;
        }
        if self.screen_on.get_untracked() {
            self.with_engine(|e| e.stop_screen_share());
        }
        self.send_media_flags(ctx, None, Some(true));
        self.pending.set(Some(TrackKind::ScreenVideo));
        self.with_engine(|e| e.start_screen_share(with_audio));
    }

    pub fn stop_screen(&self, ctx: &AppCtx) {
        self.clear_pending(TrackKind::ScreenVideo);
        self.with_engine(|e| e.stop_screen_share());
        self.screen_on.set(false);
        self.screen_audio.set(false);
        self.send_media_flags(ctx, None, Some(false));
    }

    /// Subscribe / unsubscribe a Go Live stream.
    pub fn watch(&self, user: UserId, watch: bool) {
        self.with_engine(|e| e.watch_stream(user, watch));
        self.watching.update(|w| {
            w.retain(|u| *u != user);
            if watch {
                w.push(user);
            }
        });
        if watch {
            self.pinned.set(Some(TileKey::Stream(user)));
            self.layout.set(CallLayout::Focus);
        } else if self.pinned.get_untracked() == Some(TileKey::Stream(user)) {
            // The stream we were focused on is gone: back to the grid.
            self.pinned.set(None);
            self.layout.set(CallLayout::Grid);
        }
    }

    /// Manual simulcast choice (`None` = automatic).
    pub fn set_quality(&self, user: UserId, q: Option<VideoQuality>) {
        self.quality.update(|m| match q {
            Some(q) => {
                m.insert(user, q);
            }
            None => {
                m.remove(&user);
            }
        });
        if let Some(q) = q {
            self.send_quality(user, q);
        }
    }

    /// A camera tile of `user` is rendered at `height` CSS px: pick the layer.
    pub fn tile_resized(&self, user: UserId, height: f64) {
        if self.quality.with_untracked(|m| m.contains_key(&user)) {
            return;
        }
        let dpr = web_sys::window()
            .map(|w| w.device_pixel_ratio())
            .unwrap_or(1.0);
        self.send_quality(user, quality_for_height(height, dpr));
    }

    fn send_quality(&self, user: UserId, q: VideoQuality) {
        if self.sent_quality.with_value(|m| m.get(&user) == Some(&q)) {
            return;
        }
        self.sent_quality.update_value(|m| {
            m.insert(user, q);
        });
        self.with_engine(|e| e.set_video_quality(user, q));
    }

    // ── soundboard ───────────────────────────────────────────────────────

    /// Trigger a sound for everyone in our voice channel.
    pub fn play_sound(&self, ctx: &AppCtx, sound: &Sound) {
        let Some(channel) = ctx.peek(|s| s.my_voice_state().and_then(|v| v.channel_id)) else {
            return;
        };
        let here = ctx.peek(|s| s.channel(channel).and_then(|c| c.guild_id));
        let req = PlaySoundRequest {
            sound_id: sound.id,
            source_guild_id: sound.guild_id.filter(|g| Some(*g) != here),
        };
        ctx.spawn(crate::t!("voice.sb.failed"), move |c| async move {
            c.http().play_sound(channel, &req).await
        });
    }

    /// Play a sound only for ourselves.
    pub fn preview_sound(&self, ctx: &AppCtx, sound: &Sound) {
        if let Some(c) = ctx.client() {
            let url = c.http().media_url(&sound.key);
            let (vol, sink) = self
                .prefs
                .with_untracked(|p| (sound.volume * p.soundboard_volume, p.output_device.clone()));
            // The native engine's device ids mean nothing to the webview.
            let sink =
                sink.filter(|_| self.engine_kind.get_untracked() != Some(EngineKind::Native));
            dom::preview_clip(&url, vol, sink.as_deref());
        }
    }

    /// Load `/sounds/default` once.
    pub fn ensure_default_sounds(&self, ctx: &AppCtx) {
        if self.default_sounds.get_untracked().is_some() {
            return;
        }
        self.default_sounds.set(Some(vec![]));
        let Some(c) = ctx.client() else { return };
        let target = self.default_sounds;
        leptos::task::spawn_local(async move {
            if let Ok(list) = c.http().default_sounds().await {
                target.set(Some(list));
            }
        });
    }

    fn chime(&self, chime: Chime) {
        let vol = self.prefs.with_untracked(|p| p.soundboard_volume.max(0.3));
        self.with_engine(|e| e.play_clip(chime_wav(chime), vol));
    }

    // ── stage & moderation (REST) ────────────────────────────────────────

    /// Raise / lower our hand on a stage.
    pub fn raise_hand(&self, ctx: &AppCtx, guild: GuildId, raise: bool) {
        let req = UpdateVoiceStateRequest {
            request_to_speak: Some(raise),
            ..state_req()
        };
        ctx.spawn(crate::t!("voice.err.action"), move |c| async move {
            c.http().update_voice_state(guild, None, &req).await
        });
    }

    /// Stage: move `user` (`None` = us) between speakers and audience.
    pub fn set_suppress(&self, ctx: &AppCtx, guild: GuildId, user: Option<UserId>, suppress: bool) {
        let req = UpdateVoiceStateRequest {
            suppress: Some(suppress),
            ..state_req()
        };
        ctx.spawn(crate::t!("voice.err.action"), move |c| async move {
            c.http().update_voice_state(guild, user, &req).await
        });
    }

    pub fn server_mute(&self, ctx: &AppCtx, guild: GuildId, user: UserId, mute: bool) {
        let req = UpdateVoiceStateRequest {
            mute: Some(mute),
            ..state_req()
        };
        ctx.spawn(crate::t!("voice.err.action"), move |c| async move {
            c.http().update_voice_state(guild, Some(user), &req).await
        });
    }

    pub fn server_deafen(&self, ctx: &AppCtx, guild: GuildId, user: UserId, deaf: bool) {
        let req = UpdateVoiceStateRequest {
            deaf: Some(deaf),
            ..state_req()
        };
        ctx.spawn(crate::t!("voice.err.action"), move |c| async move {
            c.http().update_voice_state(guild, Some(user), &req).await
        });
    }

    /// Move `user` to `to` (`None` = disconnect).
    pub fn move_member(&self, ctx: &AppCtx, guild: GuildId, user: UserId, to: Option<ChannelId>) {
        let req = UpdateVoiceStateRequest {
            channel_id: match to {
                Some(c) => Patch::Set(c),
                None => Patch::Clear,
            },
            ..state_req()
        };
        ctx.spawn(crate::t!("voice.err.action"), move |c| async move {
            c.http().update_voice_state(guild, Some(user), &req).await
        });
    }

    // ── preferences ──────────────────────────────────────────────────────

    /// Change preferences: applied to the engine immediately, cached
    /// locally and synced (debounced) to `UserSettings.extra`.
    pub fn update_prefs(&self, ctx: &AppCtx, f: impl FnOnce(&mut VoicePrefs)) {
        let old = self.prefs.get_untracked();
        let mut new = old.clone();
        f(&mut new);
        let new = new.sanitized();
        if new == old {
            return;
        }
        self.prefs.set(new);
        self.apply_prefs(Some(&old));
        self.persist(*ctx);
    }

    /// Set one user's local volume / mute.
    pub fn set_user_volume(&self, ctx: &AppCtx, user: UserId, v: f32) {
        self.update_prefs(ctx, |p| p.set_user_volume(user, v));
    }

    pub fn toggle_local_mute(&self, ctx: &AppCtx, user: UserId) {
        self.update_prefs(ctx, |p| {
            crate::logic::voice_settings::toggle_in(&mut p.local_mutes, user);
        });
    }

    fn persist(&self, ctx: AppCtx) {
        let p = self.prefs.get_untracked();
        if let Ok(s) = serde_json::to_string(&p) {
            crate::platform::kv().set(PREFS_KEY, &s);
        }
        // Non-zero while a save is pending (see the settings effect).
        self.persist_gen
            .update_value(|g| *g = g.wrapping_add(1).max(1));
        let generation = self.persist_gen.get_value();
        let this = *self;
        set_timeout(
            move || {
                if this.persist_gen.get_value() != generation {
                    return;
                }
                let p = this.prefs.get_untracked();
                let Some(c) = ctx.client() else {
                    this.persist_gen.set_value(0);
                    return;
                };
                leptos::task::spawn_local(async move {
                    let res = c.update_settings(|s| p.write_settings(s)).await;
                    // Saved (or failed) and nothing newer queued: accept remote
                    // updates again.
                    if this.persist_gen.get_value() == generation {
                        this.persist_gen.set_value(0);
                    }
                    if let Err(e) = res {
                        ctx.toaster
                            .error(crate::t!("voice.err.save"), e.user_message());
                    }
                });
            },
            Duration::from_millis(800),
        );
    }

    /// Push preferences into the engine (and the desktop PTT shortcut).
    fn apply_prefs(&self, old: Option<&VoicePrefs>) {
        let p = self.prefs.get_untracked();
        let mut audio = p.audio_settings();
        if p.auto_sensitivity {
            audio.vad_threshold_db = self.auto.with_value(|a| a.threshold());
        }
        self.vad_threshold.set(audio.vad_threshold_db);
        self.with_engine(|e| {
            e.apply_settings(&audio);
            let mut users: Vec<UserId> = p.user_volumes.keys().copied().collect();
            users.extend(p.local_mutes.iter().copied());
            if let Some(o) = old {
                users.extend(o.user_volumes.keys().copied());
                users.extend(o.local_mutes.iter().copied());
            }
            users.sort();
            users.dedup();
            for u in users {
                e.set_user_volume(u, p.effective_volume(u));
            }
        });
        // Global PTT shortcut on desktop.
        let accel = (p.input_mode == InputMode::PushToTalk)
            .then(|| p.ptt_key.as_ref().map(Keybind::accelerator))
            .flatten();
        if self.registered_ptt.with_value(|r| *r != accel) {
            self.registered_ptt.set_value(accel.clone());
            crate::platform::kv().set(PTT_KV_KEY, accel.as_deref().unwrap_or(""));
            crate::platform::set_ptt_shortcut(accel);
        }
    }

    /// The Keybinds page stores an accelerator under `ptt_shortcut`; adopt
    /// it when no PTT key has been chosen here yet.
    fn adopt_keybinds_page_shortcut(&self) {
        if self.prefs.with_untracked(|p| p.ptt_key.is_some()) {
            return;
        }
        if let Some(k) = crate::platform::kv()
            .get(PTT_KV_KEY)
            .and_then(|s| Keybind::parse(&s))
        {
            self.prefs.update(|p| p.ptt_key = Some(k));
        }
    }

    // ── background work ──────────────────────────────────────────────────

    /// Level meter, automatic sensitivity and stats (every 100 ms).
    fn poll(&self) {
        let Some(mut st) = self
            .engine
            .with_value(|e| e.as_ref().filter(|e| e.is_joined()).map(|e| e.stats()))
        else {
            return;
        };
        // Some stats samples carry no RTT (no nominated pair measured yet):
        // keep showing the last known ping instead of flickering to "—".
        if st.rtt_ms.is_none() && st.state == MediaState::Connected {
            st.rtt_ms = self.stats.with_untracked(|s| s.rtt_ms);
        }
        let level = st.input_level_db;
        if (self.input_level.get_untracked() - level).abs() > 0.5 {
            self.input_level.set(level);
        }
        let (auto, mode) = self
            .prefs
            .with_untracked(|p| (p.auto_sensitivity, p.input_mode));
        if auto && mode == InputMode::VoiceActivity {
            let mut t = 0.0;
            self.auto
                .update_value(|a| t = a.feed(level, POLL_MS as f32));
            if (self.vad_threshold.get_untracked() - t).abs() > 0.5 {
                self.vad_threshold.set(t);
                self.with_engine(|e| e.set_vad_threshold(t));
            }
        }
        self.ticks.update_value(|n| *n += 1);
        if self.ticks.get_value().is_multiple_of(10) && self.stats.with_untracked(|s| *s != st) {
            self.stats.set(st);
        }
    }

    fn install_effects(&self, ctx: AppCtx) {
        let this = *self;
        // Adopt synced preferences (READY / other devices).
        Effect::new(move |_| {
            let ready = ctx.store(Slices::ME, |s| s.is_ready());
            ctx.sig.track(Slices::SETTINGS);
            // A local change is waiting to be saved: don't let an older
            // server copy overwrite it.
            if !ready || this.persist_gen.get_value() != 0 {
                return;
            }
            if let Some(remote) = ctx.store(Slices::SETTINGS, |s| {
                VoicePrefs::from_settings(s.settings())
            }) && remote != this.prefs.get_untracked()
            {
                let old = this.prefs.get_untracked();
                this.prefs.set(remote);
                this.apply_prefs(Some(&old));
                if let Ok(s) = serde_json::to_string(&this.prefs.get_untracked()) {
                    crate::platform::kv().set(PREFS_KEY, &s);
                }
            }
        });

        // Join / leave chimes for our channel.
        Effect::new(move |prev: Option<(Option<ChannelId>, Vec<UserId>)>| {
            let me = ctx.store(Slices::ME, |s| s.my_user_id());
            let now = ctx.store(Slices::VOICE, |s| {
                let c = s.my_voice_state().and_then(|v| v.channel_id);
                let users: Vec<UserId> = c
                    .map(|c| {
                        s.voice_participants(c)
                            .iter()
                            .map(|v| v.user_id)
                            .filter(|u| Some(*u) != me)
                            .collect()
                    })
                    .unwrap_or_default();
                (c, users)
            });
            if let Some((pc, pu)) = &prev
                && *pc == now.0
                && now.0.is_some()
                && this.prefs.with_untracked(|p| p.entry_sounds)
            {
                if now.1.iter().any(|u| !pu.contains(u)) {
                    this.chime(Chime::Join);
                } else if pu.iter().any(|u| !now.1.contains(u)) {
                    this.chime(Chime::Leave);
                }
            }
            now
        });

        // Incoming DM calls.
        Effect::new(move |prev: Option<Vec<(ChannelId, Vec<UserId>)>>| {
            let me = ctx.store(Slices::ME, |s| s.my_user_id());
            let mine = ctx.store(Slices::VOICE, |s| {
                s.my_voice_state().and_then(|v| v.channel_id)
            });
            let calls: Vec<(ChannelId, Vec<UserId>)> =
                ctx.store(Slices::VOICE | Slices::CHANNELS, |s| {
                    s.private_channels()
                        .iter()
                        .map(|c| {
                            (
                                c.id,
                                s.voice_participants(c.id)
                                    .iter()
                                    .map(|v| v.user_id)
                                    .collect::<Vec<_>>(),
                            )
                        })
                        .filter(|(_, v)| !v.is_empty())
                        .collect()
                });
            if let Some(prev) = &prev {
                for (c, users) in &calls {
                    let started = !prev.iter().any(|(p, _)| p == c);
                    let for_me = me.is_some_and(|m| !users.contains(&m)) && mine != Some(*c);
                    if started && for_me {
                        this.incoming.set(Some(*c));
                    }
                }
            }
            if let Some(c) = this.incoming.get_untracked()
                && (mine == Some(c) || !calls.iter().any(|(x, _)| *x == c))
            {
                this.incoming.set(None);
            }
            calls
        });

        // Stop watching streams that ended.
        Effect::new(move |_| {
            let watching = this.watching.get();
            if watching.is_empty() {
                return;
            }
            let ended: Vec<UserId> = ctx.store(Slices::VOICE, |s| {
                let mine = s.my_voice_state().and_then(|v| v.channel_id);
                watching
                    .iter()
                    .copied()
                    .filter(|u| {
                        s.voice_state(*u)
                            .is_none_or(|v| !v.streaming || v.channel_id != mine || mine.is_none())
                    })
                    .collect()
            });
            for u in ended {
                this.watch(u, false);
            }
        });
    }

    /// Push-to-talk on the keyboard while the window is focused (the
    /// desktop shell additionally registers a global shortcut).
    fn install_keys(&self) {
        let this = *self;
        let down = window_event_listener(leptos::ev::keydown, move |ev| this.on_key(&ev, true));
        let up = window_event_listener(leptos::ev::keyup, move |ev| this.on_key(&ev, false));
        let blur = window_event_listener(leptos::ev::blur, move |_| {
            if this.ptt_held.get_untracked() {
                this.set_ptt(false);
            }
        });
        on_cleanup(move || {
            down.remove();
            up.remove();
            blur.remove();
        });
    }

    fn on_key(&self, ev: &web_sys::KeyboardEvent, down: bool) {
        if self.recording_key.get_untracked() {
            return;
        }
        let Some(key) = self.prefs.with_untracked(|p| {
            (p.input_mode == InputMode::PushToTalk)
                .then(|| p.ptt_key.clone())
                .flatten()
        }) else {
            return;
        };
        let code = ev.code();
        if down {
            if !key.matches(
                &code,
                ev.ctrl_key(),
                ev.alt_key(),
                ev.shift_key(),
                ev.meta_key(),
            ) {
                return;
            }
            if key.conflicts_with_typing() && dom::is_typing_target(ev) {
                return;
            }
            if key.conflicts_with_typing() {
                ev.prevent_default();
            }
            if !ev.repeat() || !self.ptt_held.get_untracked() {
                self.set_ptt(true);
            }
        } else if key.released_by(&code) && self.ptt_held.get_untracked() {
            self.set_ptt(false);
        }
    }

    // ── gateway events ───────────────────────────────────────────────────

    /// Route gateway events (called for every event by the client hook).
    /// `media_base` is the instance origin used for soundboard clips.
    pub fn handle_event(&self, ev: &Event, media_base: &str) {
        match ev {
            Event::Ready(r) => self.me.set(r.user.profile.user.id),
            Event::VoiceReady(info) => {
                self.joined_here.set(true);
                let opts = JoinOptions::from_ready(info, self.me.get_untracked());
                // A (re)join restarts the media session: local captures end.
                // The camera can be restarted; screen capture needs a gesture.
                let restart_video = self.caps.get_untracked().video
                    && (self.camera_on.get_untracked() || self.video_on_join.get_untracked());
                let was_streaming = self.screen_on.get_untracked()
                    || self.pending.get_untracked() == Some(TrackKind::ScreenVideo);
                self.video_on_join.set(false);
                self.camera_on.set(false);
                self.screen_on.set(false);
                self.screen_audio.set(false);
                self.pending.set(None);
                self.watching.set(vec![]);
                self.sent_quality.set_value(HashMap::new());
                self.apply_prefs(None);
                let (muted, deaf) = (self.muted.get_untracked(), self.deafened.get_untracked());
                self.with_engine(|e| {
                    e.set_mute(muted || deaf);
                    e.set_deaf(deaf);
                    e.join(opts);
                });
                if was_streaming && let Some(ctx) = self.ctx.get_value() {
                    self.send_media_flags(&ctx, None, Some(false));
                }
                self.warn_audio();
                if restart_video {
                    // `self_video` is sent once the camera track is live.
                    self.pending.set(Some(TrackKind::Video));
                    let device = self.prefs.with_untracked(|p| p.video_device.clone());
                    self.with_engine(|e| e.start_video(device));
                }
            }
            Event::VoiceSignal(sig) => {
                let sig = sig.clone();
                self.with_engine(|e| e.handle_signal(sig));
            }
            Event::VoiceStateUpdate(v)
                if v.user_id == self.me.get_untracked() && v.channel_id.is_none() =>
            {
                let kicked = !self.leaving.get_untracked() && self.is_joined();
                self.with_engine(|e| e.leave());
                self.reset_session_state();
                self.leaving.set(false);
                if kicked && let Some(ctx) = self.ctx.get_value() {
                    ctx.toaster.info(crate::t!("voice.disconnected"));
                }
                if self.engine_swap_pending.get_untracked()
                    && let Some(ctx) = self.ctx.get_value()
                {
                    self.reselect_engine(&ctx);
                }
            }
            Event::SoundboardPlay {
                key,
                volume,
                user_id,
                ..
            } => {
                if !self
                    .prefs
                    .with_untracked(|p| p.plays_soundboard_from(*user_id))
                {
                    return;
                }
                let url = miackalvin_proto::routes::media_url(media_base, key);
                let volume = *volume;
                let engine = self.engine;
                leptos::task::spawn_local(async move {
                    if let Some(bytes) = crate::platform::fetch_bytes(&url).await {
                        engine.with_value(|e| {
                            if let Some(e) = e {
                                e.play_clip(bytes, volume);
                            }
                        });
                    }
                });
            }
            _ => {}
        }
    }
}
