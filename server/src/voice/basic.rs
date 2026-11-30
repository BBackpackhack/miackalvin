//! Voice-state tracking without media. Enforces CONNECT/SPEAK, user limits,
//! server mute/deaf, stage suppression; dispatches VOICE_STATE_UPDATE.

use super::VoiceService;
use crate::bus::Target;
use crate::state::AppState;
use async_trait::async_trait;
use dashmap::DashMap;
use miackalvin_proto::gateway::{Event, UpdateVoiceState};
use miackalvin_proto::models::*;
use miackalvin_proto::*;

#[derive(Clone, Debug)]
pub struct Connected {
    pub state: VoiceState,
    pub gw_session: String,
}

#[derive(Default)]
pub struct BasicVoice {
    /// user → connection (one voice connection per user)
    pub users: DashMap<UserId, Connected>,
}

impl BasicVoice {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn in_channel(&self, channel: ChannelId) -> Vec<VoiceState> {
        self.users
            .iter()
            .filter(|c| c.state.channel_id == Some(channel))
            .map(|c| c.state.clone())
            .collect()
    }

    async fn broadcast(&self, state: &AppState, vs: VoiceState) {
        let target = match vs.guild_id {
            Some(g) => Target::Guild(g),
            None => match vs.channel_id {
                Some(c) => Target::Users(
                    crate::db::channel_recipient_ids(&state.db, c)
                        .await
                        .unwrap_or_default(),
                ),
                None => Target::User(vs.user_id),
            },
        };
        state.dispatch(target, Event::VoiceStateUpdate(vs)).await;
    }

    pub fn ice_servers(state: &AppState, user: UserId) -> Vec<IceServer> {
        let v = &state.config.voice;
        let mut out = vec![];
        if !v.stun_urls.is_empty() {
            out.push(IceServer {
                urls: v.stun_urls.clone(),
                username: None,
                credential: None,
            });
        }
        if !v.turn_urls.is_empty() {
            if let Some(secret) = &v.turn_secret {
                // coturn REST API: username = expiry:user, credential = base64(hmac-sha1(secret, username))
                use base64::Engine as _;
                use hmac::{Hmac, Mac};
                let expiry = chrono::Utc::now().timestamp() + 12 * 3600;
                let username = format!("{expiry}:{user}");
                let mut mac =
                    <Hmac<sha1::Sha1> as Mac>::new_from_slice(secret.as_bytes()).expect("hmac");
                mac.update(username.as_bytes());
                let cred =
                    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
                out.push(IceServer {
                    urls: v.turn_urls.clone(),
                    username: Some(username),
                    credential: Some(cred),
                });
            }
        }
        out
    }

    /// Leave voice (if connected) and broadcast.
    pub async fn leave(&self, state: &AppState, user: UserId) {
        if let Some((_, c)) = self.users.remove(&user) {
            let mut vs = c.state;
            vs.channel_id = None;
            vs.streaming = false;
            vs.video = false;
            self.broadcast(state, vs).await;
        }
    }

    /// Join/move after permission checks. Returns the new state.
    pub async fn join(
        &self,
        state: &AppState,
        gw_session: String,
        user: UserId,
        req: &UpdateVoiceState,
        channel: ChannelId,
    ) -> anyhow::Result<Option<VoiceState>> {
        let access = match state.perms.channel(user, channel).await {
            Ok(a) => a,
            Err(_) => return Ok(None),
        };
        if !access.kind.is_voice() || !access.has(Permissions::CONNECT) {
            return Ok(None);
        }
        // user limit
        let limit: Option<i32> =
            sqlx::query_scalar("SELECT user_limit FROM channels WHERE id = $1")
                .bind(channel.0)
                .fetch_one(&state.db)
                .await?;
        if let Some(limit) = limit.filter(|l| *l > 0) {
            let current = self
                .in_channel(channel)
                .iter()
                .filter(|v| v.user_id != user)
                .count();
            if current >= limit as usize && !access.has(Permissions::MOVE_MEMBERS) {
                return Ok(None);
            }
        }
        let prev = self.users.get(&user).map(|c| c.state.clone());
        let (mute, deaf) = prev
            .as_ref()
            .map(|p| (p.mute, p.deaf))
            .unwrap_or((false, false));
        let suppress = access.kind == ChannelKind::Stage && !access.has(Permissions::MUTE_MEMBERS);
        let vs = VoiceState {
            user_id: user,
            guild_id: access.guild_id,
            channel_id: Some(channel),
            session_id: SessionId::NIL,
            self_mute: req.self_mute || !access.has(Permissions::SPEAK),
            self_deaf: req.self_deaf,
            mute,
            deaf,
            streaming: req.self_stream && access.has(Permissions::STREAM),
            video: req.self_video && access.has(Permissions::STREAM),
            suppress: if prev.as_ref().and_then(|p| p.channel_id) == Some(channel) {
                prev.as_ref().is_some_and(|p| p.suppress) && suppress
            } else {
                suppress
            },
            request_to_speak_at: None,
        };
        // Moving between guilds: leave old first.
        if let Some(p) = &prev {
            if p.channel_id != Some(channel) {
                self.leave(state, user).await;
            }
        }
        self.users.insert(
            user,
            Connected {
                state: vs.clone(),
                gw_session: gw_session.clone(),
            },
        );
        self.broadcast(state, vs.clone()).await;
        if prev.as_ref().and_then(|p| p.channel_id) != Some(channel) {
            let bitrate: Option<i32> =
                sqlx::query_scalar("SELECT bitrate FROM channels WHERE id = $1")
                    .bind(channel.0)
                    .fetch_one(&state.db)
                    .await?;
            state
                .dispatch(
                    Target::GatewaySession(gw_session),
                    Event::VoiceReady(VoiceJoinInfo {
                        channel_id: channel,
                        ice_servers: Self::ice_servers(state, user),
                        bitrate: bitrate
                            .map(|b| b as u32)
                            .unwrap_or(state.config.voice.default_bitrate),
                    }),
                )
                .await;
        }
        Ok(Some(vs))
    }
}

