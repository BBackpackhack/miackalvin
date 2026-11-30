//! Voice & video experience.
//!
//! * [`CallView`] — main area for voice / stage channels: responsive video
//!   grid (camera, avatar and Go Live tiles, focus mode, pin, fullscreen,
//!   picture-in-picture), stage layout, optional text chat, control bar.
//! * [`DmCallView`] — DM / group-DM chat with the call docked above it.
//! * [`VoicePanel`] — the "voice connected" box in the sidebar's user panel.
//! * [`SidebarParticipants`] — who's in a voice channel, under its row.
//! * [`DmCallButtons`] — start a voice / video call from a DM header.
//! * [`VoiceOverlayHost`] — participant menus, soundboard, incoming calls.
//!
//! All state lives in [`crate::voice::VoiceCtl`] (`ctx.voice`).

mod call;
mod controls;
mod menu;
mod panel;
mod participants;
mod soundboard;
mod stage;
mod tile;

pub use call::{CallView, DmCallView};
pub use controls::DmCallButtons;
pub use menu::VoiceOverlayHost;
pub use panel::VoicePanel;
pub use participants::{SidebarParticipants, VoiceRowActions, VoiceRowBadge};

use crate::state::AppCtx;
use leptos::prelude::{Get, GetUntracked};
use miackalvin_client_core::store::Slices;
use miackalvin_proto::ChannelId;
use miackalvin_proto::models::ChannelKind;

/// Voice / stage channel → the main area shows [`CallView`] (untracked:
/// a channel's kind never changes).
pub fn is_call_channel(ctx: &AppCtx, channel: ChannelId) -> bool {
    ctx.peek(|s| {
        s.channel(channel)
            .is_some_and(|c| matches!(c.kind, ChannelKind::Voice | ChannelKind::Stage))
    })
}

/// DM / group DM → [`DmCallView`].
pub fn is_private_channel(ctx: &AppCtx, channel: ChannelId) -> bool {
    ctx.peek(|s| s.channel(channel).is_some_and(|c| c.kind.is_private()))
}

/// Join a voice channel (if not already in it) and show its call view.
pub fn join_and_open(ctx: &AppCtx, channel: ChannelId) {
    let (guild, here) = ctx.peek(|s| {
        (
            s.channel(channel).and_then(|c| c.guild_id),
            s.my_voice_state().and_then(|v| v.channel_id) == Some(channel),
        )
    });
    // Also (re)join when the server lists us here without a media session
    // in this tab (after a reload).
    if !here || !ctx.voice.joined_here.get_untracked() {
        ctx.voice.join(ctx, guild, channel);
    }
    ctx.open_channel(channel);
}

/// Users connected to `channel` (tracked).
pub(crate) fn participants(ctx: &AppCtx, channel: ChannelId) -> Vec<miackalvin_proto::UserId> {
    ctx.store(Slices::VOICE, |s| {
        s.voice_participants(channel)
            .iter()
            .map(|v| v.user_id)
            .collect()
    })
}

/// Are we connected to `channel` with media in this tab? (tracked)
pub(crate) fn in_channel(ctx: &AppCtx, channel: ChannelId) -> bool {
    ctx.voice.current_channel(ctx) == Some(channel) && ctx.voice.joined_here.get()
}
