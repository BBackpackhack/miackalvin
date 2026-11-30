//! WebSocket connection lifecycle.

use super::registry::{GatewaySession, Outbound};
use crate::auth::session;
use crate::bus::Target;
use crate::state::AppState;
use axum::extract::ws::{CloseFrame, Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use futures::{SinkExt, StreamExt};
use miackalvin_proto::gateway::{ClientMessage, Encoding, Event, ServerMessage, close, codec};
use miackalvin_proto::limits::{GATEWAY_HEARTBEAT_MS, GATEWAY_MAX_FRAME};
use miackalvin_proto::models::{Presence, Status};
use miackalvin_proto::*;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

#[derive(Deserialize)]
pub struct GatewayQuery {
    #[serde(default)]
    encoding: Encoding,
}

pub async fn gateway_handler(
    State(state): State<AppState>,
    Query(q): Query<GatewayQuery>,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    // Web clients authenticate the socket with the HttpOnly session cookie
    // (sending `token: ""` in Identify). Guard against cross-site WebSocket
    // hijacking by requiring a same-origin `Origin` header in that case.
    let cookie_token = cookie_token(&headers).filter(|_| origin_allowed(&state, &headers));
    ws.max_message_size(GATEWAY_MAX_FRAME)
        .max_frame_size(GATEWAY_MAX_FRAME)
        .on_upgrade(move |socket| async move {
            if let Err(e) = run(state, socket, q.encoding, cookie_token).await {
                tracing::debug!(?e, "gateway connection ended with error");
            }
        })
}

type Tx = futures::stream::SplitSink<WebSocket, WsMessage>;

async fn send(tx: &mut Tx, enc: Encoding, msg: &ServerMessage) -> anyhow::Result<()> {
    let frame = match codec::encode(enc, msg)? {
        codec::Frame::Text(t) => WsMessage::Text(t.into()),
        codec::Frame::Binary(b) => WsMessage::Binary(b.into()),
    };
    tx.send(frame).await?;
    Ok(())
}

async fn close_with(tx: &mut Tx, code: u16, reason: &'static str) {
    let _ = tx
        .send(WsMessage::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

fn decode(enc: Encoding, msg: &WsMessage) -> Option<Result<ClientMessage, codec::CodecError>> {
    match (enc, msg) {
        (_, WsMessage::Text(t)) => Some(codec::decode_text(t.as_str())),
        (Encoding::Msgpack, WsMessage::Binary(b)) => Some(codec::decode_binary(b)),
        _ => None,
    }
}

fn cookie_token(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == crate::auth::SESSION_COOKIE)
        .map(|(_, v)| v.to_string())
}

fn origin_allowed(state: &AppState, headers: &axum::http::HeaderMap) -> bool {
    let Some(origin) = headers
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let public = url::Url::parse(&state.config.server.public_url)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default();
    origin == public || state.config.server.cors_origins.iter().any(|o| o == origin)
}

fn effective_token(given: &str, cookie: &Option<String>) -> Option<String> {
    if given.is_empty() || given == "cookie" {
        cookie.clone()
    } else {
        Some(given.to_string())
    }
}

async fn run(
    state: AppState,
    socket: WebSocket,
    enc: Encoding,
    cookie: Option<String>,
) -> anyhow::Result<()> {
    let (mut tx, mut rx) = socket.split();
    send(
        &mut tx,
        enc,
        &ServerMessage::Hello {
            heartbeat_ms: GATEWAY_HEARTBEAT_MS,
            protocol_version: PROTOCOL_VERSION,
        },
    )
    .await?;

    // ── handshake: Identify or Resume within 20s ──
    let first = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(Ok(m)) = rx.next().await {
            if let Some(r) = decode(enc, &m) {
                return Some(r);
            }
            if matches!(m, WsMessage::Close(_)) {
                return None;
            }
        }
        None
    })
    .await
    .ok()
    .flatten();

    let (sess, mut out_rx) = match first {
        Some(Ok(ClientMessage::Identify(id))) => {
            if id.protocol_version != PROTOCOL_VERSION {
                close_with(
                    &mut tx,
                    close::INVALID_VERSION,
                    "unsupported protocol version",
                )
                .await;
                return Ok(());
            }
            let token = effective_token(&id.token, &cookie).unwrap_or_default();
            let Some(s) = session::lookup(&state, &token).await? else {
                close_with(&mut tx, close::AUTH_FAILED, "authentication failed").await;
                return Ok(());
            };
            let guilds: Vec<uuid::Uuid> =
                sqlx::query_scalar("SELECT guild_id FROM members WHERE user_id = $1")
                    .bind(s.user_id.0)
                    .fetch_all(&state.db)
                    .await?;
            let was_online = state.registry.is_online(s.user_id);
            let (sess, out_rx) =
                state
                    .registry
                    .register(s.user_id, s.session_id, guilds.into_iter().map(GuildId));
            let ready =
                match super::ready::build(&state, s.user_id, sess.id.clone(), s.device_id).await {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::error!(?e, "failed to build READY");
                        state.registry.remove(&sess.id);
                        close_with(&mut tx, close::UNKNOWN_ERROR, "failed to load state").await;
                        return Ok(());
                    }
                };
            sess.push(Arc::new(Event::Ready(Box::new(ready))));
            // Presence: restore persisted status unless the client supplied one.
            let presence = match id.presence {
                Some(p) => Presence {
                    user_id: s.user_id,
                    status: p.status,
                    custom_status: p.custom_status,
                    activities: p.activities,
                },
                None => load_presence(&state, s.user_id).await,
            };
            if !was_online || id_presence_changed(&state, &presence) {
                set_presence(&state, presence).await;
            }
            (sess, out_rx)
        }
        Some(Ok(ClientMessage::Resume(r))) => {
            let token = effective_token(&r.token, &cookie).unwrap_or_default();
            let Some(s) = session::lookup(&state, &token).await? else {
                close_with(&mut tx, close::AUTH_FAILED, "authentication failed").await;
                return Ok(());
            };
            match state.registry.resume(&r.session_id, s.session_id, r.seq) {
                Some((sess, out_rx, missed)) => {
                    for (seq, ev) in missed {
                        send(
                            &mut tx,
                            enc,
                            &ServerMessage::Dispatch {
                                seq,
                                event: Box::new((*ev).clone()),
                            },
                        )
                        .await?;
                    }
                    sess.push(Arc::new(Event::Resumed));
                    (sess, out_rx)
                }
                None => {
                    send(
                        &mut tx,
                        enc,
                        &ServerMessage::InvalidSession { resumable: false },
                    )
                    .await?;
                    return Ok(());
                }
            }
        }
        Some(Ok(_)) => {
            close_with(&mut tx, close::NOT_AUTHENTICATED, "identify first").await;
            return Ok(());
        }
        Some(Err(_)) => {
            close_with(&mut tx, close::DECODE_ERROR, "decode error").await;
            return Ok(());
        }
        None => {
            close_with(&mut tx, close::SESSION_TIMED_OUT, "identify timeout").await;
            return Ok(());
        }
    };

    let user = sess.user_id();
    let rl_key = format!("gw:{}", sess.id);
    let heartbeat_deadline = Duration::from_millis(GATEWAY_HEARTBEAT_MS * 2 + 5_000);
    let mut last_heartbeat = tokio::time::Instant::now();
    let mut ticker = tokio::time::interval(Duration::from_secs(5));

    let result: anyhow::Result<()> = loop {
        tokio::select! {
            out = out_rx.recv() => match out {
                Some(Outbound::Dispatch { seq, event }) => {
                    if let Err(e) = send(&mut tx, enc, &ServerMessage::Dispatch { seq, event: Box::new((*event).clone()) }).await {
                        break Err(e);
                    }
                }
                Some(Outbound::Close(code, reason)) => {
                    close_with(&mut tx, code, reason).await;
                    break Ok(());
                }
                None => break Ok(()),
            },
            msg = rx.next() => {
                let Some(Ok(msg)) = msg else { break Ok(()) };
                if matches!(msg, WsMessage::Close(_)) { break Ok(()); }
                let Some(decoded) = decode(enc, &msg) else { continue };
                if state.ratelimit.check(&rl_key, crate::ratelimit::quotas::GATEWAY_FRAME).is_err() {
                    close_with(&mut tx, close::RATE_LIMITED, "rate limited").await;
                    break Ok(());
                }
                match decoded {
                    Ok(ClientMessage::Heartbeat { .. }) => {
                        last_heartbeat = tokio::time::Instant::now();
                        if let Err(e) = send(&mut tx, enc, &ServerMessage::HeartbeatAck).await { break Err(e); }
                    }
                    Ok(ClientMessage::Identify(_)) | Ok(ClientMessage::Resume(_)) => {
                        close_with(&mut tx, close::ALREADY_AUTHENTICATED, "already authenticated").await;
                        break Ok(());
                    }
                    Ok(other) => {
                        if let Err(e) = super_handle(&state, &sess, user, other).await {
                            tracing::debug!(?e, "gateway op failed");
                        }
                    }
                    Err(_) => {
                        close_with(&mut tx, close::DECODE_ERROR, "decode error").await;
                        break Ok(());
                    }
                }
            }
            _ = ticker.tick() => {
                if last_heartbeat.elapsed() > heartbeat_deadline {
                    close_with(&mut tx, close::HEARTBEAT_TIMEOUT, "heartbeat timeout").await;
                    break Ok(());
                }
            }
        }
    };

    drop(out_rx);
    state.registry.mark_disconnected(&sess);
    // Presence goes offline only when the session is swept (after the resume
    // window), see `app::spawn_background`.
    result
}

