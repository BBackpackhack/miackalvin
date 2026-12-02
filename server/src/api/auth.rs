//! Registration, login (+TOTP second factor), logout, sessions, TOTP
//! management and password changes.

use super::{ClientIp, Json, Path, no_content};
use crate::auth::{Auth, CSRF_COOKIE, SESSION_COOKIE, password, session, totp};
use crate::error::{ApiError, ApiResult, Validator};
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use miackalvin_proto::models::{RegistrationMode, SessionInfo, UserFlags};
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::AUTH_REGISTER, post(register))
        .route(r::AUTH_LOGIN, post(login))
        .route(r::AUTH_MFA_TOTP, post(mfa_totp))
        .route(r::AUTH_LOGOUT, post(logout))
        .route(r::AUTH_SESSIONS, get(list_sessions))
        .route(r::AUTH_SESSION, delete(revoke_session))
        .route(r::AUTH_TOTP_SETUP, post(totp_setup))
        .route(r::AUTH_TOTP_ENABLE, post(totp_enable))
        .route(r::AUTH_TOTP_DISABLE, post(totp_disable))
        .route(r::AUTH_PASSWORD, post(change_password))
        .route(r::AUTH_DESKTOP_START, post(desktop_start))
        .route(r::AUTH_DESKTOP_REQUEST, get(desktop_info))
        .route(r::AUTH_DESKTOP_APPROVE, post(desktop_approve))
        .route(r::AUTH_DESKTOP_EXCHANGE, post(desktop_exchange))
}

/// JSON body + session cookies (HttpOnly session, readable CSRF token).
pub fn auth_success(state: &AppState, body: AuthResponse) -> Response {
    let secure = if state.config.security.cookie_secure {
        "; Secure"
    } else {
        ""
    };
    let max_age = state.config.security.session_ttl_days as u64 * 86400;
    let csrf = crate::util::random_token(18);
    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}",
        body.token
    )) {
        headers.append(header::SET_COOKIE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&format!(
        "{CSRF_COOKIE}={csrf}; Path=/; SameSite=Strict; Max-Age={max_age}{secure}"
    )) {
        headers.append(header::SET_COOKIE, v);
    }
    (headers, axum::Json(body)).into_response()
}

fn clear_cookies(state: &AppState) -> HeaderMap {
    let secure = if state.config.security.cookie_secure {
        "; Secure"
    } else {
        ""
    };
    let mut h = HeaderMap::new();
    for name in [SESSION_COOKIE, CSRF_COOKIE] {
        if let Ok(v) = HeaderValue::from_str(&format!(
            "{name}=; Path=/; Max-Age=0; SameSite=Strict{secure}"
        )) {
            h.append(header::SET_COOKIE, v);
        }
    }
    h
}

fn device_name(n: &str) -> String {
    let n = n.trim();
    if n.is_empty() {
        "Unknown device".into()
    } else {
        n.chars().filter(|c| !c.is_control()).take(64).collect()
    }
}

async fn registration_mode(state: &AppState) -> ApiResult<RegistrationMode> {
    let m: String = sqlx::query_scalar("SELECT registration FROM instance_settings")
        .fetch_one(&state.db)
        .await?;
    Ok(crate::db::parse_enum(&m))
}

