//! WebAuthn / passkeys (`webauthn-rs`).
//!
//! * Registration (authenticated): start → client creates a credential →
//!   finish stores the passkey.
//! * Login (public): either as the second factor after `/auth/login`
//!   returned an MFA `ticket`, or passwordless via a discoverable credential.
//! * Management (authenticated): list, rename and delete (password
//!   confirmation required) the caller's passkeys.
//!
//! Ceremony state is serialised into `auth_tickets` (5 minute expiry, single
//! use). The relying party id comes from the instance info (config or the
//! host of `server.public_url`). Accepted origins are `server.public_url`
//! plus those configured CORS origins a browser could use with that RP id
//! (see [`extra_origins`]). Signature counters are enforced: an assertion whose
//! non-zero counter does not exceed the stored one (a cloned authenticator or
//! a replay) is rejected.

use super::{ClientIp, Json, Path, no_content};
use crate::api::auth::{auth_success, consume_ticket, create_ticket};
use crate::auth::{Auth, session};
use crate::bus::Target;
use crate::error::{ApiError, ApiResult};
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, patch, post};
use base64::Engine as _;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use webauthn_rs::prelude::*;

const CEREMONY_TTL_SECS: i64 = 300;
const MAX_PASSKEYS: i64 = 20;
const REG_KIND: &str = "webauthn_reg";
const AUTH_KIND: &str = "webauthn_auth";

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::AUTH_WEBAUTHN_REGISTER_START, post(register_start))
        .route(r::AUTH_WEBAUTHN_REGISTER_FINISH, post(register_finish))
        .route(r::AUTH_WEBAUTHN_LOGIN_START, post(login_start))
        .route(r::AUTH_WEBAUTHN_LOGIN_FINISH, post(login_finish))
        .route(r::AUTH_WEBAUTHN_CREDENTIALS, get(list_credentials))
        .route(
            r::AUTH_WEBAUTHN_CREDENTIAL,
            patch(rename_credential).delete(delete_credential),
        )
}

/// Configured CORS origins that may also run WebAuthn ceremonies for
/// `rp_id`: a secure context (https, or http on `localhost`) whose host is the
/// RP id or a subdomain of it — e.g. the web UI served from another port or
/// subdomain. Browsers refuse any other origin for this RP id anyway.
pub fn extra_origins(cors_origins: &[String], rp_id: &str) -> Vec<Url> {
    cors_origins
        .iter()
        .filter_map(|o| Url::parse(o).ok())
        .filter(|u| {
            let Some(host) = u.domain().map(str::to_ascii_lowercase) else {
                return false;
            };
            let local = host == "localhost" || host.ends_with(".localhost");
            let secure = u.scheme() == "https" || (u.scheme() == "http" && local);
            secure && u.path() == "/" && (host == rp_id || host.ends_with(&format!(".{rp_id}")))
        })
        .collect()
}

async fn webauthn(state: &AppState) -> ApiResult<Webauthn> {
    let info = crate::gateway::ready::instance_info(state).await?;
    let origin = Url::parse(&state.config.server.public_url)
        .map_err(|_| ApiError::bad_request("passkeys are not configured on this instance"))?;
    let rp_id = info.webauthn_rp_id.to_ascii_lowercase();
    let extra = extra_origins(&state.config.server.cors_origins, &rp_id);
    WebauthnBuilder::new(&rp_id, &origin)
        .and_then(|b| {
            extra
                .iter()
                .fold(b.rp_name(&info.name), |b, o| b.append_allowed_origin(o))
                .build()
        })
        .map_err(|e| {
            tracing::warn!(error = %e, "webauthn misconfigured (rp id must be a domain of public_url)");
            ApiError::bad_request("passkeys are not configured on this instance")
        })
}

fn cred_id_b64(id: &CredentialID) -> String {
    let raw: &[u8] = id.as_ref();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
}

/// Stored passkeys of a user: `(row id, passkey)`.
async fn load_passkeys(state: &AppState, user: UserId) -> ApiResult<Vec<(uuid::Uuid, Passkey)>> {
    let rows: Vec<(uuid::Uuid, serde_json::Value)> = sqlx::query_as(
        "SELECT id, credential FROM webauthn_credentials WHERE user_id = $1 ORDER BY created_at",
    )
    .bind(user.0)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, v)| {
            serde_json::from_value::<Passkey>(v.get("passkey")?.clone())
                .ok()
                .map(|p| (id, p))
        })
        .collect())
}

