//! Voice: voice-state tracking + SFU signalling. The gateway forwards
//! `UpdateVoiceState` / `VoiceSignal` ops to the [`VoiceService`]. The
//! [`basic::BasicVoice`] implementation tracks voice states (join/leave/mute,
//! permission checks, user limits) without media; the SFU-backed
//! implementation layers WebRTC media on top.

pub mod basic;
pub mod sfu;

use crate::state::AppState;
use async_trait::async_trait;
use miackalvin_proto::gateway::UpdateVoiceState;
use miackalvin_proto::models::{VoiceSignal, VoiceState};
use miackalvin_proto::*;

#[async_trait]
pub trait VoiceService: Send + Sync {
    /// Join / leave / move / self-mute etc. for the gateway session `gw_session`.
    async fn update_voice_state(
        &self,
        state: &AppState,
        gw_session: String,
        user: UserId,
        req: UpdateVoiceState,
    ) -> anyhow::Result<()>;
    /// SDP / ICE signalling.
    async fn signal(
        &self,
        state: &AppState,
        gw_session: String,
        user: UserId,
        sig: VoiceSignal,
    ) -> anyhow::Result<()>;
    /// Current voice states in a guild (for GUILD_CREATE).
    fn guild_voice_states(&self, guild: GuildId) -> Vec<VoiceState>;
    /// Voice state of a user, if connected.
    fn user_voice_state(&self, user: UserId) -> Option<VoiceState>;
    /// Moderator actions: server mute/deafen/move/disconnect. `channel = Some(None)` disconnects.
    async fn moderate(
        &self,
        state: &AppState,
        guild: GuildId,
        target: UserId,
        mute: Option<bool>,
        deaf: Option<bool>,
        channel: Option<Option<ChannelId>>,
        suppress: Option<bool>,
    ) -> anyhow::Result<()>;
    /// Stage: raise / lower hand.
    async fn request_to_speak(
        &self,
        state: &AppState,
        user: UserId,
        raise: bool,
    ) -> anyhow::Result<()>;
    /// A gateway session ended for good (after the resume window).
    async fn session_closed(&self, state: &AppState, gw_session: &str, user: UserId);
    /// Number of users currently connected to voice.
    fn connected_count(&self) -> usize;
}