async fn register(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(req): Json<RegisterRequest>,
) -> ApiResult<Response> {
    state
        .ratelimit
        .enforce(&format!("register:{ip}"), quotas::REGISTER)?;
    let username = req.username.trim().to_lowercase();
    let mut v = Validator::new();
    v.check("username", validate::username(&username));
    v.check("password", validate::password(&req.password));
    if let Some(e) = &req.email {
        v.check("email", validate::email(e));
    }
    if let Some(d) = &req.display_name {
        v.check(
            "display_name",
            validate::display_text(d, 1, limits::DISPLAY_NAME_MAX),
        );
    }
    v.finish()?;

    let mut tx = state.db.begin().await?;
    // Serialise registrations so "first user becomes admin" is race-free.
    sqlx::query("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    let user_count: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE flags & $1 = 0")
        .bind(UserFlags::BOT.bits() as i32)
        .fetch_one(&mut *tx)
        .await?;
    let first_user = user_count == 0;
    let mode = registration_mode(&state).await?;
    let mut approved = true;
    if !first_user {
        match mode {
            RegistrationMode::Open => {}
            RegistrationMode::Closed => {
                return Err(ApiError::new(
                    ErrorCode::RegistrationClosed,
                    "registration is closed",
                ));
            }
            RegistrationMode::Approval => approved = false,
            RegistrationMode::InviteOnly => {
                let code = req.invite_code.as_deref().unwrap_or("").trim();
                let ok = sqlx::query(
                    "UPDATE instance_invites SET uses = uses + 1
                     WHERE code = $1 AND (max_uses IS NULL OR max_uses = 0 OR uses < max_uses)
                       AND (expires_at IS NULL OR expires_at > now())",
                )
                .bind(code)
                .execute(&mut *tx)
                .await?
                .rows_affected()
                    == 1;
                // A guild invite also grants registration (join-link flow).
                let guild_ok = !ok && !code.is_empty() && sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM invites WHERE code = $1 AND (max_uses IS NULL OR max_uses = 0 OR uses < max_uses) AND (expires_at IS NULL OR expires_at > now()))",
                )
                .bind(code)
                .fetch_one(&mut *tx)
                .await?;
                if !ok && !guild_ok {
                    return Err(ApiError::field(
                        "invite_code",
                        "a valid invite is required to register",
                    ));
                }
            }
        }
    }
    let taken: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE lower(username) = $1)")
            .bind(&username)
            .fetch_one(&mut *tx)
            .await?;
    if taken {
        return Err(ApiError::new(
            ErrorCode::UsernameTaken,
            "that username is taken",
        ));
    }
    let hash = password::hash_async(
        state.config.security.argon2_memory_kib,
        state.config.security.argon2_iterations,
        req.password.clone(),
    )
    .await?;
    let id = UserId::new();
    let flags = if first_user {
        UserFlags::INSTANCE_ADMIN
    } else {
        UserFlags::empty()
    };
    sqlx::query("INSERT INTO users (id, username, display_name, email, flags, approved) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(id.0)
        .bind(&username)
        .bind(crate::util::non_empty(req.display_name.clone()))
        .bind(crate::util::non_empty(req.email.clone()).map(|e| e.to_lowercase()))
        .bind(flags.bits() as i32)
        .bind(approved)
        .execute(&mut *tx)
        .await
        .map_err(|e| match ApiError::from(e) {
            e if e.code() == ErrorCode::Conflict => ApiError::field("email", "email already in use"),
            e => e,
        })?;
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(id.0)
        .bind(hash)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if !approved {
        return Err(ApiError::forbidden(
            "account created; awaiting administrator approval",
        ));
    }
    let (sid, token) = session::create(
        &state,
        id,
        &device_name(&req.device_name),
        Some(ip.to_string()),
        None,
    )
    .await?;
    tracing::info!(user = %id, first_user, "user registered");
    Ok(auth_success(
        &state,
        AuthResponse {
            token,
            user_id: id,
            session_id: sid,
        },
    ))
}

struct CredRow {
    id: uuid::Uuid,
    disabled: bool,
    approved: bool,
    password_hash: Option<String>,
    totp_enabled: bool,
    failed_logins: i32,
    locked_until: Option<chrono::DateTime<chrono::Utc>>,
    passkeys: i64,
}

async fn load_creds(state: &AppState, username: &str) -> ApiResult<Option<CredRow>> {
    let row: Option<(uuid::Uuid, bool, bool, Option<String>, bool, i32, Option<chrono::DateTime<chrono::Utc>>, i64)> = sqlx::query_as(
        "SELECT u.id, u.disabled, u.approved, c.password_hash, c.totp_enabled, c.failed_logins, c.locked_until,
                (SELECT count(*) FROM webauthn_credentials w WHERE w.user_id = u.id)
         FROM users u JOIN user_credentials c ON c.user_id = u.id
         WHERE lower(u.username) = lower($1)",
    )
    .bind(username)
    .fetch_optional(&state.db)
    .await?;
    Ok(row.map(
        |(
            id,
            disabled,
            approved,
            password_hash,
            totp_enabled,
            failed_logins,
            locked_until,
            passkeys,
        )| CredRow {
            id,
            disabled,
            approved,
            password_hash,
            totp_enabled,
            failed_logins,
            locked_until,
            passkeys,
        },
    ))
}

