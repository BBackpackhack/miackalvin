//! REST API. Each submodule exposes `router()`; paths come from
//! `miackalvin_proto::routes` so client and server can never disagree.
//!
//! Module ownership (keep edits inside your module; shared helpers live in
//! `crate::db`, `crate::perms`, `crate::media`):
//! * accounts: `auth`, `users`, `instance`
//! * community core: `guilds`, `channels`, `roles`, `members`, `invites`,
//!   `moderation`, `messages`, `reactions`, `threads`, `polls`, `social`, `voice`
//! * features: `uploads`, `expressions`, `gifs`, `events`, `onboarding`,
//!   `automod`, `reports`, `webhooks`, `applications`, `e2ee`, `admin`,
//!   `discovery`, `search`, `webauthn`, `embeds`

pub mod admin;
pub mod applications;
pub mod auth;
pub mod automod;
pub mod channels;
pub mod discovery;
pub mod e2ee;
pub mod embeds;
pub mod events;
pub mod expressions;
pub mod gifs;
pub mod guilds;
pub mod instance;
pub mod invites;
pub mod members;
pub mod messages;
pub mod moderation;
pub mod onboarding;
pub mod polls;
pub mod reactions;
pub mod reports;
pub mod roles;
pub mod search;
pub mod social;
pub mod threads;
pub mod uploads;
pub mod users;
pub mod voice;
pub mod webauthn;
pub mod webhooks;

use crate::state::AppState;
use axum::Router;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use std::net::{IpAddr, SocketAddr};

/// All `/api/v1` routes.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(auth::router())
        .merge(webauthn::router())
        .merge(users::router())
        .merge(instance::router())
        .merge(guilds::router())
        .merge(channels::router())
        .merge(roles::router())
        .merge(members::router())
        .merge(invites::router())
        .merge(moderation::router())
        .merge(messages::router())
        .merge(reactions::router())
        .merge(threads::router())
        .merge(polls::router())
        .merge(social::router())
        .merge(voice::router())
        .merge(uploads::router())
        .merge(expressions::router())
        .merge(gifs::router())
        .merge(events::router())
        .merge(onboarding::router())
        .merge(automod::router())
        .merge(reports::router())
        .merge(webhooks::router())
        .merge(applications::router())
        .merge(e2ee::router())
        .merge(admin::router())
        .merge(discovery::router())
        .merge(search::router())
}

/// Routes outside `/api/v1` (media serving, GIF proxy).
pub fn root_router() -> Router<AppState> {
    Router::new()
        .merge(uploads::media_router())
        .merge(gifs::proxy_router())
}

/// Client IP (honours `X-Forwarded-For` only when `trust_proxy` is set).
#[derive(Clone, Copy, Debug)]
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if state.config.server.trust_proxy {
            if let Some(ip) = parts
                .headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next())
                .and_then(|v| v.trim().parse().ok())
            {
                return Ok(ClientIp(ip));
            }
        }
        let ip = parts
            .extensions
            .get::<axum::extract::ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip())
            .unwrap_or(IpAddr::from([127, 0, 0, 1]));
        Ok(ClientIp(ip))
    }
}

/// JSON body extractor that maps rejections to our error envelope.
pub struct Json<T>(pub T);

impl<T, S> axum::extract::FromRequest<S> for Json<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = crate::ApiError;

    async fn from_request(req: axum::extract::Request, state: &S) -> Result<Self, Self::Rejection> {
        let axum::Json(v) = axum::Json::<T>::from_request(req, state).await?;
        Ok(Json(v))
    }
}

/// Query extractor with our error envelope.
pub struct Query<T>(pub T);

impl<T, S> FromRequestParts<S> for Query<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = crate::ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        axum::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Query(v)| Query(v))
            .map_err(|e| crate::ApiError::bad_request(e.body_text()))
    }
}

/// Path extractor with our error envelope.
pub struct Path<T>(pub T);

impl<T, S> FromRequestParts<S> for Path<T>
where
    T: serde::de::DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = crate::ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(v)| Path(v))
            .map_err(|_| crate::ApiError::not_found("resource"))
    }
}

/// `204 No Content`.
pub fn no_content() -> axum::http::StatusCode {
    axum::http::StatusCode::NO_CONTENT
}
