//! Client error type shared by HTTP, gateway and storage layers.

use miackalvin_proto::{ApiErrorBody, ErrorCode};

pub type Result<T, E = ClientError> = std::result::Result<T, E>;

#[derive(Clone, Debug, thiserror::Error)]
pub enum ClientError {
    /// The server answered with an error envelope.
    #[error("{body} (HTTP {status})")]
    Api { status: u16, body: ApiErrorBody },
    /// Transport failure (DNS, TLS, connection reset, fetch rejected…).
    #[error("network error: {0}")]
    Network(String),
    /// The response could not be decoded into the expected type.
    #[error("decode error: {0}")]
    Decode(String),
    /// Request could not be encoded (should not happen for proto types).
    #[error("encode error: {0}")]
    Encode(String),
    /// Gateway connection failure.
    #[error("gateway: {0}")]
    Gateway(String),
    /// End-to-end encryption is unavailable or failed.
    #[error("e2ee: {0}")]
    E2ee(String),
    /// Local storage / keychain failure.
    #[error("storage: {0}")]
    Storage(String),
    /// The operation is not possible in the current state (e.g. not logged in).
    #[error("{0}")]
    State(String),
}

impl ClientError {
    /// HTTP status for API errors.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Machine-readable error code for API errors.
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Api { body, .. } => Some(body.code),
            _ => None,
        }
    }

    pub fn is_not_found(&self) -> bool {
        self.status() == Some(404)
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status() == Some(401)
    }

    /// Whether retrying the same request later may succeed.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Network(_) | Self::Gateway(_) => true,
            Self::Api { status, .. } => *status == 429 || *status >= 500,
            _ => false,
        }
    }

    /// A human-friendly one-line description for toasts.
    pub fn user_message(&self) -> String {
        match self {
            Self::Api { body, .. } => {
                if let Some((field, msg)) = body.fields.iter().next() {
                    format!("{field}: {msg}")
                } else {
                    body.message.clone()
                }
            }
            Self::Network(_) => "Can't reach the server. Check your connection.".into(),
            other => other.to_string(),
        }
    }

    /// Per-field validation messages (for forms).
    pub fn field_errors(&self) -> Vec<(String, String)> {
        match self {
            Self::Api { body, .. } => body
                .fields
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            _ => vec![],
        }
    }
}

impl From<serde_json::Error> for ClientError {
    fn from(e: serde_json::Error) -> Self {
        Self::Decode(e.to_string())
    }
}
