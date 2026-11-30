//! End-to-end encryption support: the server is a dumb, *ordered* relay for
//! MLS. It stores device identity keys, cross-signing keys, KeyPackages,
//! group handshake/welcome envelopes and the encrypted key backup — all as
//! opaque bytes that are never parsed or inspected.
//!
//! Ordering: each E2EE channel has one `mls_groups` row with the current
//! epoch and a single sequence counter (starting at 1) shared by every
//! envelope kind. A handshake (commit) must name the current epoch; the first
//! one wins and advances the epoch, concurrent commits for the same epoch get
//! `409 Conflict` and must be rebased by the client.
//!
//! Welcomes are addressed to recipient devices. A device lists its pending
//! welcomes (paged by `(channel, seq)`) and acks each one once processed,
//! which removes it from the recipient list; a welcome is deleted when no
//! recipient is left. Revoking a device drops it from every recipient list,
//! and an hourly job deletes welcomes older than [`WELCOME_TTL_SECS`] or
//! whose recipients are all gone (covers clients that never ack).

use super::{Json, Path, Query, no_content};
use crate::auth::Auth;
use crate::bus::Target;
use crate::error::{ApiError, ApiResult, Validator};
use crate::ratelimit::{Quota, quotas};
use crate::state::AppState;
use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const IDENTITY_KEY_LEN: usize = 32;
const SIGNATURE_LEN: usize = 64;
const MAX_DEVICES: i64 = 50;
const MAX_KEY_PACKAGES: i64 = 100;
const KEY_PACKAGE_MAX: usize = 16 * 1024;
const MLS_PAYLOAD_MAX: usize = 256 * 1024;
const MAX_WELCOME_RECIPIENTS: usize = 1000;
const BACKUP_MAX: usize = 1024 * 1024;
/// Pending welcomes older than this are deleted (30 days).
pub const WELCOME_TTL_SECS: i64 = 30 * 24 * 3600;
const WELCOMES_PAGE_DEFAULT: u32 = 200;
const WELCOMES_PAGE_MAX: u32 = 500;
const KDF_PARAMS_MAX: usize = 4096;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::E2EE_DEVICES, post(register_device))
        .route(r::E2EE_DEVICE, delete(delete_device).patch(update_device))
        .route(r::USER_DEVICES, get(user_devices))
        .route(r::USER_CROSS_SIGNING, get(get_cross_signing))
        .route(r::E2EE_CROSS_SIGNING, put(put_cross_signing))
        .route(
            r::E2EE_KEY_PACKAGES,
            get(key_package_count).post(upload_key_packages),
        )
        .route(r::E2EE_KEY_PACKAGES_CLAIM, post(claim_key_packages))
        .route(
            r::E2EE_GROUP_MESSAGES,
            get(list_group_messages).post(post_group_message),
        )
        .route(r::E2EE_WELCOMES, get(welcomes))
        .route(r::E2EE_WELCOME, delete(ack_welcome))
        .route(
            r::E2EE_BACKUP,
            get(get_backup)
                .put(put_backup)
                .delete(delete_backup)
                .layer(DefaultBodyLimit::max(BACKUP_MAX * 2)),
        )
}

// ─── devices ──────────────────────────────────────────────────────────────

fn device_from_row(r: &sqlx::postgres::PgRow) -> sqlx::Result<Device> {
    Ok(Device {
        id: DeviceId(r.try_get("id")?),
        user_id: UserId(r.try_get("user_id")?),
        name: r.try_get("name")?,
        identity_key: crate::db_bytes(r.try_get("identity_key")?),
        cross_signature: r
            .try_get::<Option<Vec<u8>>, _>("cross_signature")?
            .map(crate::db_bytes),
        created_at: r.try_get("created_at")?,
        last_seen_at: r.try_get("last_seen_at")?,
    })
}

const DEVICE_COLS: &str =
    "id, user_id, name, identity_key, cross_signature, created_at, last_seen_at";

/// Everyone who should refresh `user`'s device list: anyone who can see them.
async fn notify_device_list(state: &AppState, user: UserId) {
    let mut audience = crate::gateway::socket::presence_audience(state, user).await;
    audience.push(user);
    state
        .dispatch(
            Target::Users(audience),
            Event::DeviceListUpdate { user_id: user },
        )
        .await;
}

async fn can_see(state: &AppState, viewer: UserId, target: UserId) -> ApiResult<bool> {
    Ok(viewer == target || crate::api::users::can_see_user(state, viewer, target).await?)
}