fn id_presence_changed(state: &AppState, p: &Presence) -> bool {
    state.registry.presence(p.user_id) != *p
}

async fn load_presence(state: &AppState, user: UserId) -> Presence {
    let row: Option<(String, Option<serde_json::Value>)> =
        sqlx::query_as("SELECT status, custom_status FROM users WHERE id = $1")
            .bind(user.0)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
    let (status, custom) = row.unwrap_or_else(|| ("online".into(), None));
    let mut status: Status = crate::db::parse_enum(&status);
    if status == Status::Offline {
        status = Status::Online;
    }
    let custom_status: Option<miackalvin_proto::models::CustomStatus> =
        custom.and_then(|v| serde_json::from_value(v).ok());
    let custom_status =
        custom_status.filter(|c| c.expires_at.is_none_or(|e| e > chrono::Utc::now()));
    Presence {
        user_id: user,
        status,
        custom_status,
        activities: vec![],
    }
}

/// Store + broadcast a presence to everyone who shares a guild, DM or friendship.
pub async fn set_presence(state: &AppState, p: Presence) {
    state.registry.set_presence(p.clone());
    let visible = state.registry.presence(p.user_id);
    let audience = presence_audience(state, p.user_id).await;
    state
        .dispatch(Target::Users(audience), Event::PresenceUpdate(visible))
        .await;
}