/// Insert a ceremony ticket whose user may be unknown (discoverable login).
async fn put_ceremony(
    state: &AppState,
    user: Option<UserId>,
    data: serde_json::Value,
) -> ApiResult<String> {
    if let Some(u) = user {
        return create_ticket(state, u, AUTH_KIND, data, CEREMONY_TTL_SECS).await;
    }
    let t = crate::util::random_token(24);
    sqlx::query(
        "INSERT INTO auth_tickets (id, user_id, kind, state, expires_at)
         VALUES ($1, NULL, $2, $3, now() + make_interval(secs => $4::float8))",
    )
    .bind(hex::encode(crate::util::sha256(t.as_bytes())))
    .bind(AUTH_KIND)
    .bind(data)
    .bind(CEREMONY_TTL_SECS as f64)
    .execute(&state.db)
    .await?;
    Ok(t)
}

/// Consume a login ceremony (user may be NULL).
async fn take_ceremony(
    state: &AppState,
    id: &str,
) -> ApiResult<Option<(Option<UserId>, serde_json::Value)>> {
    let row: Option<(Option<uuid::Uuid>, serde_json::Value)> = sqlx::query_as(
        "DELETE FROM auth_tickets WHERE id = $1 AND kind = $2 AND expires_at > now() RETURNING user_id, state",
    )
    .bind(hex::encode(crate::util::sha256(id.as_bytes())))
    .bind(AUTH_KIND)
    .fetch_optional(&state.db)
    .await?;
    Ok(row.map(|(u, s)| (u.map(UserId), s)))
}

fn bad_credential() -> ApiError {
    ApiError::field("credential", "invalid or unverifiable credential")
}

fn ceremony_failed() -> ApiError {
    ApiError::new(ErrorCode::InvalidCredentials, "passkey verification failed")
}

// ─── registration ─────────────────────────────────────────────────────────

async fn register_start(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<WebauthnStartResponse>> {
    auth.require_human()?;
    state
        .ratelimit
        .enforce(&format!("webauthn-reg:{}", auth.user_id), quotas::LOGIN)?;
    let existing = load_passkeys(&state, auth.user_id).await?;
    if existing.len() as i64 >= MAX_PASSKEYS {
        return Err(ApiError::bad_request("too many passkeys"));
    }
    let (username, display): (String, Option<String>) =
        sqlx::query_as("SELECT username, display_name FROM users WHERE id = $1")
            .bind(auth.user_id.0)
            .fetch_one(&state.db)
            .await?;
    let wa = webauthn(&state).await?;
    let exclude: Vec<CredentialID> = existing.iter().map(|(_, p)| p.cred_id().clone()).collect();
    let (ccr, reg) = wa
        .start_passkey_registration(
            auth.user_id.0,
            &username,
            display.as_deref().unwrap_or(&username),
            Some(exclude),
        )
        .map_err(|e| {
            tracing::warn!(error = %e, "webauthn registration start failed");
            ApiError::internal()
        })?;
    let ticket = create_ticket(
        &state,
        auth.user_id,
        REG_KIND,
        serde_json::json!({ "reg": reg }),
        CEREMONY_TTL_SECS,
    )
    .await?;
    let mut options = serde_json::to_value(&ccr).map_err(|_| ApiError::internal())?;
    prefer_discoverable(&mut options);
    Ok(axum::Json(WebauthnStartResponse {
        ceremony_id: ticket,
        options,
    }))
}

/// `webauthn-rs` asks for non-discoverable credentials; prefer discoverable
/// ones so a new passkey also works for passwordless sign-in. Verification
/// doesn't depend on this (discoverable credentials are accepted either way).
fn prefer_discoverable(options: &mut serde_json::Value) {
    if let Some(sel) = options
        .get_mut("publicKey")
        .and_then(|pk| pk.get_mut("authenticatorSelection"))
        .and_then(serde_json::Value::as_object_mut)
        && sel.get("residentKey").and_then(serde_json::Value::as_str) != Some("required")
    {
        sel.insert("residentKey".into(), serde_json::json!("preferred"));
        sel.insert("requireResidentKey".into(), serde_json::json!(false));
    }
}

async fn register_finish(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<WebauthnFinishRequest>,
) -> ApiResult<StatusCode> {
    state
        .ratelimit
        .enforce(&format!("webauthn-reg:{}", auth.user_id), quotas::LOGIN)?;
    let unknown = || ApiError::field("ceremony_id", "unknown or expired ceremony");
    let name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("Passkey")
        .to_string();
    validate::display_text(&name, 1, 64).map_err(|e| ApiError::field("name", e))?;
    let (user, data) = consume_ticket(&state, &req.ceremony_id, REG_KIND)
        .await?
        .ok_or_else(unknown)?;
    if user != auth.user_id {
        return Err(unknown());
    }
    let reg: PasskeyRegistration =
        serde_json::from_value(data.get("reg").cloned().unwrap_or_default())
            .map_err(|_| unknown())?;
    let cred: RegisterPublicKeyCredential =
        serde_json::from_value(req.credential).map_err(|_| bad_credential())?;
    let wa = webauthn(&state).await?;
    let passkey = wa
        .finish_passkey_registration(&cred, &reg)
        .map_err(|_| bad_credential())?;
    let cred_id = cred_id_b64(passkey.cred_id());
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM webauthn_credentials WHERE credential->>'cred_id' = $1)",
    )
    .bind(&cred_id)
    .fetch_one(&state.db)
    .await?;
    if taken {
        return Err(ApiError::conflict("this passkey is already registered"));
    }
    sqlx::query(
        "INSERT INTO webauthn_credentials (id, user_id, name, credential) VALUES ($1,$2,$3,$4)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(auth.user_id.0)
    .bind(&name)
    .bind(serde_json::json!({ "cred_id": cred_id, "passkey": passkey }))
    .execute(&state.db)
    .await?;
    notify_current_user(&state, auth.user_id).await?;
    Ok(no_content())
}