/// The session's registered (non-revoked) device, or a 400.
fn session_device(auth: &Auth) -> ApiResult<DeviceId> {
    auth.device_id
        .ok_or_else(|| ApiError::bad_request("register an E2EE device for this session first"))
}

async fn register_device(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<RegisterDeviceRequest>,
) -> ApiResult<axum::Json<Device>> {
    state.ratelimit.enforce(
        &format!("e2ee-device:{}", auth.user_id),
        Quota::new(10, 3600),
    )?;
    if auth.device_id.is_some() {
        return Err(ApiError::conflict("this session already has a device"));
    }
    let mut v = Validator::new();
    v.check("name", validate::display_text(&req.name, 1, 64));
    if req.identity_key.len() != IDENTITY_KEY_LEN {
        v.fail("identity_key", "must be a 32-byte Ed25519 public key");
    }
    if req
        .cross_signature
        .as_ref()
        .is_some_and(|s| s.len() != SIGNATURE_LEN)
    {
        v.fail("cross_signature", "must be a 64-byte signature");
    }
    v.finish()?;
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM devices WHERE user_id = $1 AND NOT revoked")
            .bind(auth.user_id.0)
            .fetch_one(&state.db)
            .await?;
    if n >= MAX_DEVICES {
        return Err(ApiError::bad_request(
            "too many devices; remove an old one first",
        ));
    }
    let id = DeviceId::new();
    let mut tx = state.db.begin().await?;
    let row = sqlx::query(&format!(
        "INSERT INTO devices (id, user_id, name, identity_key, cross_signature, last_seen_at)
         VALUES ($1,$2,$3,$4,$5, now()) RETURNING {DEVICE_COLS}"
    ))
    .bind(id.0)
    .bind(auth.user_id.0)
    .bind(req.name.trim())
    .bind(req.identity_key.as_slice())
    .bind(req.cross_signature.as_ref().map(|s| s.as_slice()))
    .fetch_one(&mut *tx)
    .await?;
    let bound =
        sqlx::query("UPDATE sessions SET device_id = $2 WHERE id = $1 AND device_id IS NULL")
            .bind(auth.session_id.0)
            .bind(id.0)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if bound != 1 {
        return Err(ApiError::conflict("this session already has a device"));
    }
    tx.commit().await?;
    notify_device_list(&state, auth.user_id).await;
    Ok(axum::Json(device_from_row(&row)?))
}

/// Rename one of the caller's own (non-revoked) devices.
async fn update_device(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<DeviceId>,
    Json(req): Json<UpdateDeviceRequest>,
) -> ApiResult<axum::Json<Device>> {
    state.ratelimit.enforce(
        &format!("e2ee-device-edit:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let mut v = Validator::new();
    v.check("name", validate::display_text(&req.name, 1, 64));
    v.finish()?;
    let row = sqlx::query(&format!(
        "UPDATE devices SET name = $3 WHERE id = $1 AND user_id = $2 AND NOT revoked RETURNING {DEVICE_COLS}"
    ))
    .bind(id.0)
    .bind(auth.user_id.0)
    .bind(req.name.trim())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("device"))?;
    notify_device_list(&state, auth.user_id).await;
    Ok(axum::Json(device_from_row(&row)?))
}

async fn delete_device(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<DeviceId>,
) -> ApiResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    let n = sqlx::query(
        "UPDATE devices SET revoked = TRUE WHERE id = $1 AND user_id = $2 AND NOT revoked",
    )
    .bind(id.0)
    .bind(auth.user_id.0)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("device"));
    }
    sqlx::query("DELETE FROM mls_key_packages WHERE device_id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE sessions SET device_id = NULL WHERE device_id = $1")
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    drop_welcome_recipients(&mut tx, &[id.0]).await?;
    tx.commit().await?;
    notify_device_list(&state, auth.user_id).await;
    Ok(no_content())
}

