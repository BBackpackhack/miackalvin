//! Voice facade — the single place the UI talks to voice.
//!
//! [`VoiceCtl`] owns the media engine (`miackalvin_voice_web::WebVoiceEngine`,
//! used by both the web client and the desktop webview) and implements the
//! wiring contract of `miackalvin_voice_api`:
//!
//! * join: `UpdateVoiceState{channel_id}` over the gateway; on `VOICE_READY`
//!   → [`VoiceEngine::join`] with [`JoinOptions::from_ready`]
//! * gateway `VOICE_SIGNAL` → [`VoiceEngine::handle_signal`]; engine
//!   [`EngineEvent::Signal`]s → `ClientMessage::VoiceSignal`
//! * `SOUNDBOARD_PLAY` → fetch `/media/{key}` → [`VoiceEngine::play_clip`]
//! * mute / deafen / push-to-talk → engine + `UpdateVoiceState` flags
//!
//! Engine state (speaking users, remote tracks, connection state) is mirrored
//! into signals so a voice/video UI can render it; [`VoiceCtl::engine`]
//! exposes the engine for `remote_stream` / `local_stream`.

use crate::state::AppCtx;
use leptos::prelude::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::*;
pub use miackalvin_voice_api::{
    ConnectionState as MediaState, EngineEvent, JoinOptions, TrackKind, VoiceEngine,
};
use miackalvin_voice_web::WebVoiceEngine;

#[derive(Clone, Copy)]
pub struct VoiceCtl {
    pub muted: RwSignal<bool>,
    pub deafened: RwSignal<bool>,
    /// Remote users the SFU reports as speaking.
    pub speaking: RwSignal<Vec<UserId>>,
    /// Whether we are currently transmitting.
    pub local_speaking: RwSignal<bool>,
    /// Media engine present and able to do audio.
    pub has_media: RwSignal<bool>,
    pub media_state: RwSignal<MediaState>,
    /// Remote tracks available for rendering (`engine().remote_stream`).
    pub remote_tracks: RwSignal<Vec<(UserId, TrackKind)>>,
    engine: StoredValue<Option<WebVoiceEngine>, LocalStorage>,
    me: RwSignal<UserId>,
}

impl Default for VoiceCtl {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceCtl {
    pub fn new() -> Self {
        Self {
            muted: RwSignal::new(false),
            deafened: RwSignal::new(false),
            speaking: RwSignal::new(vec![]),
            local_speaking: RwSignal::new(false),
            has_media: RwSignal::new(false),
            media_state: RwSignal::new(MediaState::Idle),
            remote_tracks: RwSignal::new(vec![]),
            engine: StoredValue::new_local(None),
            me: RwSignal::new(UserId::NIL),
        }
    }

    /// The media engine (for video elements / previews).
    pub fn engine(&self) -> Option<WebVoiceEngine> {
        self.engine.get_value()
    }

    /// Create the browser engine and pump its events (browser only).
    pub fn install(&self, ctx: AppCtx) {
        if !cfg!(target_arch = "wasm32") {
            return;
        }
        let engine = WebVoiceEngine::new();
        self.has_media.set(engine.capabilities().audio);
        let events = engine.take_events();
        self.engine.set_value(Some(engine));
        let Some(mut events) = events else { return };
        let this = *self;
        leptos::task::spawn_local(async move {
            use futures::StreamExt;
            while let Some(ev) = events.next().await {
                this.on_engine_event(&ctx, ev);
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
            EngineEvent::ConnectionState(s) => self.media_state.set(s),
            EngineEvent::LocalSpeaking(b) => self.local_speaking.set(b),
            EngineEvent::Speaking(users) => self.speaking.set(users),
            EngineEvent::RemoteTrackAdded { user_id, kind } => self.remote_tracks.update(|t| {
                if !t.contains(&(user_id, kind)) {
                    t.push((user_id, kind));
                }
            }),
            EngineEvent::RemoteTrackRemoved { user_id, kind } => self
                .remote_tracks
                .update(|t| t.retain(|x| *x != (user_id, kind))),
            EngineEvent::Error(e) => ctx.toaster.error("Voice", e),
            EngineEvent::LocalTrackStarted(_)
            | EngineEvent::LocalTrackStopped(_)
            | EngineEvent::Devices(_) => {}
        }
    }

    fn with_engine(&self, f: impl FnOnce(&WebVoiceEngine)) {
        self.engine.with_value(|e| {
            if let Some(e) = e {
                f(e)
            }
        });
    }

    /// Join (or move to) a voice channel. Call from a user gesture so the
    /// browser lets audio play.
    pub fn join(&self, ctx: &AppCtx, guild: Option<GuildId>, channel: ChannelId) {
        self.with_engine(|e| e.resume_audio());
        if let Some(c) = ctx.client() {
            c.join_voice(
                guild,
                channel,
                self.muted.get_untracked() || self.deafened.get_untracked(),
                self.deafened.get_untracked(),
            );
        }
    }

    pub fn leave(&self, ctx: &AppCtx) {
        if let Some(c) = ctx.client() {
            c.leave_voice();
        }
        self.with_engine(|e| e.leave());
        self.speaking.set(vec![]);
        self.remote_tracks.set(vec![]);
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

    pub fn set_ptt(&self, pressed: bool) {
        self.with_engine(|e| e.set_ptt(pressed));
    }

    fn sync(&self, ctx: &AppCtx) {
        if let Some(c) = ctx.client() {
            c.set_voice_flags(
                self.muted.get_untracked() || self.deafened.get_untracked(),
                self.deafened.get_untracked(),
            );
        }
    }

    /// Route gateway events (called for every event by the client hook).
    /// `media_base` is the instance origin used for soundboard clips.
    pub fn handle_event(&self, ev: &Event, media_base: &str) {
        match ev {
            Event::Ready(r) => self.me.set(r.user.profile.user.id),
            Event::VoiceReady(info) => {
                let opts = JoinOptions::from_ready(info, self.me.get_untracked());
                self.with_engine(|e| e.join(opts));
            }
            Event::VoiceSignal(sig) => {
                let sig = sig.clone();
                self.with_engine(|e| e.handle_signal(sig));
            }
            Event::VoiceStateUpdate(v)
                if v.user_id == self.me.get_untracked() && v.channel_id.is_none() =>
            {
                self.with_engine(|e| e.leave());
                self.speaking.set(vec![]);
                self.remote_tracks.set(vec![]);
            }
            Event::SoundboardPlay { key, volume, .. } => {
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
