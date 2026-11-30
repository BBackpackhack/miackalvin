//! Routes that are being added to the server in parallel and are not yet in
//! [`miackalvin_proto::routes`] / [`miackalvin_proto::rest`].
//!
//! The paths and payloads mirror the server contract exactly; once the proto
//! change lands, switch these helpers to the `endpoints!` table in
//! [`super::api`] and the proto types (`AUTH_WEBAUTHN_CREDENTIALS`,
//! `AUTH_WEBAUTHN_CREDENTIAL`, `PasskeyInfo`, the welcome-ack route) and
//! delete this module.

use super::{Http, Method, encode_body};
use crate::error::Result;
use miackalvin_proto::models::Timestamp;
use miackalvin_proto::rest::PasswordConfirm;
use miackalvin_proto::{ChannelId, routes as r};
use serde::{Deserialize, Serialize};

/// GET → `Vec<PasskeyInfo>`
const AUTH_WEBAUTHN_CREDENTIALS: &str = "/auth/webauthn/credentials";
/// PATCH `RenamePasskeyRequest` → 204 / `PasskeyInfo`; DELETE `PasswordConfirm` → 204
const AUTH_WEBAUTHN_CREDENTIAL: &str = "/auth/webauthn/credentials/{credential_id}";
/// DELETE → 204: the current device processed this welcome.
const E2EE_WELCOME: &str = "/e2ee/welcomes/{channel_id}/{seq}";

/// One registered passkey of the current user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PasskeyInfo {
    /// Opaque id used in the `/auth/webauthn/credentials/{id}` routes.
    pub id: String,
    pub name: String,
    pub created_at: Timestamp,
    #[serde(default)]
    pub last_used_at: Option<Timestamp>,
}

/// `PATCH /auth/webauthn/credentials/{id}` body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenamePasskeyRequest {
    pub name: String,
}

impl Http {
    /// `GET /auth/webauthn/credentials`.
    pub async fn passkeys(&self) -> Result<Vec<PasskeyInfo>> {
        let path = r::path(AUTH_WEBAUTHN_CREDENTIALS, &[]);
        self.call(Method::Get, path, None, None).await
    }

    /// `PATCH /auth/webauthn/credentials/{id}`. The response body (if any)
    /// is ignored so a `204` and an updated `PasskeyInfo` both succeed.
    pub async fn rename_passkey(&self, id: &str, name: &str) -> Result<()> {
        let body = encode_body(&RenamePasskeyRequest { name: name.into() })?;
        // Built before awaiting: the `&dyn Display` array is not `Send`.
        let path = r::path(AUTH_WEBAUTHN_CREDENTIAL, &[&id]);
        self.call::<serde_json::Value>(Method::Patch, path, None, Some(body))
            .await
            .map(|_| ())
    }

    /// `DELETE /auth/webauthn/credentials/{id}` (password re-confirmation).
    pub async fn delete_passkey(&self, id: &str, req: &PasswordConfirm) -> Result<()> {
        let body = encode_body(req)?;
        let path = r::path(AUTH_WEBAUTHN_CREDENTIAL, &[&id]);
        self.call(Method::Delete, path, None, Some(body)).await
    }

    /// `DELETE /e2ee/welcomes/{channel}/{seq}`: acknowledge a processed MLS
    /// welcome so the server can drop it.
    pub async fn ack_welcome(&self, channel: ChannelId, seq: u64) -> Result<()> {
        let path = r::path(E2EE_WELCOME, &[&channel, &seq]);
        self.call(Method::Delete, path, None, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_match_the_server_contract() {
        let c = ChannelId(uuid::Uuid::nil());
        assert_eq!(
            r::path(E2EE_WELCOME, &[&c, &42u64]),
            format!("{}/e2ee/welcomes/{c}/42", r::API_PREFIX)
        );
        assert_eq!(
            r::path(AUTH_WEBAUTHN_CREDENTIAL, &[&"abc-_DEF"]),
            format!("{}/auth/webauthn/credentials/abc-_DEF", r::API_PREFIX)
        );
    }

    #[test]
    fn passkey_info_tolerates_missing_last_use() {
        let p: PasskeyInfo = serde_json::from_str(
            r#"{"id":"0190","name":"Laptop","created_at":"2026-11-30T10:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(p.name, "Laptop");
        assert!(p.last_used_at.is_none());
    }
}