/// Forget pending welcomes addressed to `devices` (revoked or deleted):
/// remove them from recipient lists and delete welcomes nobody is left to
/// fetch.
pub async fn drop_welcome_recipients(
    conn: &mut sqlx::PgConnection,
    devices: &[uuid::Uuid],
) -> sqlx::Result<()> {
    if devices.is_empty() {
        return Ok(());
    }
    let emptied: Vec<(uuid::Uuid, i64)> = sqlx::query_as(
        "UPDATE mls_messages SET recipients = ARRAY(SELECT r FROM unnest(recipients) r WHERE NOT (r = ANY($1)))
         WHERE kind = 'welcome' AND recipients && $1
         RETURNING channel_id, seq, cardinality(recipients) = 0 AS empty",
    )
    .bind(devices)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .filter_map(|(c, s, empty): (uuid::Uuid, i64, bool)| empty.then_some((c, s)))
    .collect();
    if emptied.is_empty() {
        return Ok(());
    }
    let (channels, seqs): (Vec<uuid::Uuid>, Vec<i64>) = emptied.into_iter().unzip();
    sqlx::query(
        "DELETE FROM mls_messages WHERE kind = 'welcome'
           AND (channel_id, seq) IN (SELECT * FROM unnest($1::uuid[], $2::bigint[]))",
    )
    .bind(&channels)
    .bind(&seqs)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Delete welcomes older than `older_than_secs` and welcomes none of whose
/// recipients is a live device any more. Returns how many were deleted.
pub async fn prune_welcomes(state: &AppState, older_than_secs: i64) -> anyhow::Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM mls_messages m WHERE m.kind = 'welcome' AND (
             m.created_at < now() - make_interval(secs => $1::float8)
             OR NOT EXISTS (SELECT 1 FROM devices d WHERE d.id = ANY(m.recipients) AND NOT d.revoked))",
    )
    .bind(older_than_secs as f64)
    .execute(&state.db)
    .await?
    .rows_affected())
}

/// Background worker: hourly welcome pruning.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            match prune_welcomes(&state, WELCOME_TTL_SECS).await {
                Ok(0) => {}
                Ok(n) => tracing::debug!(n, "pruned MLS welcomes"),
                Err(e) => tracing::warn!(?e, "MLS welcome pruning failed"),
            }
        }
    });
}

async fn user_devices(
    State(state): State<AppState>,
    auth: Auth,
    Path(user): Path<UserId>,
) -> ApiResult<axum::Json<Vec<Device>>> {
    if !can_see(&state, auth.user_id, user).await? {
        return Err(ApiError::not_found("user"));
    }
    let rows = sqlx::query(&format!(
        "SELECT {DEVICE_COLS} FROM devices WHERE user_id = $1 AND NOT revoked ORDER BY created_at, id"
    ))
    .bind(user.0)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.iter()
            .map(device_from_row)
            .collect::<sqlx::Result<_>>()?,
    ))
}

// ─── cross-signing ────────────────────────────────────────────────────────

