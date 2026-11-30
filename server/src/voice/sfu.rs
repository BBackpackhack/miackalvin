//! SFU-backed voice: [`BasicVoice`] does voice states, permission checks and
//! broadcasts; this layer mirrors every resulting state into the media SFU
//! (`miackalvin-sfu`) and relays signalling between gateway sessions and
//! the SFU.
//!
//! After every state-changing call the user's voice state is reconciled
//! with the SFU: joined channel → SFU room, gateway session → participant,
//! `mute`/`self_mute`/`suppress` → audio dropped, `video`/`streaming` →
//! camera/screen publish permission (STREAM is enforced by `BasicVoice`),
//! `deaf`/`self_deaf` → no audio forwarded to the user.

use super::VoiceService;
use super::basic::{BasicVoice, Connected};
use crate::bus::Target;
use crate::config::VoiceConfig;
use crate::state::AppState;
use async_trait::async_trait;
use dashmap::DashMap;
use miackalvin_proto::gateway::{Event, UpdateVoiceState};
use miackalvin_proto::models::{VoiceSignal, VoiceState};
use miackalvin_proto::*;
use miackalvin_sfu::{ParticipantId, Publish, Sfu, SfuConfig, SfuEvent};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedReceiver;

/// Reject signalling payloads larger than this.
const MAX_SDP_BYTES: usize = 64 * 1024;
const MAX_CANDIDATE_BYTES: usize = 1024;

#[derive(Clone, Debug, PartialEq)]
struct Media {
    id: ParticipantId,
    room: ChannelId,
    publish: Publish,
    deaf: bool,
}

struct Inner {
    basic: BasicVoice,
    sfu: Sfu,
    /// The SFU participant currently mirrored for each user.
    media: DashMap<UserId, Media>,
    /// Serialises reconciliation so concurrent ops for a user can't interleave.
    sync: tokio::sync::Mutex<()>,
    events: Mutex<Option<UnboundedReceiver<SfuEvent>>>,
}

pub struct SfuVoice {
    inner: Arc<Inner>,
}

impl SfuVoice {
    /// Bind the SFU's UDP socket and start it.
    pub fn start(cfg: &VoiceConfig) -> anyhow::Result<Self> {
        let (sfu, events) = Sfu::start(SfuConfig {
            bind: cfg.udp_bind,
            public_ip: cfg.public_ip,
            ..Default::default()
        })
        .map_err(|e| anyhow::anyhow!("voice SFU failed to start on {}: {e}", cfg.udp_bind))?;
        Ok(Self {
            inner: Arc::new(Inner {
                basic: BasicVoice::new(),
                sfu,
                media: DashMap::new(),
                sync: tokio::sync::Mutex::new(()),
                events: Mutex::new(Some(events)),
            }),
        })
    }

    /// The SFU handle (stats / inspection).
    pub fn sfu(&self) -> &Sfu {
        &self.inner.sfu
    }

    /// Start relaying SFU output to gateway sessions (once; needs the state).
    fn ensure_forwarder(&self, state: &AppState) {
        let rx = match self.inner.events.lock() {
            Ok(mut g) => g.take(),
            Err(_) => None,
        };
        let Some(mut rx) = rx else {
            return;
        };
        let state = state.clone();
        let inner = self.inner.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    SfuEvent::Signal { to, signal } => {
                        state
                            .dispatch(
                                Target::GatewaySession(to.session),
                                Event::VoiceSignal(signal),
                            )
                            .await;
                    }
                    SfuEvent::Connected(id) => {
                        tracing::debug!(user = %id.user, "voice media connected");
                    }
                    SfuEvent::TimedOut(id) => {
                        tracing::info!(user = %id.user, "voice media timed out; disconnecting");
                        inner.media.remove_if(&id.user, |_, m| m.id == id);
                        let owns = inner
                            .basic
                            .users
                            .get(&id.user)
                            .is_some_and(|c| c.gw_session == id.session);
                        if owns {
                            inner.basic.leave(&state, id.user).await;
                        }
                    }
                }
            }
        });
    }
}