// ─── login ────────────────────────────────────────────────────────────────

async fn login_start(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    body: axum::body::Bytes,
) -> ApiResult<axum::Json<WebauthnStartResponse>> {
    state
        .ratelimit
        .enforce(&format!("webauthn-login:{ip}"), quotas::LOGIN)?;
    let req: WebauthnLoginStartRequest = if body.iter().all(u8::is_ascii_whitespace) {
        WebauthnLoginStartRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::bad_request(format!("invalid body: {e}")))?
    };
    let wa = webauthn(&state).await?;
    match req.ticket {
        Some(ticket) => {
            // Peek the MFA ticket (it is consumed only after a successful assertion).
            let hash = hex::encode(crate::util::sha256(ticket.as_bytes()));
            let user: Option<uuid::Uuid> = sqlx::query_scalar(
                "SELECT user_id FROM auth_tickets WHERE id = $1 AND kind = 'mfa' AND expires_at > now()",
            )
            .bind(&hash)
            .fetch_optional(&state.db)
            .await?
            .flatten();
            let user = UserId(user.ok_or_else(|| {
                ApiError::new(ErrorCode::Unauthorized, "MFA ticket expired; log in again")
            })?);
            let passkeys: Vec<Passkey> = load_passkeys(&state, user)
                .await?
                .into_iter()
                .map(|(_, p)| p)
                .collect();
            if passkeys.is_empty() {
                return Err(ApiError::bad_request(
                    "no passkeys registered for this account",
                ));
            }
            let (rcr, st) = wa
                .start_passkey_authentication(&passkeys)
                .map_err(|_| ApiError::internal())?;
            let id = put_ceremony(
                &state,
                Some(user),
                serde_json::json!({ "mode": "mfa", "mfa": hash, "auth": st }),
            )
            .await?;
            Ok(axum::Json(WebauthnStartResponse {
                ceremony_id: id,
                options: serde_json::to_value(&rcr).map_err(|_| ApiError::internal())?,
            }))
        }
        None => {
            let (rcr, st) = wa
                .start_discoverable_authentication()
                .map_err(|_| ApiError::internal())?;
            let id = put_ceremony(
                &state,
                None,
                serde_json::json!({ "mode": "discoverable", "auth": st }),
            )
            .await?;
            Ok(axum::Json(WebauthnStartResponse {
                ceremony_id: id,
                options: serde_json::to_value(&rcr).map_err(|_| ApiError::internal())?,
            }))
        }
    }
}