async fn get_cross_signing(
    State(state): State<AppState>,
    auth: Auth,
    Path(user): Path<UserId>,
) -> ApiResult<axum::Json<CrossSigningKey>> {
    if !can_see(&state, auth.user_id, user).await? {
        return Err(ApiError::not_found("user"));
    }
    let row: Option<(Vec<u8>, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as("SELECT master_key, updated_at FROM cross_signing_keys WHERE user_id = $1")
            .bind(user.0)
            .fetch_optional(&state.db)
            .await?;
    let (key, updated_at) = row.ok_or_else(|| ApiError::not_found("cross-signing key"))?;
    Ok(axum::Json(CrossSigningKey {
        user_id: user,
        master_key: crate::db_bytes(key),
        updated_at,
    }))
}

async fn put_cross_signing(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<SetCrossSigningRequest>,
) -> ApiResult<StatusCode> {
    state.ratelimit.enforce(
        &format!("e2ee-xsign:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let mut v = Validator::new();
    if req.master_key.len() != IDENTITY_KEY_LEN {
        v.fail("master_key", "must be a 32-byte Ed25519 public key");
    }
    if req.device_signatures.len() > MAX_DEVICES as usize {
        v.fail("device_signatures", "too many signatures");
    }
    if req
        .device_signatures
        .iter()
        .any(|(_, s)| s.len() != SIGNATURE_LEN)
    {
        v.fail("device_signatures", "signatures must be 64 bytes");
    }
    v.finish()?;
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO cross_signing_keys (user_id, master_key, updated_at) VALUES ($1,$2, now())
         ON CONFLICT (user_id) DO UPDATE SET master_key = $2, updated_at = now()",
    )
    .bind(auth.user_id.0)
    .bind(req.master_key.as_slice())
    .execute(&mut *tx)
    .await?;
    for (device, sig) in &req.device_signatures {
        let n = sqlx::query(
            "UPDATE devices SET cross_signature = $3 WHERE id = $1 AND user_id = $2 AND NOT revoked",
        )
        .bind(device.0)
        .bind(auth.user_id.0)
        .bind(sig.as_slice())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(ApiError::field("device_signatures", "unknown device"));
        }
    }
    tx.commit().await?;
    notify_device_list(&state, auth.user_id).await;
    Ok(no_content())
}

// ─── key packages ─────────────────────────────────────────────────────────

async fn count_for(state: &AppState, device: DeviceId) -> ApiResult<u32> {
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM mls_key_packages WHERE device_id = $1")
        .bind(device.0)
        .fetch_one(&state.db)
        .await?;
    Ok(n.max(0) as u32)
}

async fn key_package_count(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<KeyPackageCount>> {
    let device = session_device(&auth)?;
    Ok(axum::Json(KeyPackageCount {
        count: count_for(&state, device).await?,
    }))
}

async fn upload_key_packages(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<UploadKeyPackagesRequest>,
) -> ApiResult<axum::Json<KeyPackageCount>> {
    let device = session_device(&auth)?;
    state
        .ratelimit
        .enforce(&format!("e2ee-kp:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    if req.key_packages.is_empty() || req.key_packages.len() > MAX_KEY_PACKAGES as usize {
        return Err(ApiError::field("key_packages", "1-100 key packages"));
    }
    if req
        .key_packages
        .iter()
        .any(|k| k.is_empty() || k.len() > KEY_PACKAGE_MAX)
    {
        return Err(ApiError::field(
            "key_packages",
            "each key package must be 1 byte - 16 KiB",
        ));
    }
    let mut tx = state.db.begin().await?;
    // Lock the device row so concurrent uploads can't overshoot the cap.
    let live: Option<bool> = sqlx::query_scalar(
        "SELECT NOT revoked FROM devices WHERE id = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(device.0)
    .bind(auth.user_id.0)
    .fetch_optional(&mut *tx)
    .await?;
    if live != Some(true) {
        return Err(ApiError::bad_request("device has been revoked"));
    }
    let existing: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mls_key_packages WHERE device_id = $1")
            .bind(device.0)
            .fetch_one(&mut *tx)
            .await?;
    if existing + req.key_packages.len() as i64 > MAX_KEY_PACKAGES {
        return Err(ApiError::field(
            "key_packages",
            format!("at most {MAX_KEY_PACKAGES} key packages per device"),
        ));
    }
    for kp in &req.key_packages {
        sqlx::query("INSERT INTO mls_key_packages (id, device_id, user_id, key_package) VALUES ($1,$2,$3,$4)")
            .bind(uuid::Uuid::now_v7())
            .bind(device.0)
            .bind(auth.user_id.0)
            .bind(kp.as_slice())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(axum::Json(KeyPackageCount {
        count: count_for(&state, device).await?,
    }))
}

async fn claim_key_packages(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<ClaimKeyPackagesRequest>,
) -> ApiResult<axum::Json<Vec<ClaimedKeyPackage>>> {
    state
        .ratelimit
        .enforce(&format!("e2ee-claim:{}", auth.user_id), Quota::new(60, 60))?;
    let users: Vec<UserId> = req
        .users
        .iter()
        .copied()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if users.is_empty() || users.len() > 100 {
        return Err(ApiError::field("users", "1-100 users"));
    }
    for u in &users {
        if !can_see(&state, auth.user_id, *u).await? {
            return Err(ApiError::not_found("user"));
        }
    }
    let ids: Vec<uuid::Uuid> = users.iter().map(|u| u.0).collect();
    let mut out: Vec<ClaimedKeyPackage> = vec![];
    let mut served: HashSet<uuid::Uuid> = HashSet::new();
    // Pick the oldest package per live device, then delete-and-return them.
    // DELETE … RETURNING guarantees a package is never handed out twice; a
    // concurrent claimer that lost a race simply retries for that device.
    for _ in 0..3 {
        let picks: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT ON (k.device_id) k.id FROM mls_key_packages k
             JOIN devices d ON d.id = k.device_id AND NOT d.revoked
             WHERE k.user_id = ANY($1) AND ($2::uuid IS NULL OR k.device_id <> $2) AND NOT (k.device_id = ANY($3))
             ORDER BY k.device_id, k.created_at, k.id",
        )
        .bind(&ids)
        .bind(auth.device_id.map(|d| d.0))
        .bind(served.iter().copied().collect::<Vec<_>>())
        .fetch_all(&state.db)
        .await?;
        if picks.is_empty() {
            break;
        }
        let rows: Vec<(uuid::Uuid, uuid::Uuid, Vec<u8>)> = sqlx::query_as(
            "DELETE FROM mls_key_packages WHERE id = ANY($1) RETURNING user_id, device_id, key_package",
        )
        .bind(&picks)
        .fetch_all(&state.db)
        .await?;
        let complete = rows.len() == picks.len();
        for (u, d, kp) in rows {
            if served.insert(d) {
                out.push(ClaimedKeyPackage {
                    user_id: UserId(u),
                    device_id: DeviceId(d),
                    key_package: crate::db_bytes(kp),
                });
            }
        }
        if complete {
            break;
        }
    }
    Ok(axum::Json(out))
}

// ─── group messages ───────────────────────────────────────────────────────

/// MLS group id = the channel id's 16 bytes.
fn group_id(channel: ChannelId) -> miackalvin_proto::bytes::Bytes {
    crate::db_bytes(channel.0.as_bytes().to_vec())
}

fn kind_str(k: MlsEnvelopeKind) -> &'static str {
    match k {
        MlsEnvelopeKind::Handshake => "handshake",
        MlsEnvelopeKind::Welcome => "welcome",
        MlsEnvelopeKind::GroupInfo => "group_info",
    }
}

fn parse_kind(s: &str) -> MlsEnvelopeKind {
    match s {
        "welcome" => MlsEnvelopeKind::Welcome,
        "group_info" => MlsEnvelopeKind::GroupInfo,
        _ => MlsEnvelopeKind::Handshake,
    }
}

fn envelope_from_row(r: &sqlx::postgres::PgRow) -> sqlx::Result<MlsEnvelope> {
    Ok(MlsEnvelope {
        seq: r.try_get::<i64, _>("seq")?.max(0) as u64,
        group_id: group_id(ChannelId(r.try_get("channel_id")?)),
        sender_device: DeviceId(r.try_get("sender_device")?),
        kind: parse_kind(&r.try_get::<String, _>("kind")?),
        payload: crate::db_bytes(r.try_get("payload")?),
        created_at: r.try_get("created_at")?,
    })
}

/// The user must see the channel, and it must be end-to-end encrypted.
async fn e2ee_channel(
    state: &AppState,
    user: UserId,
    c: ChannelId,
) -> ApiResult<crate::perms::ChannelAccess> {
    let access = state
        .perms
        .require_channel(user, c, Permissions::VIEW_CHANNEL)
        .await?;
    if !access.e2ee {
        return Err(ApiError::bad_request("channel is not end-to-end encrypted"));
    }
    Ok(access)
}

async fn list_group_messages(
    State(state): State<AppState>,
    auth: Auth,
    Path(channel): Path<ChannelId>,
    Query(q): Query<MlsQuery>,
) -> ApiResult<axum::Json<Vec<MlsEnvelope>>> {
    e2ee_channel(&state, auth.user_id, channel).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 500) as i64;
    let rows = sqlx::query(
        "SELECT channel_id, seq, sender_device, kind, payload, created_at FROM mls_messages
         WHERE channel_id = $1 AND seq > $2 AND (kind <> 'welcome' OR $3 = ANY(recipients))
         ORDER BY seq LIMIT $4",
    )
    .bind(channel.0)
    .bind(q.after_seq.min(i64::MAX as u64) as i64)
    .bind(auth.device_id.map(|d| d.0))
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.iter()
            .map(envelope_from_row)
            .collect::<sqlx::Result<_>>()?,
    ))
}

