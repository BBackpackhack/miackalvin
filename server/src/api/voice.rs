//! REST voice moderation: server mute/deafen, move/disconnect, stage
//! speaker management and raise-hand.

use super::{Json, Path, no_content};
use crate::auth::Auth;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::patch;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;

pub fn router() -> Router<AppState> {
    Router::new().route(r::GUILD_VOICE_STATE, patch(update_voice_state))
}

async fn update_voice_state(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, who)): Path<(GuildId, String)>,
    Json(req): Json<UpdateVoiceStateRequest>,
) -> ApiResult<StatusCode> {
    let me = auth.user_id;
    let target = if who == "@me" {
        me
    } else {
        who.parse::<UserId>()
            .map_err(|_| ApiError::not_found("user"))?
    };
    let is_self = target == me;
    state.perms.guild(me, g).await?;
    let vs = state
        .voice
        .user_voice_state(target)
        .filter(|v| v.guild_id == Some(g) && v.channel_id.is_some())
        .ok_or_else(|| ApiError::bad_request("that user isn't connected to voice here"))?;
    let current = vs.channel_id.ok_or_else(ApiError::internal)?;
    let here = state.perms.channel(me, current).await?;
    state.ratelimit.enforce(
        &format!("voice-mod:{me}"),
        crate::ratelimit::quotas::GENERAL_WRITE,
    )?;

    if req.mute.is_some() {
        here.require(Permissions::MUTE_MEMBERS)?;
    }
    if req.deaf.is_some() {
        here.require(Permissions::DEAFEN_MEMBERS)?;
    }
    let stage = here.kind == ChannelKind::Stage;
    if let Some(s) = req.suppress {
        if !stage {
            return Err(ApiError::field(
                "suppress",
                "only stage channels have speakers",
            ));
        }
        // Moving yourself to the audience is always allowed; anything else needs MUTE_MEMBERS.
        if !(is_self && s) {
            here.require(Permissions::MUTE_MEMBERS)?;
        }
    }
    if let Some(raise) = req.request_to_speak {
        if !is_self {
            return Err(ApiError::forbidden("you can only raise your own hand"));
        }
        if !stage {
            return Err(ApiError::field(
                "request_to_speak",
                "only stage channels have raised hands",
            ));
        }
        if raise {
            here.require(Permissions::REQUEST_TO_SPEAK)?;
        }
    }
    let channel = match &req.channel_id {
        Patch::Keep => None,
        Patch::Clear => {
            if !is_self {
                here.require(Permissions::MOVE_MEMBERS)?;
            }
            Some(None)
        }
        Patch::Set(dest) => {
            let kind = db::channel_kind_in_guild(&state.db, g, *dest).await?;
            if !kind.is_some_and(|k| k.is_voice()) {
                return Err(ApiError::field(
                    "channel_id",
                    "must be a voice channel in this guild",
                ));
            }
            if !is_self {
                here.require(Permissions::MOVE_MEMBERS)?;
                let there = state
                    .perms
                    .channel(me, *dest)
                    .await
                    .map_err(|_| ApiError::field("channel_id", "unknown channel"))?;
                there.require(Permissions::MOVE_MEMBERS)?;
            }
            let can_connect = state
                .perms
                .channel(target, *dest)
                .await
                .is_ok_and(|a| a.has(Permissions::CONNECT));
            if !can_connect {
                return Err(ApiError::forbidden(
                    "that user can't connect to the destination channel",
                ));
            }
            Some(Some(*dest))
        }
    };

    if req.mute.is_some() || req.deaf.is_some() || req.suppress.is_some() || channel.is_some() {
        state
            .voice
            .moderate(&state, g, target, req.mute, req.deaf, channel, req.suppress)
            .await?;
    }
    if let Some(raise) = req.request_to_speak {
        state.voice.request_to_speak(&state, target, raise).await?;
    }

    if !is_self {
        if req.mute.is_some() || req.deaf.is_some() {
            db::audit(
                &state.db,
                g,
                Some(me),
                AuditAction::MemberServerMute,
                Some(target.to_string()),
                serde_json::json!({ "mute": req.mute, "deaf": req.deaf }),
                None,
            )
            .await?;
        }
        match channel {
            Some(Some(dest)) => {
                db::audit(
                    &state.db,
                    g,
                    Some(me),
                    AuditAction::MemberMove,
                    Some(target.to_string()),
                    serde_json::json!({ "channel_id": { "old": current, "new": dest } }),
                    None,
                )
                .await?;
            }
            Some(None) => {
                db::audit(
                    &state.db,
                    g,
                    Some(me),
                    AuditAction::MemberDisconnect,
                    Some(target.to_string()),
                    serde_json::json!({ "channel_id": { "old": current, "new": null } }),
                    None,
                )
                .await?;
            }
            None => {}
        }
    }
    Ok(no_content())
}
