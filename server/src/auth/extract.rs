//! `Auth` extractor: accepts `Authorization: Bearer mk_…` / `Bot mk_…`, or the
//! `mk_session` HttpOnly cookie. Cookie auth requires a matching
//! `X-CSRF-Token` header (double-submit) on state-changing methods.

use super::session::{self, SessionRow};
use crate::error::ApiError;
use crate::state::AppState;
use axum::extract::FromRequestParts;
use axum::http::Method;
use axum::http::request::Parts;
use miackalvin_proto::models::UserFlags;
use miackalvin_proto::{DeviceId, SessionId, UserId};

pub const SESSION_COOKIE: &str = "mk_session";
pub const CSRF_COOKIE: &str = "mk_csrf";
pub const CSRF_HEADER: &str = "x-csrf-token";

#[derive(Clone, Debug)]
pub struct Auth {
    pub user_id: UserId,
    pub session_id: SessionId,
    pub device_id: Option<DeviceId>,
    pub flags: UserFlags,
}

impl Auth {
    pub fn is_admin(&self) -> bool {
        self.flags.contains(UserFlags::INSTANCE_ADMIN)
    }
    pub fn is_bot(&self) -> bool {
        self.flags.contains(UserFlags::BOT)
    }
    pub fn require_admin(&self) -> Result<(), ApiError> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(ApiError::forbidden("instance admin only"))
        }
    }
    pub fn require_human(&self) -> Result<(), ApiError> {
        if self.is_bot() {
            Err(ApiError::forbidden("bots cannot do this"))
        } else {
            Ok(())
        }
    }
}

impl From<SessionRow> for Auth {
    fn from(s: SessionRow) -> Self {
        Self {
            user_id: s.user_id,
            session_id: s.session_id,
            device_id: s.device_id,
            flags: s.flags,
        }
    }
}

fn cookie(parts: &Parts, name: &str) -> Option<String> {
    parts
        .headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

/// Pull the raw token out of the request (and enforce CSRF for cookie auth).
pub(crate) fn token_from_parts(parts: &Parts) -> Result<Option<String>, ApiError> {
    if let Some(h) = parts.headers.get(axum::http::header::AUTHORIZATION) {
        let v = h.to_str().map_err(|_| ApiError::unauthorized())?;
        let tok = v
            .strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("Bot "))
            .ok_or_else(ApiError::unauthorized)?;
        return Ok(Some(tok.trim().to_string()));
    }
    if let Some(tok) = cookie(parts, SESSION_COOKIE) {
        let safe = matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS);
        if !safe {
            let header = parts.headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok());
            let c = cookie(parts, CSRF_COOKIE);
            match (header, c) {
                (Some(h), Some(c))
                    if crate::util::ct_eq(h.as_bytes(), c.as_bytes()) && !h.is_empty() => {}
                _ => return Err(ApiError::forbidden("CSRF token missing or invalid")),
            }
        }
        return Ok(Some(tok));
    }
    Ok(None)
}

impl FromRequestParts<AppState> for Auth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        if let Some(a) = parts.extensions.get::<Auth>() {
            return Ok(a.clone());
        }
        let token = token_from_parts(parts)?.ok_or_else(ApiError::unauthorized)?;
        let s = session::lookup(state, &token)
            .await?
            .ok_or_else(ApiError::unauthorized)?;
        let auth = Auth::from(s);
        parts.extensions.insert(auth.clone());
        Ok(auth)
    }
}

/// Optional authentication (public routes that personalise when logged in).
pub struct MaybeAuth(pub Option<Auth>);

impl FromRequestParts<AppState> for MaybeAuth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        match Auth::from_request_parts(parts, state).await {
            Ok(a) => Ok(MaybeAuth(Some(a))),
            Err(e) if e.code() == miackalvin_proto::ErrorCode::Unauthorized => Ok(MaybeAuth(None)),
            Err(e) => Err(e),
        }
    }
}