async fn post_group_message(
    State(state): State<AppState>,
    auth: Auth,
    Path(channel): Path<ChannelId>,
    Json(req): Json<PostMlsRequest>,
) -> ApiResult<axum::Json<PostMlsResponse>> {
    let access = e2ee_channel(&state, auth.user_id, channel).await?;
    let device = session_device(&auth)?;
    state
        .ratelimit
        .enforce(&format!("e2ee-mls:{}", auth.user_id), Quota::new(120, 60))?;
    let mut v = Validator::new();
    if req.payload.is_empty() || req.payload.len() > MLS_PAYLOAD_MAX {
        v.fail("payload", "payload must be 1 byte - 256 KiB");
    }
    match req.kind {
        MlsEnvelopeKind::Handshake if req.epoch.is_none() => {
            v.fail(
                "epoch",
                "handshakes must name the epoch they were created in",
            );
        }
        MlsEnvelopeKind::Welcome
            if req.recipients.is_empty() || req.recipients.len() > MAX_WELCOME_RECIPIENTS =>
        {
            v.fail("recipients", "welcomes need 1-1000 recipient devices");
        }
        MlsEnvelopeKind::Handshake | MlsEnvelopeKind::GroupInfo if !req.recipients.is_empty() => {
            v.fail("recipients", "only welcomes have recipients");
        }
        _ => {}
    }
    v.finish()?;

    // Welcome recipients: live devices of users who can see the channel.
    let mut recipients: Vec<uuid::Uuid> = req.recipients.iter().map(|d| d.0).collect();
    recipients.sort();
    recipients.dedup();
    let mut recipient_users: Vec<UserId> = vec![];
    if req.kind == MlsEnvelopeKind::Welcome {
        let rows: Vec<(uuid::Uuid, uuid::Uuid)> =
            sqlx::query_as("SELECT id, user_id FROM devices WHERE id = ANY($1) AND NOT revoked")
                .bind(&recipients)
                .fetch_all(&state.db)
                .await?;
        if rows.len() != recipients.len() {
            return Err(ApiError::field("recipients", "unknown device"));
        }
        let owners: HashMap<uuid::Uuid, bool> = {
            let mut m = HashMap::new();
            for (_, u) in &rows {
                if !m.contains_key(u) {
                    let ok = state.perms.channel(UserId(*u), channel).await.is_ok();
                    m.insert(*u, ok);
                }
            }
            m
        };
        if owners.values().any(|ok| !ok) {
            return Err(ApiError::field(
                "recipients",
                "recipients must be members of the channel",
            ));
        }
        recipient_users = owners.keys().copied().map(UserId).collect();
    }

    let mut tx = state.db.begin().await?;
    sqlx::query("INSERT INTO mls_groups (channel_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(channel.0)
        .execute(&mut *tx)
        .await?;
    let (epoch, seq): (i64, i64) =
        sqlx::query_as("SELECT epoch, next_seq FROM mls_groups WHERE channel_id = $1 FOR UPDATE")
            .bind(channel.0)
            .fetch_one(&mut *tx)
            .await?;
    let is_commit = req.kind == MlsEnvelopeKind::Handshake;
    if is_commit && req.epoch != Some(epoch.max(0) as u64) {
        return Err(ApiError::conflict(format!(
            "epoch mismatch: the group is at epoch {epoch}; fetch and apply pending handshakes first"
        )));
    }
    sqlx::query(
        "UPDATE mls_groups SET next_seq = next_seq + 1, epoch = epoch + $2 WHERE channel_id = $1",
    )
    .bind(channel.0)
    .bind(if is_commit { 1i64 } else { 0 })
    .execute(&mut *tx)
    .await?;
    let created_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "INSERT INTO mls_messages (channel_id, seq, sender_device, kind, payload, recipients)
         VALUES ($1,$2,$3,$4,$5,$6) RETURNING created_at",
    )
    .bind(channel.0)
    .bind(seq)
    .bind(device.0)
    .bind(kind_str(req.kind))
    .bind(req.payload.as_slice())
    .bind(&recipients)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    let envelope = MlsEnvelope {
        seq: seq as u64,
        group_id: group_id(channel),
        sender_device: device,
        kind: req.kind,
        payload: req.payload,
        created_at,
    };
    let target = if req.kind == MlsEnvelopeKind::Welcome {
        Target::Users(recipient_users)
    } else {
        crate::api::messages::channel_target(&state, channel, access.guild_id).await
    };
    state.dispatch(target, Event::MlsMessage(envelope)).await;
    Ok(axum::Json(PostMlsResponse { seq: seq as u64 }))
}