impl Inner {
    /// Mirror `user`'s voice state into the SFU.
    async fn sync_user(&self, user: UserId) {
        let _guard = self.sync.lock().await;
        let current: Option<Connected> = self.basic.users.get(&user).map(|c| c.clone());
        let prev: Option<Media> = self.media.get(&user).map(|m| m.clone());
        let Some(conn) = current else {
            if let Some(p) = prev {
                self.media.remove(&user);
                let _ = self.sfu.leave(p.id).await;
            }
            return;
        };
        let Some(room) = conn.state.channel_id else {
            return;
        };
        let id = ParticipantId::new(user, conn.gw_session.clone());
        let vs = &conn.state;
        let publish = Publish {
            audio: !(vs.mute || vs.self_mute || vs.suppress),
            video: vs.video,
            screen: vs.streaming,
        };
        let deaf = vs.deaf || vs.self_deaf;
        let want = Media {
            id: id.clone(),
            room,
            publish,
            deaf,
        };
        if prev.as_ref() == Some(&want) {
            return;
        }
        let same_participant = prev.as_ref().is_some_and(|p| p.id == id && p.room == room);
        if !same_participant {
            if let Some(p) = &prev {
                let _ = self.sfu.leave(p.id.clone()).await;
            }
            if let Err(e) = self.sfu.join(room, id.clone()).await {
                tracing::warn!(?e, "SFU join failed");
                self.media.remove(&user);
                return;
            }
        }
        let _ = self.sfu.set_publish(id.clone(), publish).await;
        let _ = self.sfu.set_deaf(id, deaf).await;
        self.media.insert(user, want);
    }
}

#[async_trait]
impl VoiceService for SfuVoice {
    async fn update_voice_state(
        &self,
        state: &AppState,
        gw_session: String,
        user: UserId,
        req: UpdateVoiceState,
    ) -> anyhow::Result<()> {
        self.ensure_forwarder(state);
        let res = self
            .inner
            .basic
            .update_voice_state(state, gw_session, user, req)
            .await;
        self.inner.sync_user(user).await;
        res
    }

    async fn signal(
        &self,
        state: &AppState,
        gw_session: String,
        user: UserId,
        sig: VoiceSignal,
    ) -> anyhow::Result<()> {
        self.ensure_forwarder(state);
        // Only the gateway session that owns the voice connection may signal.
        let Some(id) = self
            .inner
            .media
            .get(&user)
            .map(|m| m.id.clone())
            .filter(|id| id.session == gw_session)
        else {
            return Ok(());
        };
        let sfu = &self.inner.sfu;
        let res = match sig {
            VoiceSignal::Offer { sdp } if sdp.len() <= MAX_SDP_BYTES => {
                sfu.handle_offer(id, sdp).await
            }
            VoiceSignal::ClientAnswer { sdp } if sdp.len() <= MAX_SDP_BYTES => {
                sfu.handle_answer(id, sdp).await
            }
            VoiceSignal::Candidate { candidate, .. } if candidate.len() <= MAX_CANDIDATE_BYTES => {
                sfu.handle_candidate(id, candidate).await
            }
            // Client → server: declares which of the client's own mids carry what.
            VoiceSignal::TrackMap { tracks } => {
                sfu.declare_tracks(
                    id,
                    tracks
                        .into_iter()
                        .take(16)
                        .map(|t| (t.mid, t.kind))
                        .collect(),
                )
                .await
            }
            VoiceSignal::WatchStream { user_id, watch } => {
                sfu.watch_stream(id, user_id, watch).await
            }
            VoiceSignal::SetVideoQuality { user_id, quality } => {
                sfu.set_video_quality(id, user_id, quality).await
            }
            // Oversized payloads and server → client messages are ignored.
            _ => Ok(()),
        };
        if let Err(e) = res {
            tracing::debug!(%e, %user, "voice signal rejected");
        }
        Ok(())
    }

    fn guild_voice_states(&self, guild: GuildId) -> Vec<VoiceState> {
        self.inner.basic.guild_voice_states(guild)
    }

    fn user_voice_state(&self, user: UserId) -> Option<VoiceState> {
        self.inner.basic.user_voice_state(user)
    }

    async fn moderate(
        &self,
        state: &AppState,
        guild: GuildId,
        target: UserId,
        mute: Option<bool>,
        deaf: Option<bool>,
        channel: Option<Option<ChannelId>>,
        suppress: Option<bool>,
    ) -> anyhow::Result<()> {
        self.ensure_forwarder(state);
        let res = self
            .inner
            .basic
            .moderate(state, guild, target, mute, deaf, channel, suppress)
            .await;
        self.inner.sync_user(target).await;
        res
    }

    async fn request_to_speak(
        &self,
        state: &AppState,
        user: UserId,
        raise: bool,
    ) -> anyhow::Result<()> {
        let res = self.inner.basic.request_to_speak(state, user, raise).await;
        self.inner.sync_user(user).await;
        res
    }

    async fn session_closed(&self, state: &AppState, gw_session: &str, user: UserId) {
        if gw_session.is_empty() {
            // Registry sweep (user fully offline): drop the voice connection
            // if its gateway session no longer exists.
            let stale = self
                .inner
                .basic
                .users
                .get(&user)
                .is_some_and(|c| state.registry.session(&c.gw_session).is_none());
            if stale {
                self.inner.basic.leave(state, user).await;
            }
        } else {
            self.inner
                .basic
                .session_closed(state, gw_session, user)
                .await;
        }
        self.inner.sync_user(user).await;
    }

    fn connected_count(&self) -> usize {
        self.inner.basic.connected_count()
    }
}
