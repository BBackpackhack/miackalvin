//! Error envelope returned by every failing REST call.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Stable machine-readable error codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    ValidationFailed,
    Unauthorized,
    /// Login succeeded with password but a second factor is required.
    MfaRequired,
    InvalidCredentials,
    Forbidden,
    MissingPermissions,
    NotFound,
    Conflict,
    UsernameTaken,
    RateLimited,
    PayloadTooLarge,
    UnsupportedMediaType,
    RegistrationClosed,
    InviteInvalid,
    Banned,
    TimedOut,
    SlowMode,
    AutomodBlocked,
    Internal,
}

impl ErrorCode {
    pub const fn http_status(self) -> u16 {
        use ErrorCode::*;
        match self {
            BadRequest | ValidationFailed | InviteInvalid => 400,
            Unauthorized | MfaRequired | InvalidCredentials => 401,
            Forbidden | MissingPermissions | RegistrationClosed | Banned | TimedOut
            | AutomodBlocked => 403,
            NotFound => 404,
            Conflict | UsernameTaken => 409,
            PayloadTooLarge => 413,
            UnsupportedMediaType => 415,
            RateLimited | SlowMode => 429,
            Internal => 500,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub code: ErrorCode,
    pub message: String,
    /// Per-field validation messages, keyed by field name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    /// Seconds until a retry may succeed (rate limits / slow mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<f64>,
}

impl ApiErrorBody {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fields: BTreeMap::new(),
            retry_after: None,
        }
    }
}

impl std::fmt::Display for ApiErrorBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiErrorBody {}