async fn welcomes(
    State(state): State<AppState>,
    auth: Auth,
    Query(q): Query<WelcomesQuery>,
) -> ApiResult<axum::Json<Vec<MlsEnvelope>>> {
    let device = session_device(&auth)?;
    let limit = q
        .limit
        .unwrap_or(WELCOMES_PAGE_DEFAULT)
        .clamp(1, WELCOMES_PAGE_MAX) as i64;
    // Keyset cursor: `after_channel` alone skips that whole channel.
    let cursor = match (q.after_channel, q.after_seq) {
        (None, None) => None,
        (Some(c), seq) => Some((c.0, seq.map_or(i64::MAX, |s| s.min(i64::MAX as u64) as i64))),
        (None, Some(_)) => {
            return Err(ApiError::field("after_seq", "requires after_channel"));
        }
    };
    let rows = sqlx::query(
        "SELECT channel_id, seq, sender_device, kind, payload, created_at FROM mls_messages
         WHERE kind = 'welcome' AND recipients @> ARRAY[$1]::uuid[]
           AND ($2::uuid IS NULL OR (channel_id, seq) > ($2, $3))
         ORDER BY channel_id, seq LIMIT $4",
    )
    .bind(device.0)
    .bind(cursor.map(|c| c.0))
    .bind(cursor.map_or(0, |c| c.1))
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.iter()
            .map(envelope_from_row)
            .collect::<sqlx::Result<_>>()?,
    ))
}