/// After a verified assertion: re-check the signature counter against the
/// *stored* one under a row lock, then persist the new counter / backup state
/// and `last_used_at`. The ceremony state carries the counters from when the
/// ceremony started, so without this a cloned authenticator could reuse a
/// counter value consumed by a login that finished in between (or by a
/// concurrent one). Fails if the passkey was deleted meanwhile.
async fn record_use(
    state: &AppState,
    user: UserId,
    result: &AuthenticationResult,
) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    let row: Option<(uuid::Uuid, serde_json::Value)> = sqlx::query_as(
        "SELECT id, credential->'passkey' FROM webauthn_credentials
         WHERE user_id = $1 AND credential->>'cred_id' = $2 FOR UPDATE",
    )
    .bind(user.0)
    .bind(cred_id_b64(result.cred_id()))
    .fetch_optional(&mut *tx)
    .await?;
    let (row, stored) = row.ok_or_else(ceremony_failed)?;
    let stored_counter = stored["cred"]["counter"].as_u64().unwrap_or(0);
    let counter = u64::from(result.counter());
    if (counter > 0 || stored_counter > 0) && counter <= stored_counter {
        tracing::warn!(%user, counter, stored_counter, "passkey signature counter did not increase (cloned authenticator?)");
        return Err(ceremony_failed());
    }
    let mut passkey: Passkey = serde_json::from_value(stored).map_err(|_| ApiError::internal())?;
    passkey.update_credential(result);
    sqlx::query(
        "UPDATE webauthn_credentials SET credential = jsonb_set(credential, '{passkey}', $2), last_used_at = now()
         WHERE id = $1",
    )
    .bind(row)
    .bind(serde_json::to_value(&passkey).map_err(|_| ApiError::internal())?)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn login_finish(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(req): Json<WebauthnFinishRequest>,
) -> ApiResult<Response> {
    state
        .ratelimit
        .enforce(&format!("webauthn-login:{ip}"), quotas::LOGIN)?;
    let (ceremony_user, data) = take_ceremony(&state, &req.ceremony_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::Unauthorized, "unknown or expired ceremony"))?;
    let cred: PublicKeyCredential =
        serde_json::from_value(req.credential).map_err(|_| bad_credential())?;
    let wa = webauthn(&state).await?;
    let mode = data
        .get("mode")
        .and_then(|m| m.as_str())
        .unwrap_or_default();
    let auth_state = data.get("auth").cloned().unwrap_or_default();
    let mut device_name = req.device_name.trim().chars().take(64).collect::<String>();
    let user = match mode {
        "mfa" => {
            let user = ceremony_user.ok_or_else(ceremony_failed)?;
            let ticket = req.ticket.as_deref().ok_or_else(ceremony_failed)?;
            let hash = hex::encode(crate::util::sha256(ticket.as_bytes()));
            if data.get("mfa").and_then(|h| h.as_str()) != Some(hash.as_str()) {
                return Err(ceremony_failed());
            }
            let st: PasskeyAuthentication =
                serde_json::from_value(auth_state).map_err(|_| ceremony_failed())?;
            let result = wa.finish_passkey_authentication(&cred, &st).map_err(|e| {
                tracing::debug!(error = %e, "passkey second factor rejected");
                ceremony_failed()
            })?;
            record_use(&state, user, &result).await?;
            let (_, tstate) = consume_ticket(&state, ticket, "mfa")
                .await?
                .filter(|(u, _)| *u == user)
                .ok_or_else(ceremony_failed)?;
            if device_name.is_empty() {
                device_name = tstate
                    .get("device_name")
                    .and_then(|d| d.as_str())
                    .unwrap_or_default()
                    .to_string();
            }
            user
        }
        "discoverable" => {
            let st: DiscoverableAuthentication =
                serde_json::from_value(auth_state).map_err(|_| ceremony_failed())?;
            let (uid, cred_id) = wa
                .identify_discoverable_authentication(&cred)
                .map_err(|_| ceremony_failed())?;
            let user = UserId(uid);
            let (_, pk) = load_passkeys(&state, user)
                .await?
                .into_iter()
                .find(|(_, p)| AsRef::<[u8]>::as_ref(p.cred_id()) == cred_id)
                .ok_or_else(ceremony_failed)?;
            let result = wa
                .finish_discoverable_authentication_v2(&cred, st, &pk)
                .map_err(|e| {
                    tracing::debug!(error = %e, "passkey login rejected");
                    ceremony_failed()
                })?;
            record_use(&state, user, &result).await?;
            user
        }
        _ => return Err(ceremony_failed()),
    };
    let ok: Option<(bool, bool)> =
        sqlx::query_as("SELECT disabled, approved FROM users WHERE id = $1")
            .bind(user.0)
            .fetch_optional(&state.db)
            .await?;
    match ok {
        Some((false, true)) => {}
        Some((true, _)) => return Err(ApiError::forbidden("this account has been disabled")),
        Some((_, false)) => {
            return Err(ApiError::forbidden(
                "account awaiting administrator approval",
            ));
        }
        None => return Err(ceremony_failed()),
    }
    if device_name.is_empty() {
        device_name = "Passkey login".into();
    }
    let (sid, token) =
        session::create(&state, user, &device_name, Some(ip.to_string()), None).await?;
    Ok(auth_success(
        &state,
        AuthResponse {
            token,
            user_id: user,
            session_id: sid,
        },
    ))
}

