//! API error type. Every handler returns `ApiResult<T>`; errors render as
//! [`ApiErrorBody`] JSON with the matching HTTP status. Internal errors are
//! logged with full detail but only a generic message reaches the client.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use miackalvin_proto::{ApiErrorBody, ErrorCode, Permissions};

#[derive(Debug)]
pub struct ApiError(pub Box<ApiErrorBody>);

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(code: ErrorCode, msg: impl Into<String>) -> Self {
        Self(Box::new(ApiErrorBody::new(code, msg)))
    }
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadRequest, msg)
    }
    pub fn unauthorized() -> Self {
        Self::new(ErrorCode::Unauthorized, "authentication required")
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Forbidden, msg)
    }
    pub fn missing(perms: Permissions) -> Self {
        let names: Vec<_> = perms.iter_names().map(|(n, _)| n).collect();
        Self::new(
            ErrorCode::MissingPermissions,
            format!("missing permissions: {}", names.join(", ")),
        )
    }
    pub fn not_found(what: &str) -> Self {
        Self::new(ErrorCode::NotFound, format!("unknown {what}"))
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, msg)
    }
    pub fn internal() -> Self {
        Self::new(ErrorCode::Internal, "internal server error")
    }
    pub fn rate_limited(retry_after: f64) -> Self {
        let mut e = Self::new(ErrorCode::RateLimited, "you are being rate limited");
        e.0.retry_after = Some(retry_after);
        e
    }
    pub fn too_large(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::PayloadTooLarge, msg)
    }
    /// Single-field validation error.
    pub fn field(field: &str, msg: impl Into<String>) -> Self {
        let mut e = Self::new(ErrorCode::ValidationFailed, "validation failed");
        e.0.fields.insert(field.to_string(), msg.into());
        e
    }
    pub fn with_retry_after(mut self, secs: f64) -> Self {
        self.0.retry_after = Some(secs);
        self
    }
    pub fn code(&self) -> ErrorCode {
        self.0.code
    }
}

/// Collects multiple field errors.
#[derive(Default)]
pub struct Validator(Vec<(String, String)>);

impl Validator {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn check(&mut self, field: &str, r: Result<(), impl Into<String>>) -> &mut Self {
        if let Err(e) = r {
            self.0.push((field.to_string(), e.into()));
        }
        self
    }
    pub fn fail(&mut self, field: &str, msg: impl Into<String>) -> &mut Self {
        self.0.push((field.to_string(), msg.into()));
        self
    }
    pub fn finish(&mut self) -> ApiResult<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut e = ApiError::new(ErrorCode::ValidationFailed, "validation failed");
        for (k, v) in self.0.drain(..) {
            e.0.fields.insert(k, v);
        }
        Err(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.code.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut resp = (status, Json(&*self.0)).into_response();
        if let Some(ra) = self.0.retry_after {
            if let Ok(v) = format!("{}", ra.ceil() as u64).parse() {
                resp.headers_mut().insert("retry-after", v);
            }
        }
        resp
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        if let sqlx::Error::RowNotFound = e {
            return ApiError::not_found("resource");
        }
        if let Some(db) = e.as_database_error() {
            if db.is_unique_violation() {
                return ApiError::conflict("already exists");
            }
            if db.is_foreign_key_violation() {
                return ApiError::bad_request("referenced resource does not exist");
            }
        }
        tracing::error!(error = %e, "database error");
        ApiError::internal()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!(error = ?e, "internal error");
        ApiError::internal()
    }
}

impl From<axum::extract::rejection::JsonRejection> for ApiError {
    fn from(e: axum::extract::rejection::JsonRejection) -> Self {
        ApiError::bad_request(e.body_text())
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
