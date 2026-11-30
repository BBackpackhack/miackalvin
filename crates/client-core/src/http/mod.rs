//! Typed REST client.
//!
//! [`Http`] is a cheap-to-clone handle holding the instance base URL and the
//! credentials. Every route in [`miackalvin_proto::routes`] has a typed helper
//! (see [`api`]), e.g. `http.create_message(channel, &req).await`.
//!
//! Authentication:
//! * [`Credentials::Bearer`] — native and desktop clients (`Authorization: Bearer`).
//! * [`Credentials::Cookie`] — the browser client: the HttpOnly `mk_session`
//!   cookie travels automatically (`credentials: include`) and every
//!   non-GET request carries `X-CSRF-Token` read from the `mk_csrf` cookie.

mod api;
mod interim;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod web;

use crate::error::{ClientError, Result};
pub use interim::{PasskeyInfo, RenamePasskeyRequest};
use miackalvin_proto::rest::{UploadKind, UploadResponse};
use miackalvin_proto::{ApiErrorBody, ErrorCode, routes};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::sync::{Arc, RwLock};

/// How requests authenticate.
#[derive(Clone, PartialEq, Eq, Default)]
pub enum Credentials {
    #[default]
    None,
    Bearer(String),
    /// Browser session cookie + CSRF double-submit header.
    Cookie,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Bearer(_) => f.write_str("Bearer(<redacted>)"),
            Self::Cookie => f.write_str("Cookie"),
        }
    }
}

