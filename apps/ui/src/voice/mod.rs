//! Voice facade.
//!
//! The UI talks only to [`VoiceCtl`]; the media engine (`crates/voice-web`'s
//! `WebVoiceEngine`, shared by web and desktop) plugs in behind the
//! [`VoiceEngine`] trait via [`VoiceCtl::install_engine`]. Without an engine
//! ([`NullEngine`]) joining still works at the signalling level: the gateway
//! `UpdateVoiceState` is sent and participants show up from voice states,
//! but no audio flows.
//!
//! Wiring contract (matches `voice-api`):
//! * join: send `UpdateVoiceState{channel_id}`; on `VOICE_READY` call
//!   [`VoiceEngine::join`] (from a user gesture where possible)
//! * every gateway `VOICE_SIGNAL` → [`VoiceEngine::handle_signal`]; signals
//!   the engine emits go back through the sink given to
//!   [`VoiceEngine::set_signal_sink`] as `ClientMessage::VoiceSignal`
//! * `SOUNDBOARD_PLAY` → [`VoiceEngine::play_clip`] with the media URL

use crate::state::AppCtx;
use leptos::prelude::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{VoiceJoinInfo, VoiceSignal};
use miackalvin_proto::*;
use std::rc::Rc;

pub trait VoiceEngine {
    /// Human-readable engine name (diagnostics).
    fn name(&self) -> &'static str;
    /// Whether media actually flows (false for [`NullEngine`]).
    fn has_media(&self) -> bool;
    /// Where to send signalling messages produced by the engine.
    fn set_signal_sink(&self, sink: Rc<dyn Fn(VoiceSignal)>);
    fn join(&self, info: &VoiceJoinInfo, me: UserId);
    fn leave(&self);
    fn handle_signal(&self, signal: &VoiceSignal);
    fn set_muted(&self, muted: bool);
    fn set_deafened(&self, deafened: bool);
    /// Push-to-talk key state (desktop global shortcut).
    fn set_ptt(&self, pressed: bool);
    /// Play a soundboard clip from a media URL.
    fn play_clip(&self, url: &str, volume: f32);
    /// Resume audio after the browser blocked autoplay.
    fn resume_audio(&self) {}
}

/// No media: signalling-only placeholder.
pub struct NullEngine;

impl VoiceEngine for NullEngine {
    fn name(&self) -> &'static str {
        "none"
    }
    fn has_media(&self) -> bool {
        false
    }
    fn set_signal_sink(&self, _sink: Rc<dyn Fn(VoiceSignal)>) {}
    fn join(&self, _info: &VoiceJoinInfo, _me: UserId) {}
    fn leave(&self) {}
    fn handle_signal(&self, _signal: &VoiceSignal) {}
    fn set_muted(&self, _muted: bool) {}
    fn set_deafened(&self, _deafened: bool) {}
    fn set_ptt(&self, _pressed: bool) {}
    fn play_clip(&self, _url: &str, _volume: f32) {}
}

#[derive(Clone, Copy)]
pub struct VoiceCtl {
    pub muted: RwSignal<bool>,
    pub deafened: RwSignal<bool>,
    /// Users the SFU reports as speaking.
    pub speaking: RwSignal<Vec<UserId>>,
    pub has_media: RwSignal<bool>,
    engine: StoredValue<Rc<dyn VoiceEngine>, LocalStorage>,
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
            has_media: RwSignal::new(false),
            engine: StoredValue::new_local(Rc::new(NullEngine)),
            me: RwSignal::new(UserId::NIL),
        }
    }

    /// Plug in a media engine.
    pub fn install_engine(&self, ctx: AppCtx, engine: Rc<dyn VoiceEngine>) {
        let sink: Rc<dyn Fn(VoiceSignal)> = Rc::new(move |s| {
            if let Some(g) = ctx.client().and_then(|c| c.gateway()) {
                g.voice_signal(s);
            }
        });
        engine.set_signal_sink(sink);
        self.has_media.set(engine.has_media());
        self.engine.set_value(engine);
    }

    fn with_engine(&self, f: impl FnOnce(&dyn VoiceEngine)) {
        self.engine.with_value(|e| f(e.as_ref()));
    }

    pub fn join(&self, ctx: &AppCtx, guild: Option<GuildId>, channel: ChannelId) {
        if let Some(c) = ctx.client() {
            c.join_voice(
                guild,
                channel,
                self.muted.get_untracked(),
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
    }

    pub fn toggle_mute(&self, ctx: &AppCtx) {
        let m = !self.muted.get_untracked();
        // Unmuting while deafened also undeafens.
        if !m && self.deafened.get_untracked() {
            self.deafened.set(false);
            self.with_engine(|e| e.set_deafened(false));
        }
        self.muted.set(m);
        self.with_engine(|e| e.set_muted(m));
        self.sync(ctx);
    }

    pub fn toggle_deaf(&self, ctx: &AppCtx) {
        let d = !self.deafened.get_untracked();
        self.deafened.set(d);
        self.with_engine(|e| e.set_deafened(d));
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
    pub fn handle_event(&self, ev: &Event) {
        match ev {
            Event::Ready(r) => self.me.set(r.user.profile.user.id),
            Event::VoiceReady(info) => {
                let me = self.me.get_untracked();
                self.with_engine(|e| e.join(info, me));
            }
            Event::VoiceSignal(sig) => {
                if let VoiceSignal::Speaking { users } = sig {
                    self.speaking.set(users.clone());
                }
                self.with_engine(|e| e.handle_signal(sig));
            }
            Event::SoundboardPlay { key, volume, .. } => {
                let url = miackalvin_proto::routes::media_url("", key);
                let v = *volume;
                self.with_engine(|e| e.play_clip(&url, v));
            }
            _ => {}
        }
    }
}