// ─── management ───────────────────────────────────────────────────────────

/// Push the caller's refreshed `CurrentUser` (passkey count) to their sessions.
async fn notify_current_user(state: &AppState, user: UserId) -> ApiResult<()> {
    if let Some(me) = crate::db::load_current_user(&state.db, user).await? {
        state
            .dispatch(Target::User(user), Event::CurrentUserUpdate(Box::new(me)))
            .await;
    }
    Ok(())
}

type PasskeyRow = (
    uuid::Uuid,
    String,
    chrono::DateTime<chrono::Utc>,
    Option<chrono::DateTime<chrono::Utc>>,
);

fn passkey_info((id, name, created_at, last_used_at): PasskeyRow) -> PasskeyInfo {
    PasskeyInfo {
        id,
        name,
        created_at,
        last_used_at,
    }
}

async fn list_credentials(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<Vec<PasskeyInfo>>> {
    auth.require_human()?;
    let rows: Vec<PasskeyRow> = sqlx::query_as(
        "SELECT id, name, created_at, last_used_at FROM webauthn_credentials
         WHERE user_id = $1 ORDER BY created_at, id",
    )
    .bind(auth.user_id.0)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(rows.into_iter().map(passkey_info).collect()))
}

async fn rename_credential(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<UpdatePasskeyRequest>,
) -> ApiResult<axum::Json<PasskeyInfo>> {
    auth.require_human()?;
    state.ratelimit.enforce(
        &format!("webauthn-edit:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let name = req.name.trim();
    validate::display_text(name, 1, 64).map_err(|e| ApiError::field("name", e))?;
    let row: PasskeyRow = sqlx::query_as(
        "UPDATE webauthn_credentials SET name = $3 WHERE id = $1 AND user_id = $2
         RETURNING id, name, created_at, last_used_at",
    )
    .bind(id)
    .bind(auth.user_id.0)
    .bind(name)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("passkey"))?;
    Ok(axum::Json(passkey_info(row)))
}

async fn delete_credential(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<PasswordConfirm>,
) -> ApiResult<StatusCode> {
    auth.require_human()?;
    state
        .ratelimit
        .enforce(&format!("pwconfirm:{}", auth.user_id), quotas::LOGIN)?;
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM webauthn_credentials WHERE id = $1 AND user_id = $2)",
    )
    .bind(id)
    .bind(auth.user_id.0)
    .fetch_one(&state.db)
    .await?;
    if !owned {
        return Err(ApiError::not_found("passkey"));
    }
    crate::api::auth::verify_password(&state, auth.user_id, req.password).await?;
    sqlx::query("DELETE FROM webauthn_credentials WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(auth.user_id.0)
        .execute(&state.db)
        .await?;
    notify_current_user(&state, auth.user_id).await?;
    Ok(no_content())
}

#[cfg(test)]
mod discoverable_tests {
    #[test]
    fn prefers_discoverable_but_keeps_required() {
        let mut v = serde_json::json!({ "publicKey": { "authenticatorSelection": { "residentKey": "discouraged", "requireResidentKey": false } } });
        super::prefer_discoverable(&mut v);
        assert_eq!(
            v["publicKey"]["authenticatorSelection"]["residentKey"],
            "preferred"
        );
        let mut r = serde_json::json!({ "publicKey": { "authenticatorSelection": { "residentKey": "required", "requireResidentKey": true } } });
        super::prefer_discoverable(&mut r);
        assert_eq!(
            r["publicKey"]["authenticatorSelection"]["residentKey"],
            "required"
        );
    }
}