/// Create a short-lived MFA ticket; returns the plaintext ticket.
pub async fn create_ticket(
    state: &AppState,
    user: UserId,
    kind: &str,
    data: serde_json::Value,
    ttl_secs: i64,
) -> ApiResult<String> {
    let t = crate::util::random_token(24);
    sqlx::query("INSERT INTO auth_tickets (id, user_id, kind, state, expires_at) VALUES ($1,$2,$3,$4, now() + make_interval(secs => $5::float8))")
        .bind(hex::encode(crate::util::sha256(t.as_bytes())))
        .bind(user.0)
        .bind(kind)
        .bind(data)
        .bind(ttl_secs as f64)
        .execute(&state.db)
        .await?;
    Ok(t)
}

/// Consume (delete) a ticket, returning its user + state if valid.
pub async fn consume_ticket(
    state: &AppState,
    ticket: &str,
    kind: &str,
) -> ApiResult<Option<(UserId, serde_json::Value)>> {
    let row: Option<(Option<uuid::Uuid>, serde_json::Value)> = sqlx::query_as(
        "DELETE FROM auth_tickets WHERE id = $1 AND kind = $2 AND expires_at > now() RETURNING user_id, state",
    )
    .bind(hex::encode(crate::util::sha256(ticket.as_bytes())))
    .bind(kind)
    .fetch_optional(&state.db)
    .await?;
    // expired check after delete so stale tickets are cleaned too
    let valid: Option<(Option<uuid::Uuid>, serde_json::Value)> = row;
    Ok(valid.and_then(|(u, s)| u.map(|u| (UserId(u), s))))
}

async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Response> {
    state
        .ratelimit
        .enforce(&format!("login-ip:{ip}"), quotas::LOGIN)?;
    state.ratelimit.enforce(
        &format!("login-user:{}", req.username.to_lowercase()),
        quotas::LOGIN,
    )?;
    let sec = &state.config.security;
    let invalid = || {
        ApiError::new(
            ErrorCode::InvalidCredentials,
            "invalid username or password",
        )
    };
    let Some(c) = load_creds(&state, req.username.trim()).await? else {
        // Equalise timing with a real verification.
        let _ = password::verify_async(
            sec.argon2_memory_kib,
            sec.argon2_iterations,
            req.password,
            password::dummy_hash(&password::hasher(
                sec.argon2_memory_kib,
                sec.argon2_iterations,
            )),
        )
        .await;
        return Err(invalid());
    };
    if let Some(until) = c.locked_until.filter(|t| *t > chrono::Utc::now()) {
        return Err(ApiError::rate_limited(
            (until - chrono::Utc::now()).num_seconds().max(1) as f64,
        ));
    }
    let ok = match c.password_hash.clone() {
        Some(h) => {
            password::verify_async(
                sec.argon2_memory_kib,
                sec.argon2_iterations,
                req.password,
                h,
            )
            .await
        }
        None => false,
    };
    if !ok {
        let lock = c.failed_logins + 1 >= sec.max_failed_logins as i32;
        sqlx::query(
            "UPDATE user_credentials SET failed_logins = CASE WHEN $2 THEN 0 ELSE failed_logins + 1 END,
             locked_until = CASE WHEN $2 THEN now() + make_interval(mins => $3::int) ELSE locked_until END WHERE user_id = $1",
        )
        .bind(c.id)
        .bind(lock)
        .bind(sec.lockout_minutes as i32)
        .execute(&state.db)
        .await?;
        return Err(invalid());
    }
    sqlx::query(
        "UPDATE user_credentials SET failed_logins = 0, locked_until = NULL WHERE user_id = $1",
    )
    .bind(c.id)
    .execute(&state.db)
    .await?;
    if c.disabled {
        return Err(ApiError::forbidden("this account has been disabled"));
    }
    if !c.approved {
        return Err(ApiError::forbidden(
            "account awaiting administrator approval",
        ));
    }
    let user = UserId(c.id);
    if c.totp_enabled || c.passkeys > 0 {
        let ticket = create_ticket(
            &state,
            user,
            "mfa",
            serde_json::json!({ "device_name": device_name(&req.device_name) }),
            300,
        )
        .await?;
        return Ok(axum::Json(LoginResponse::Mfa {
            mfa: MfaChallenge {
                ticket,
                totp: c.totp_enabled,
                webauthn: c.passkeys > 0,
            },
        })
        .into_response());
    }
    let (sid, token) = session::create(
        &state,
        user,
        &device_name(&req.device_name),
        Some(ip.to_string()),
        None,
    )
    .await?;
    Ok(auth_success(
        &state,
        AuthResponse {
            token,
            user_id: user,
            session_id: sid,
        },
    ))
}