#[async_trait]
impl VoiceService for BasicVoice {
    async fn update_voice_state(
        &self,
        state: &AppState,
        gw_session: String,
        user: UserId,
        req: UpdateVoiceState,
    ) -> anyhow::Result<()> {
        match req.channel_id {
            None => self.leave(state, user).await,
            Some(c) => {
                let _ = self.join(state, gw_session, user, &req, c).await?;
            }
        }
        Ok(())
    }

    async fn signal(
        &self,
        _state: &AppState,
        _gw: String,
        _user: UserId,
        _sig: VoiceSignal,
    ) -> anyhow::Result<()> {
        // No media in the basic implementation.
        Ok(())
    }

    fn guild_voice_states(&self, guild: GuildId) -> Vec<VoiceState> {
        self.users
            .iter()
            .filter(|c| c.state.guild_id == Some(guild))
            .map(|c| c.state.clone())
            .collect()
    }

    fn user_voice_state(&self, user: UserId) -> Option<VoiceState> {
        self.users.get(&user).map(|c| c.state.clone())
    }

    async fn moderate(
        &self,
        state: &AppState,
        _guild: GuildId,
        target: UserId,
        mute: Option<bool>,
        deaf: Option<bool>,
        channel: Option<Option<ChannelId>>,
        suppress: Option<bool>,
    ) -> anyhow::Result<()> {
        match channel {
            Some(None) => {
                self.leave(state, target).await;
                return Ok(());
            }
            Some(Some(c)) => {
                let Some(conn) = self.users.get(&target).map(|c| c.clone()) else {
                    return Ok(());
                };
                let req = UpdateVoiceState {
                    guild_id: conn.state.guild_id,
                    channel_id: Some(c),
                    self_mute: conn.state.self_mute,
                    self_deaf: conn.state.self_deaf,
                    self_video: conn.state.video,
                    self_stream: conn.state.streaming,
                };
                self.join(state, conn.gw_session, target, &req, c).await?;
            }
            None => {}
        }
        let updated = {
            let Some(mut c) = self.users.get_mut(&target) else {
                return Ok(());
            };
            if let Some(m) = mute {
                c.state.mute = m;
            }
            if let Some(d) = deaf {
                c.state.deaf = d;
            }
            if let Some(s) = suppress {
                c.state.suppress = s;
                if !s {
                    c.state.request_to_speak_at = None;
                }
            }
            c.state.clone()
        };
        self.broadcast(state, updated).await;
        Ok(())
    }

    async fn request_to_speak(
        &self,
        state: &AppState,
        user: UserId,
        raise: bool,
    ) -> anyhow::Result<()> {
        let updated = {
            let Some(mut c) = self.users.get_mut(&user) else {
                return Ok(());
            };
            c.state.request_to_speak_at = raise.then(chrono::Utc::now);
            c.state.clone()
        };
        self.broadcast(state, updated).await;
        Ok(())
    }

    async fn session_closed(&self, state: &AppState, gw_session: &str, user: UserId) {
        let owns = self
            .users
            .get(&user)
            .is_some_and(|c| c.gw_session == gw_session);
        if owns {
            self.leave(state, user).await;
        }
    }

    fn connected_count(&self) -> usize {
        self.users.len()
    }
}