impl Credentials {
    /// Token to put in the gateway `Identify` (`""` = use the cookie).
    pub fn gateway_token(&self) -> String {
        match self {
            Self::Bearer(t) => t.clone(),
            _ => String::new(),
        }
    }
    pub fn is_authenticated(&self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

/// Raw HTTP response handed back by a backend.
pub(crate) struct RawResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Payload for `POST /uploads`.
pub struct UploadFile {
    pub filename: String,
    pub content_type: String,
    pub data: UploadData,
}

/// Upload body. On the web a `Blob`/`File` can be sent without copying it
/// into wasm memory.
pub enum UploadData {
    Bytes(Vec<u8>),
    #[cfg(target_arch = "wasm32")]
    Blob(web_sys::Blob),
}

impl UploadData {
    pub fn len(&self) -> u64 {
        match self {
            Self::Bytes(b) => b.len() as u64,
            #[cfg(target_arch = "wasm32")]
            Self::Blob(b) => b.size() as u64,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Progress callback: `(bytes_sent, bytes_total)`.
#[cfg(not(target_arch = "wasm32"))]
pub type ProgressFn = Box<dyn Fn(u64, u64) + Send + Sync + 'static>;
/// Progress callback: `(bytes_sent, bytes_total)`.
#[cfg(target_arch = "wasm32")]
pub type ProgressFn = Box<dyn Fn(u64, u64) + 'static>;

pub(crate) struct Inner {
    base: String,
    creds: RwLock<Credentials>,
    #[cfg(not(target_arch = "wasm32"))]
    client: reqwest::Client,
}

/// REST client handle (cheap to clone).
#[derive(Clone)]
pub struct Http {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Http {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Http")
            .field("base", &self.inner.base)
            .field("creds", &self.credentials())
            .finish()
    }
}

/// Normalise a user-entered instance address: add a scheme if missing and
/// strip trailing slashes / paths.
pub fn normalize_base_url(input: &str) -> Result<String> {
    let t = input.trim().trim_end_matches('/');
    if t.is_empty() {
        return Ok(String::new());
    }
    let with_scheme = if t.contains("://") {
        t.to_string()
    } else if t.starts_with("localhost") || t.starts_with("127.") || t.starts_with("[::1]") {
        format!("http://{t}")
    } else {
        format!("https://{t}")
    };
    let u = url::Url::parse(&with_scheme)
        .map_err(|e| ClientError::State(format!("invalid instance address: {e}")))?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err(ClientError::State(
            "instance address must use http or https".into(),
        ));
    }
    Ok(u.origin().ascii_serialization())
}

impl Http {
    /// `base_url` is the instance origin (`https://chat.example.com`), or `""`
    /// for same-origin requests from the served web client.
    pub fn new(base_url: impl Into<String>, creds: Credentials) -> Self {
        let base = base_url.into().trim_end_matches('/').to_string();
        Self {
            inner: Arc::new(Inner {
                base,
                creds: RwLock::new(creds),
                #[cfg(not(target_arch = "wasm32"))]
                client: native::client(),
            }),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.inner.base
    }

    pub fn credentials(&self) -> Credentials {
        self.inner
            .creds
            .read()
            .map(|c| c.clone())
            .unwrap_or_default()
    }

    pub fn set_credentials(&self, c: Credentials) {
        if let Ok(mut g) = self.inner.creds.write() {
            *g = c;
        }
    }

    /// Absolute (or same-origin relative) URL for a media key.
    pub fn media_url(&self, key: &str) -> String {
        routes::media_url(&self.inner.base, key)
    }

    /// WebSocket URL of the gateway (`ws(s)://host/gateway?encoding=json`).
    pub fn gateway_url(&self) -> String {
        let base = if self.inner.base.is_empty() {
            current_origin()
        } else {
            self.inner.base.clone()
        };
        let ws = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            base
        };
        format!("{ws}{}?encoding=json", routes::GATEWAY)
    }

    fn url(&self, path: &str, query: Option<&str>) -> String {
        match query {
            Some(q) if !q.is_empty() => format!("{}{path}?{q}", self.inner.base),
            _ => format!("{}{path}", self.inner.base),
        }
    }

    /// Perform a request and decode the JSON response (`()` for 204).
    pub async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: String,
        query: Option<String>,
        body: Option<String>,
    ) -> Result<T> {
        let url = self.url(&path, query.as_deref());
        let creds = self.credentials();
        #[cfg(not(target_arch = "wasm32"))]
        let raw = native::send(&self.inner, &creds, method, url, body).await?;
        #[cfg(target_arch = "wasm32")]
        let raw = web::send(&creds, method, url, body).await?;
        decode_response(raw)
    }

    /// Call with an arbitrary JSON body (for routes without a typed body).
    pub async fn call_json<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: String,
        body: &B,
    ) -> Result<T> {
        self.call(method, path, None, Some(encode_body(body)?))
            .await
    }

    /// `POST /uploads?kind=…` (multipart field `file`), with optional progress.
    pub async fn upload_with_progress(
        &self,
        kind: UploadKind,
        file: UploadFile,
        progress: Option<ProgressFn>,
    ) -> Result<UploadResponse> {
        #[derive(Serialize)]
        struct KindQuery {
            kind: UploadKind,
        }
        let q = encode_query(&KindQuery { kind })?;
        let url = self.url(&routes::path(routes::UPLOADS, &[]), Some(&q));
        let creds = self.credentials();
        #[cfg(not(target_arch = "wasm32"))]
        let raw = native::upload(&self.inner, &creds, url, file, progress).await?;
        #[cfg(target_arch = "wasm32")]
        let raw = web::upload(&creds, url, file, progress).await?;
        decode_response(raw)
    }

    /// `POST /uploads` without progress reporting.
    pub async fn upload(&self, kind: UploadKind, file: UploadFile) -> Result<UploadResponse> {
        self.upload_with_progress(kind, file, None).await
    }

    /// GET an absolute (or same-origin) URL as raw bytes, e.g. an encrypted
    /// attachment from [`Http::media_url`].
    pub async fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let creds = self.credentials();
        #[cfg(not(target_arch = "wasm32"))]
        let raw = native::send(&self.inner, &creds, Method::Get, url.to_string(), None).await?;
        #[cfg(target_arch = "wasm32")]
        let raw = web::send(&creds, Method::Get, url.to_string(), None).await?;
        if raw.status >= 400 {
            return decode_response::<()>(raw).map(|_| Vec::new());
        }
        Ok(raw.body)
    }
}

pub(crate) fn encode_query<Q: Serialize + ?Sized>(q: &Q) -> Result<String> {
    serde_urlencoded::to_string(q).map_err(|e| ClientError::Encode(e.to_string()))
}

pub(crate) fn encode_body<B: Serialize + ?Sized>(b: &B) -> Result<String> {
    serde_json::to_string(b).map_err(|e| ClientError::Encode(e.to_string()))
}

fn decode_response<T: DeserializeOwned>(raw: RawResponse) -> Result<T> {
    if raw.status >= 400 {
        let body = serde_json::from_slice::<ApiErrorBody>(&raw.body).unwrap_or_else(|_| {
            let code = match raw.status {
                401 => ErrorCode::Unauthorized,
                403 => ErrorCode::Forbidden,
                404 => ErrorCode::NotFound,
                413 => ErrorCode::PayloadTooLarge,
                429 => ErrorCode::RateLimited,
                s if s < 500 => ErrorCode::BadRequest,
                _ => ErrorCode::Internal,
            };
            let text = String::from_utf8_lossy(&raw.body);
            let msg = if text.trim().is_empty() {
                format!("HTTP {}", raw.status)
            } else {
                text.chars().take(200).collect()
            };
            ApiErrorBody::new(code, msg)
        });
        return Err(ClientError::Api {
            status: raw.status,
            body,
        });
    }
    let slice: &[u8] = if raw.body.iter().all(u8::is_ascii_whitespace) {
        b"null"
    } else {
        &raw.body
    };
    serde_json::from_slice(slice).map_err(|e| {
        ClientError::Decode(format!(
            "{} ({}): {e}",
            std::any::type_name::<T>(),
            String::from_utf8_lossy(&raw.body)
                .chars()
                .take(120)
                .collect::<String>()
        ))
    })
}

#[cfg(target_arch = "wasm32")]
fn current_origin() -> String {
    web_sys::window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
fn current_origin() -> String {
    String::new()
}

#[cfg(target_arch = "wasm32")]
pub use web::csrf_token;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_instance_urls() {
        assert_eq!(
            normalize_base_url("chat.example.com/").unwrap(),
            "https://chat.example.com"
        );
        assert_eq!(
            normalize_base_url("localhost:8080").unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(
            normalize_base_url("https://chat.example.com/some/path").unwrap(),
            "https://chat.example.com"
        );
        assert!(normalize_base_url("ftp://x.y").is_err());
        assert_eq!(normalize_base_url("  ").unwrap(), "");
    }

    #[test]
    fn gateway_urls() {
        let h = Http::new("https://chat.example.com/", Credentials::None);
        assert_eq!(
            h.gateway_url(),
            "wss://chat.example.com/gateway?encoding=json"
        );
        let h = Http::new("http://127.0.0.1:9", Credentials::None);
        assert_eq!(h.gateway_url(), "ws://127.0.0.1:9/gateway?encoding=json");
        assert_eq!(h.media_url("a/b.png"), "http://127.0.0.1:9/media/a/b.png");
    }

    #[test]
    fn decodes_errors_and_empty_bodies() {
        let r: Result<()> = decode_response(RawResponse {
            status: 204,
            body: vec![],
        });
        assert!(r.is_ok());
        let r: Result<()> = decode_response(RawResponse {
            status: 404,
            body: br#"{"code":"not_found","message":"nope"}"#.to_vec(),
        });
        let e = r.unwrap_err();
        assert!(e.is_not_found());
        assert_eq!(e.code(), Some(ErrorCode::NotFound));
        let r: Result<()> = decode_response(RawResponse {
            status: 502,
            body: b"bad gateway".to_vec(),
        });
        assert!(r.unwrap_err().is_retryable());
    }

    #[test]
    fn credentials_debug_is_redacted() {
        let c = Credentials::Bearer("mk_secret".into());
        assert!(!format!("{c:?}").contains("secret"));
    }
}