/// Users who should see `user`'s presence changes.
pub async fn presence_audience(state: &AppState, user: UserId) -> Vec<UserId> {
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT b.user_id FROM members a JOIN members b ON a.guild_id = b.guild_id WHERE a.user_id = $1
         UNION SELECT other_id FROM relationships WHERE user_id = $1 AND kind = 'friend'
         UNION SELECT r2.user_id FROM channel_recipients r1 JOIN channel_recipients r2 ON r1.channel_id = r2.channel_id WHERE r1.user_id = $1",
    )
    .bind(user.0)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    ids.into_iter()
        .map(UserId)
        .filter(|u| state.registry.is_online(*u))
        .collect()
}

/// Handle post-identify client ops.
async fn super_handle(
    state: &AppState,
    sess: &Arc<GatewaySession>,
    user: UserId,
    msg: ClientMessage,
) -> anyhow::Result<()> {
    match msg {
        ClientMessage::UpdatePresence(p) => {
            let presence = Presence {
                user_id: user,
                status: p.status,
                custom_status: p.custom_status.clone(),
                activities: p.activities,
            };
            sqlx::query("UPDATE users SET status = $2, custom_status = $3 WHERE id = $1")
                .bind(user.0)
                .bind(crate::db::enum_str(&p.status))
                .bind(
                    p.custom_status
                        .map(|c| serde_json::to_value(c).unwrap_or_default()),
                )
                .execute(&state.db)
                .await?;
            set_presence(state, presence).await;
        }
        ClientMessage::Subscribe(sub) => {
            crate::api::members::handle_subscribe(state, sess, user, sub).await?;
        }
        ClientMessage::RequestMembers { guild_id, user_ids } => {
            crate::api::members::handle_request_members(state, sess, user, guild_id, user_ids)
                .await?;
        }
        ClientMessage::UpdateVoiceState(v) => {
            state
                .voice
                .update_voice_state(state, sess.id.clone(), user, v)
                .await?;
        }
        ClientMessage::VoiceSignal(sig) => {
            state
                .voice
                .signal(state, sess.id.clone(), user, sig)
                .await?;
        }
        ClientMessage::Identify(_) | ClientMessage::Resume(_) | ClientMessage::Heartbeat { .. } => {
        }
    }
    Ok(())
}