async fn mfa_totp(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(req): Json<MfaTotpRequest>,
) -> ApiResult<Response> {
    state
        .ratelimit
        .enforce(&format!("mfa:{ip}"), quotas::LOGIN)?;
    // Peek (don't consume) so a typo doesn't burn the ticket; ticket expiry bounds attempts.
    let tid = hex::encode(crate::util::sha256(req.ticket.as_bytes()));
    let row: Option<(uuid::Uuid, serde_json::Value)> = sqlx::query_as(
        "SELECT user_id, state FROM auth_tickets WHERE id = $1 AND kind = 'mfa' AND expires_at > now()",
    )
    .bind(&tid)
    .fetch_optional(&state.db)
    .await?;
    let Some((uid, tstate)) = row else {
        return Err(ApiError::new(
            ErrorCode::Unauthorized,
            "MFA ticket expired; log in again",
        ));
    };
    state
        .ratelimit
        .enforce(&format!("mfa-user:{uid}"), quotas::LOGIN)?;
    let creds: (Option<Vec<u8>>, Vec<String>) = sqlx::query_as("SELECT totp_secret_enc, recovery_codes FROM user_credentials WHERE user_id = $1 AND totp_enabled")
        .bind(uid)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::InvalidCredentials, "TOTP is not enabled"))?;
    let secret = creds
        .0
        .and_then(|e| state.secrets.open(&e))
        .ok_or_else(ApiError::internal)?;
    let code = req.code.trim();
    let mut ok = totp::verify(&secret, code);
    if !ok {
        let h = totp::hash_recovery(code);
        if creds.1.contains(&h) {
            sqlx::query("UPDATE user_credentials SET recovery_codes = array_remove(recovery_codes, $2) WHERE user_id = $1")
                .bind(uid)
                .bind(&h)
                .execute(&state.db)
                .await?;
            ok = true;
        }
    }
    if !ok {
        return Err(ApiError::new(ErrorCode::InvalidCredentials, "invalid code"));
    }
    sqlx::query("DELETE FROM auth_tickets WHERE id = $1")
        .bind(&tid)
        .execute(&state.db)
        .await?;
    let dn = tstate
        .get("device_name")
        .and_then(|v| v.as_str())
        .unwrap_or("Unknown device")
        .to_string();
    let (sid, token) =
        session::create(&state, UserId(uid), &dn, Some(ip.to_string()), None).await?;
    Ok(auth_success(
        &state,
        AuthResponse {
            token,
            user_id: UserId(uid),
            session_id: sid,
        },
    ))
}

async fn logout(State(state): State<AppState>, auth: Auth) -> ApiResult<Response> {
    session::revoke(&state, auth.session_id).await?;
    Ok((clear_cookies(&state), no_content()).into_response())
}

async fn list_sessions(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<Vec<SessionInfo>>> {
    let rows: Vec<(
        uuid::Uuid,
        String,
        Option<uuid::Uuid>,
        chrono::DateTime<chrono::Utc>,
        chrono::DateTime<chrono::Utc>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT id, device_name, device_id, created_at, last_seen_at, ip_hint FROM sessions
         WHERE user_id = $1 AND expires_at > now() ORDER BY last_seen_at DESC",
    )
    .bind(auth.user_id.0)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.into_iter()
            .map(
                |(id, device_name, device_id, created_at, last_seen_at, ip_hint)| SessionInfo {
                    id: SessionId(id),
                    device_name,
                    device_id: device_id.map(DeviceId),
                    created_at,
                    last_seen_at,
                    ip_hint,
                    current: id == auth.session_id.0,
                },
            )
            .collect(),
    ))
}

async fn revoke_session(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<SessionId>,
) -> ApiResult<axum::http::StatusCode> {
    let owned: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sessions WHERE id = $1 AND user_id = $2)")
            .bind(id.0)
            .bind(auth.user_id.0)
            .fetch_one(&state.db)
            .await?;
    if !owned {
        return Err(ApiError::not_found("session"));
    }
    session::revoke(&state, id).await?;
    Ok(no_content())
}