/// The current device processed a welcome: stop listing it for this device,
/// and delete it once every recipient has acked.
async fn ack_welcome(
    State(state): State<AppState>,
    auth: Auth,
    Path((channel, seq)): Path<(ChannelId, u64)>,
) -> ApiResult<StatusCode> {
    let device = session_device(&auth)?;
    let not_found = || ApiError::not_found("welcome");
    let seq = i64::try_from(seq).map_err(|_| not_found())?;
    let mut tx = state.db.begin().await?;
    let remaining: i32 = sqlx::query_scalar(
        "UPDATE mls_messages SET recipients = array_remove(recipients, $3)
         WHERE channel_id = $1 AND seq = $2 AND kind = 'welcome' AND recipients @> ARRAY[$3]::uuid[]
         RETURNING cardinality(recipients)",
    )
    .bind(channel.0)
    .bind(seq)
    .bind(device.0)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if remaining == 0 {
        sqlx::query(
            "DELETE FROM mls_messages WHERE channel_id = $1 AND seq = $2 AND kind = 'welcome'",
        )
        .bind(channel.0)
        .bind(seq)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(no_content())
}

// ─── key backup ───────────────────────────────────────────────────────────

async fn get_backup(State(state): State<AppState>, auth: Auth) -> ApiResult<axum::Json<KeyBackup>> {
    let row: Option<(
        i32,
        serde_json::Value,
        Vec<u8>,
        chrono::DateTime<chrono::Utc>,
    )> = sqlx::query_as(
        "SELECT version, kdf_params, ciphertext, updated_at FROM key_backups WHERE user_id = $1",
    )
    .bind(auth.user_id.0)
    .fetch_optional(&state.db)
    .await?;
    let (version, kdf_params, ct, updated_at) =
        row.ok_or_else(|| ApiError::not_found("key backup"))?;
    Ok(axum::Json(KeyBackup {
        version: version.max(0) as u32,
        kdf_params,
        ciphertext: crate::db_bytes(ct),
        updated_at,
    }))
}

async fn put_backup(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<PutKeyBackupRequest>,
) -> ApiResult<StatusCode> {
    state.ratelimit.enforce(
        &format!("e2ee-backup:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    if req.ciphertext.is_empty() || req.ciphertext.len() > BACKUP_MAX {
        return Err(ApiError::too_large("backup must be at most 1 MiB"));
    }
    if !req.kdf_params.is_object() || req.kdf_params.to_string().len() > KDF_PARAMS_MAX {
        return Err(ApiError::field("kdf_params", "must be a small JSON object"));
    }
    if req.version > i32::MAX as u32 {
        return Err(ApiError::field("version", "out of range"));
    }
    sqlx::query(
        "INSERT INTO key_backups (user_id, version, kdf_params, ciphertext, updated_at) VALUES ($1,$2,$3,$4, now())
         ON CONFLICT (user_id) DO UPDATE SET version = $2, kdf_params = $3, ciphertext = $4, updated_at = now()",
    )
    .bind(auth.user_id.0)
    .bind(req.version as i32)
    .bind(&req.kdf_params)
    .bind(req.ciphertext.as_slice())
    .execute(&state.db)
    .await?;
    Ok(no_content())
}

async fn delete_backup(State(state): State<AppState>, auth: Auth) -> ApiResult<StatusCode> {
    sqlx::query("DELETE FROM key_backups WHERE user_id = $1")
        .bind(auth.user_id.0)
        .execute(&state.db)
        .await?;
    Ok(no_content())
}
