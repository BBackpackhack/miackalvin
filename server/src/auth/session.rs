//! Opaque bearer-token sessions. Tokens are 256-bit random values; only their
//! SHA-256 is stored, so a database leak does not leak usable tokens.

use crate::state::AppState;
use miackalvin_proto::models::UserFlags;
use miackalvin_proto::{DeviceId, SessionId, UserId};

pub const TOKEN_PREFIX: &str = "mk_";

#[derive(Clone, Debug)]
pub struct SessionRow {
    pub session_id: SessionId,
    pub user_id: UserId,
    pub device_id: Option<DeviceId>,
    pub flags: UserFlags,
    pub last_seen_at: chrono::DateTime<chrono::Utc>,
}

pub fn new_token() -> String {
    format!("{TOKEN_PREFIX}{}", crate::util::random_token(32))
}

pub fn token_hash(token: &str) -> Vec<u8> {
    crate::util::sha256(token.as_bytes())
}

/// Create a session, returning `(session_id, token)`.
pub async fn create(
    state: &AppState,
    user_id: UserId,
    device_name: &str,
    ip_hint: Option<String>,
    ttl_days: Option<u32>,
) -> sqlx::Result<(SessionId, String)> {
    let id = SessionId::new();
    let token = new_token();
    let ttl = ttl_days.unwrap_or(state.config.security.session_ttl_days) as i64;
    let device_name: String = device_name.chars().take(64).collect();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, device_name, ip_hint, expires_at)
         VALUES ($1, $2, $3, $4, $5, now() + make_interval(days => $6::int))",
    )
    .bind(id.0)
    .bind(user_id.0)
    .bind(token_hash(&token))
    .bind(device_name)
    .bind(ip_hint)
    .bind(ttl as i32)
    .execute(&state.db)
    .await?;
    Ok((id, token))
}

/// Resolve a token to a live session of an enabled, approved user.
pub async fn lookup(state: &AppState, token: &str) -> sqlx::Result<Option<SessionRow>> {
    if !token.starts_with(TOKEN_PREFIX) || token.len() > 128 {
        return Ok(None);
    }
    let row: Option<(
        uuid::Uuid,
        uuid::Uuid,
        Option<uuid::Uuid>,
        i32,
        chrono::DateTime<chrono::Utc>,
    )> = sqlx::query_as(
        "SELECT s.id, s.user_id, s.device_id, u.flags, s.last_seen_at
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND s.expires_at > now()
               AND NOT u.disabled AND u.approved",
    )
    .bind(token_hash(token))
    .fetch_optional(&state.db)
    .await?;
    let Some((sid, uid, did, flags, last_seen)) = row else {
        return Ok(None);
    };
    // Throttled last-seen bump (at most every 5 minutes).
    if chrono::Utc::now() - last_seen > chrono::Duration::minutes(5) {
        let _ = sqlx::query("UPDATE sessions SET last_seen_at = now() WHERE id = $1")
            .bind(sid)
            .execute(&state.db)
            .await;
    }
    Ok(Some(SessionRow {
        session_id: SessionId(sid),
        user_id: UserId(uid),
        device_id: did.map(DeviceId),
        flags: UserFlags::from_bits_truncate(flags as u32),
        last_seen_at: last_seen,
    }))
}

pub async fn revoke(state: &AppState, session_id: SessionId) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE id = $1")
        .bind(session_id.0)
        .execute(&state.db)
        .await?;
    state.registry.disconnect_session(session_id);
    Ok(())
}

/// Revoke all sessions of a user, optionally keeping one.
pub async fn revoke_all(
    state: &AppState,
    user_id: UserId,
    keep: Option<SessionId>,
) -> sqlx::Result<()> {
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "DELETE FROM sessions WHERE user_id = $1 AND ($2::uuid IS NULL OR id <> $2) RETURNING id",
    )
    .bind(user_id.0)
    .bind(keep.map(|k| k.0))
    .fetch_all(&state.db)
    .await?;
    for id in ids {
        state.registry.disconnect_session(SessionId(id));
    }
    Ok(())
}