async fn totp_setup(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<TotpSetupResponse>> {
    auth.require_human()?;
    let enabled: bool =
        sqlx::query_scalar("SELECT totp_enabled FROM user_credentials WHERE user_id = $1")
            .bind(auth.user_id.0)
            .fetch_one(&state.db)
            .await?;
    if enabled {
        return Err(ApiError::conflict("TOTP is already enabled"));
    }
    let secret = totp::new_secret();
    sqlx::query("UPDATE user_credentials SET totp_secret_enc = $2 WHERE user_id = $1")
        .bind(auth.user_id.0)
        .bind(state.secrets.seal(&secret))
        .execute(&state.db)
        .await?;
    let username: String = sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
        .bind(auth.user_id.0)
        .fetch_one(&state.db)
        .await?;
    let issuer = state.config.instance.name.clone();
    let t = totp::build(&secret, &username, &issuer)?;
    Ok(axum::Json(TotpSetupResponse {
        secret_base32: totp::base32(&secret),
        otpauth_url: t.get_url(),
    }))
}

async fn totp_enable(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<TotpEnableRequest>,
) -> ApiResult<axum::Json<RecoveryCodesResponse>> {
    state
        .ratelimit
        .enforce(&format!("totp-enable:{}", auth.user_id), quotas::LOGIN)?;
    let enc: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT totp_secret_enc FROM user_credentials WHERE user_id = $1 AND NOT totp_enabled",
    )
    .bind(auth.user_id.0)
    .fetch_optional(&state.db)
    .await?
    .flatten();
    let secret = enc
        .and_then(|e| state.secrets.open(&e))
        .ok_or_else(|| ApiError::bad_request("call TOTP setup first"))?;
    if !totp::verify(&secret, &req.code) {
        return Err(ApiError::field("code", "invalid code"));
    }
    let (plain, hashed) = totp::recovery_codes();
    sqlx::query(
        "UPDATE user_credentials SET totp_enabled = TRUE, recovery_codes = $2 WHERE user_id = $1",
    )
    .bind(auth.user_id.0)
    .bind(&hashed)
    .execute(&state.db)
    .await?;
    Ok(axum::Json(RecoveryCodesResponse {
        recovery_codes: plain,
    }))
}

/// Re-authentication for sensitive changes (`password` field error on mismatch).
pub(crate) async fn verify_password(state: &AppState, user: UserId, pw: String) -> ApiResult<()> {
    let hash: Option<String> =
        sqlx::query_scalar("SELECT password_hash FROM user_credentials WHERE user_id = $1")
            .bind(user.0)
            .fetch_optional(&state.db)
            .await?
            .flatten();
    let sec = &state.config.security;
    let ok = match hash {
        Some(h) => {
            password::verify_async(sec.argon2_memory_kib, sec.argon2_iterations, pw, h).await
        }
        None => false,
    };
    if ok {
        Ok(())
    } else {
        Err(ApiError::field("password", "incorrect password"))
    }
}

async fn totp_disable(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<PasswordConfirm>,
) -> ApiResult<axum::http::StatusCode> {
    state
        .ratelimit
        .enforce(&format!("pwconfirm:{}", auth.user_id), quotas::LOGIN)?;
    verify_password(&state, auth.user_id, req.password).await?;
    sqlx::query("UPDATE user_credentials SET totp_enabled = FALSE, totp_secret_enc = NULL, recovery_codes = '{}' WHERE user_id = $1")
        .bind(auth.user_id.0)
        .execute(&state.db)
        .await?;
    Ok(no_content())
}

async fn change_password(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<ChangePasswordRequest>,
) -> ApiResult<axum::http::StatusCode> {
    state
        .ratelimit
        .enforce(&format!("pwconfirm:{}", auth.user_id), quotas::LOGIN)?;
    Validator::new()
        .check("new_password", validate::password(&req.new_password))
        .finish()?;
    verify_password(&state, auth.user_id, req.current_password).await?;
    let sec = &state.config.security;
    let hash = password::hash_async(
        sec.argon2_memory_kib,
        sec.argon2_iterations,
        req.new_password,
    )
    .await?;
    sqlx::query("UPDATE user_credentials SET password_hash = $2, password_changed_at = now() WHERE user_id = $1")
        .bind(auth.user_id.0)
        .bind(hash)
        .execute(&state.db)
        .await?;
    if req.logout_others {
        session::revoke_all(&state, auth.user_id, Some(auth.session_id)).await?;
    }
    Ok(no_content())
}

// ─── desktop sign-in through the system browser ───────────────────────────
//
// See `miackalvin_proto::rest::DesktopLoginStart`. Security properties:
// * PKCE: only the app holding the verifier can redeem the deep-link code,
//   so another app intercepting `miackalvin://auth` gets nothing.
// * The user must type the code the desktop shows, so a phished approval
//   link (an attacker's request sent to the victim) can't be approved blindly.
// * One-time, 10-minute requests; 5 wrong user codes burn the request.

const DESKTOP_KIND: &str = "desktop_login";
const DESKTOP_TTL_SECS: i64 = 600;
const DESKTOP_MAX_ATTEMPTS: i64 = 5;

fn ticket_id(request_id: &str) -> String {
    hex::encode(crate::util::sha256(request_id.as_bytes()))
}

fn b64url_sha256(s: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(crate::util::sha256(s.as_bytes()))
}

fn normalize_user_code(c: &str) -> String {
    c.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

async fn desktop_start(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(req): Json<DesktopLoginStart>,
) -> ApiResult<axum::Json<DesktopLoginStarted>> {
    state
        .ratelimit
        .enforce(&format!("desktop-login:{ip}"), quotas::LOGIN)?;
    let ch = req.code_challenge.trim();
    if ch.len() != 43
        || !ch
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ApiError::field(
            "code_challenge",
            "expected base64url SHA-256",
        ));
    }
    let request_id = crate::util::random_token(24);
    let code = crate::util::random_code(8).to_ascii_uppercase();
    let user_code = format!("{}-{}", &code[..4], &code[4..]);
    sqlx::query(
        "INSERT INTO auth_tickets (id, user_id, kind, state, expires_at)
         VALUES ($1, NULL, $2, $3, now() + make_interval(secs => $4::float8))",
    )
    .bind(ticket_id(&request_id))
    .bind(DESKTOP_KIND)
    .bind(serde_json::json!({
        "challenge": ch,
        "device_name": device_name(&req.device_name),
        "user_code": normalize_user_code(&user_code),
        "attempts": 0,
    }))
    .bind(DESKTOP_TTL_SECS as f64)
    .execute(&state.db)
    .await?;
    let base = state.config.server.public_url.trim_end_matches('/');
    Ok(axum::Json(DesktopLoginStarted {
        url: format!("{base}/desktop-login?request={request_id}"),
        request_id,
        user_code,
        expires_in_secs: DESKTOP_TTL_SECS as u32,
    }))
}

/// Load a live desktop request's state (+ remaining seconds).
async fn desktop_row(state: &AppState, request_id: &str) -> ApiResult<(serde_json::Value, i64)> {
    let row: Option<(serde_json::Value, f64)> = sqlx::query_as(
        "SELECT state, extract(epoch FROM expires_at - now())::float8 FROM auth_tickets
         WHERE id = $1 AND kind = $2 AND expires_at > now()",
    )
    .bind(ticket_id(request_id))
    .bind(DESKTOP_KIND)
    .fetch_optional(&state.db)
    .await?;
    row.map(|(s, secs)| (s, secs.max(0.0) as i64))
        .ok_or_else(|| ApiError::not_found("sign-in request"))
}

async fn desktop_info(
    State(state): State<AppState>,
    auth: Auth,
    Path(request_id): Path<String>,
) -> ApiResult<axum::Json<DesktopLoginInfo>> {
    auth.require_human()?;
    let (st, secs) = desktop_row(&state, &request_id).await?;
    Ok(axum::Json(DesktopLoginInfo {
        device_name: st
            .get("device_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        expires_in_secs: secs as u32,
    }))
}

async fn desktop_approve(
    State(state): State<AppState>,
    auth: Auth,
    Path(request_id): Path<String>,
    Json(req): Json<DesktopLoginApprove>,
) -> ApiResult<axum::Json<DesktopLoginApproved>> {
    auth.require_human()?;
    state
        .ratelimit
        .enforce(&format!("desktop-approve:{}", auth.user_id), quotas::LOGIN)?;
    let mut tx = state.db.begin().await?;
    let row: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT state FROM auth_tickets WHERE id = $1 AND kind = $2 AND expires_at > now() FOR UPDATE",
    )
    .bind(ticket_id(&request_id))
    .bind(DESKTOP_KIND)
    .fetch_optional(&mut *tx)
    .await?;
    let mut st = row.ok_or_else(|| ApiError::not_found("sign-in request"))?;
    if st.get("approved_user").is_some_and(|v| !v.is_null()) {
        return Err(ApiError::conflict(
            "this sign-in request was already approved",
        ));
    }
    let expected = st
        .get("user_code")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if !crate::util::ct_eq(
        normalize_user_code(&req.user_code).as_bytes(),
        expected.as_bytes(),
    ) {
        let attempts = st.get("attempts").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
        if attempts >= DESKTOP_MAX_ATTEMPTS {
            sqlx::query("DELETE FROM auth_tickets WHERE id = $1")
                .bind(ticket_id(&request_id))
                .execute(&mut *tx)
                .await?;
        } else {
            st["attempts"] = attempts.into();
            sqlx::query("UPDATE auth_tickets SET state = $2 WHERE id = $1")
                .bind(ticket_id(&request_id))
                .bind(&st)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        return Err(ApiError::field(
            "user_code",
            "that code doesn't match the one in the app",
        ));
    }
    let code = crate::util::random_token(32);
    st["approved_user"] = serde_json::json!(auth.user_id);
    st["code_hash"] = serde_json::json!(hex::encode(crate::util::sha256(code.as_bytes())));
    sqlx::query("UPDATE auth_tickets SET state = $2, user_id = $3 WHERE id = $1")
        .bind(ticket_id(&request_id))
        .bind(&st)
        .bind(auth.user_id.0)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let instance = url::form_urlencoded::byte_serialize(state.config.server.public_url.as_bytes())
        .collect::<String>();
    Ok(axum::Json(DesktopLoginApproved {
        redirect: format!("miackalvin://auth?request={request_id}&code={code}&instance={instance}"),
    }))
}

async fn desktop_exchange(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(req): Json<DesktopLoginExchange>,
) -> ApiResult<Response> {
    state
        .ratelimit
        .enforce(&format!("desktop-exchange:{ip}"), quotas::LOGIN)?;
    let invalid = || {
        ApiError::new(
            ErrorCode::InvalidCredentials,
            "sign-in request is invalid or expired",
        )
    };
    // One-time: delete as we read, so a code can never be redeemed twice.
    let row: Option<(Option<uuid::Uuid>, serde_json::Value)> = sqlx::query_as(
        "DELETE FROM auth_tickets WHERE id = $1 AND kind = $2 AND expires_at > now()
           AND state->>'approved_user' IS NOT NULL RETURNING user_id, state",
    )
    .bind(ticket_id(&req.request_id))
    .bind(DESKTOP_KIND)
    .fetch_optional(&state.db)
    .await?;
    let (Some(uid), st) = row.ok_or_else(invalid)? else {
        return Err(invalid());
    };
    let challenge = st
        .get("challenge")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let code_hash = st
        .get("code_hash")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let pkce_ok = crate::util::ct_eq(
        b64url_sha256(&req.code_verifier).as_bytes(),
        challenge.as_bytes(),
    );
    let code_ok = crate::util::ct_eq(
        hex::encode(crate::util::sha256(req.code.as_bytes())).as_bytes(),
        code_hash.as_bytes(),
    );
    if !pkce_ok || !code_ok {
        return Err(invalid());
    }
    let active: bool =
        sqlx::query_scalar("SELECT NOT disabled AND approved FROM users WHERE id = $1")
            .bind(uid)
            .fetch_optional(&state.db)
            .await?
            .unwrap_or(false);
    if !active {
        return Err(invalid());
    }
    let dn = st
        .get("device_name")
        .and_then(|v| v.as_str())
        .unwrap_or("Desktop app")
        .to_string();
    let (sid, token) =
        session::create(&state, UserId(uid), &dn, Some(ip.to_string()), None).await?;
    Ok(axum::Json(AuthResponse {
        token,
        user_id: UserId(uid),
        session_id: sid,
    })
    .into_response())
}
