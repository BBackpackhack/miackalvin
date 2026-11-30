//! Uploads (`POST /uploads?kind=`) and media serving (`GET /media/{*key}`).
//!
//! Pipeline: stream the multipart `file` field with a per-kind byte cap →
//! sniff the real type from magic bytes (client content types / extensions
//! are ignored) → per-kind allow-list → process (images re-encoded / resized
//! / thumbnailed, audio probed for duration, E2EE blobs untouched) → store
//! under `{kind}/{random}.{ext}` → `uploads` row owned by the uploader.
//! Unclaimed uploads are swept after 24 hours.
//!
//! GIF-library uploads (`kind=gif`) that are animated GIFs are additionally
//! transcoded to animated lossy WebP (see [`transcode_gif_upload`]); message
//! attachments keep the user's original file.

use super::{Path, Query};
use crate::auth::Auth;
use crate::error::{ApiError, ApiResult};
use crate::media::process::{self, Category, ImageSpec, Thumbnail};
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::{DefaultBodyLimit, Multipart, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use miackalvin_proto::limits::*;
use miackalvin_proto::rest::{UploadKind, UploadResponse};
use miackalvin_proto::routes as r;
use miackalvin_proto::validate::is_safe_storage_key;
use miackalvin_proto::*;
use serde::Deserialize;
use std::time::Duration;

/// Absolute ceiling for any single upload, whatever the instance setting says.
pub const UPLOAD_HARD_CAP: u64 = 1 << 30;
/// Allowance for multipart framing and small non-file fields.
const FORM_OVERHEAD: u64 = 64 * 1024;
/// Longest accepted voice message.
pub const VOICE_MESSAGE_MAX_SECS: f32 = 20.0 * 60.0;
/// Unclaimed uploads older than this are deleted.
const UNCLAIMED_TTL_SECS: i64 = 24 * 3600;
/// GIF → WebP transcodes running at once (each keeps a core busy).
static TRANSCODE_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// Wall-clock bound for one transcode, and for waiting for a free slot.
const TRANSCODE_TIMEOUT: Duration = Duration::from_secs(20);

pub fn router() -> Router<AppState> {
    Router::new().route(
        r::UPLOADS,
        post(upload).layer(DefaultBodyLimit::max(
            (UPLOAD_HARD_CAP + FORM_OVERHEAD) as usize,
        )),
    )
}

/// `/media/{*key}` serving.
pub fn media_router() -> Router<AppState> {
    Router::new().route(r::MEDIA, get(serve_media))
}

/// Background worker: hourly removal of uploads nobody referenced.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            if let Err(e) = sweep_unclaimed(&state, UNCLAIMED_TTL_SECS).await {
                tracing::warn!(?e, "unclaimed upload sweep failed");
            }
        }
    });
}

/// Delete unclaimed uploads older than `older_than_secs` (DB rows + blobs).
pub async fn sweep_unclaimed(state: &AppState, older_than_secs: i64) -> anyhow::Result<usize> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "DELETE FROM uploads WHERE NOT claimed AND created_at < now() - make_interval(secs => $1::float8)
         RETURNING key, thumbnail_key",
    )
    .bind(older_than_secs as f64)
    .fetch_all(&state.db)
    .await?;
    for (key, thumb) in &rows {
        state.storage.delete(key).await?;
        if let Some(t) = thumb {
            state.storage.delete(t).await?;
        }
    }
    Ok(rows.len())
}

/// Per-kind byte cap (`None` = instance maximum only).
pub fn kind_cap(kind: UploadKind) -> Option<u64> {
    use UploadKind::*;
    Some(match kind {
        Emoji => EMOJI_MAX_BYTES as u64,
        Sticker => STICKER_MAX_BYTES as u64,
        Sound => SOUND_MAX_BYTES as u64,
        Gif => GIF_MAX_BYTES as u64,
        Avatar | GuildIcon | RoleIcon | Cosmetic => AVATAR_MAX_BYTES as u64,
        Banner | GuildBanner | GuildSplash | EventCover | ThemeBackground => {
            BANNER_MAX_BYTES as u64
        }
        Attachment | EncryptedAttachment | VoiceMessage => return None,
    })
}

/// Image handling per kind (`None` = not an image kind).
fn image_spec(kind: UploadKind) -> Option<ImageSpec> {
    use UploadKind::*;
    let s = |max_dim, thumbnail| ImageSpec {
        max_dim,
        allow_animated: true,
        thumbnail,
    };
    Some(match kind {
        Avatar | GuildIcon | Cosmetic => s(512, Thumbnail::Never),
        RoleIcon => s(128, Thumbnail::Never),
        Emoji => s(128, Thumbnail::Never),
        Sticker => s(320, Thumbnail::Never),
        Banner | GuildBanner | GuildSplash | EventCover => s(1920, Thumbnail::Never),
        ThemeBackground => s(2560, Thumbnail::Never),
        Gif => s(1024, Thumbnail::Always),
        Attachment => s(IMAGE_MAX_DIMENSION, Thumbnail::IfLarge),
        Sound | VoiceMessage | EncryptedAttachment => return None,
    })
}

pub async fn instance_max_upload(state: &AppState) -> ApiResult<u64> {
    let v: i64 = sqlx::query_scalar("SELECT max_upload_bytes FROM instance_settings")
        .fetch_one(&state.db)
        .await?;
    Ok((v.max(0) as u64).min(UPLOAD_HARD_CAP))
}

/// Effective byte limit for `kind` on this instance.
pub async fn upload_limit(state: &AppState, kind: UploadKind) -> ApiResult<u64> {
    let max = instance_max_upload(state).await?;
    Ok(match kind_cap(kind) {
        Some(c) => c.min(max),
        None => max,
    })
}

#[derive(Deserialize)]
struct UploadQuery {
    kind: UploadKind,
}

/// The processed result ready to store.
struct Prepared {
    data: ::bytes::Bytes,
    mime: String,
    ext: String,
    width: Option<u32>,
    height: Option<u32>,
    duration_secs: Option<f32>,
    animated: bool,
    /// Validated animation frames (1 for anything static).
    frames: usize,
    thumbnail: Option<Vec<u8>>,
}

fn unsupported(msg: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::UnsupportedMediaType, msg)
}

fn process_err(e: process::ProcessError) -> ApiError {
    match e {
        process::ProcessError::Unsupported(t) => unsupported(format!("unsupported file type: {t}")),
        other => ApiError::field("file", other.to_string()),
    }
}

/// Validate + transform `data` for `kind`. CPU-heavy; run on a blocking thread.
fn prepare(kind: UploadKind, data: Vec<u8>) -> ApiResult<Prepared> {
    if kind == UploadKind::EncryptedAttachment {
        // Ciphertext: opaque, never inspected.
        return Ok(Prepared {
            data: data.into(),
            mime: "application/octet-stream".into(),
            ext: "bin".into(),
            width: None,
            height: None,
            duration_secs: None,
            animated: false,
            frames: 1,
            thumbnail: None,
        });
    }
    let sniffed = process::sniff(&data);
    if let Some(spec) = image_spec(kind) {
        if sniffed.category == Category::Image {
            let img = process::process_image(&data, spec).map_err(process_err)?;
            return Ok(Prepared {
                data: img.data.into(),
                mime: img.mime.into(),
                ext: img.ext.into(),
                width: Some(img.width),
                height: Some(img.height),
                duration_secs: None,
                animated: img.animated,
                frames: img.frames,
                thumbnail: img.thumbnail,
            });
        }
        if kind != UploadKind::Attachment {
            return Err(unsupported(
                "expected a PNG, JPEG, GIF or WebP image (detected from file contents)",
            ));
        }
    }
    match kind {
        UploadKind::Sound | UploadKind::VoiceMessage => {
            let audio_like = sniffed.category == Category::Audio || sniffed.ext == "webm";
            if !audio_like {
                return Err(unsupported(
                    "expected an audio file (mp3, ogg/opus, wav, flac, m4a or webm)",
                ));
            }
            let info = process::probe_audio(&data, &sniffed.ext).map_err(process_err)?;
            if kind == UploadKind::Sound && info.duration_secs * 1000.0 > SOUND_MAX_MS as f32 {
                return Err(ApiError::field(
                    "file",
                    format!(
                        "sounds must be at most {:.1} seconds",
                        SOUND_MAX_MS as f32 / 1000.0
                    ),
                ));
            }
            if kind == UploadKind::VoiceMessage && info.duration_secs > VOICE_MESSAGE_MAX_SECS {
                return Err(ApiError::field("file", "voice message is too long"));
            }
            let mime = if sniffed.ext == "webm" {
                "audio/webm".to_string()
            } else {
                sniffed.mime
            };
            Ok(Prepared {
                data: data.into(),
                mime,
                ext: sniffed.ext,
                width: None,
                height: None,
                duration_secs: Some(info.duration_secs),
                animated: false,
                frames: 1,
                thumbnail: None,
            })
        }
        _ => {
            // Generic attachment (images were handled above).
            let mut p = Prepared {
                data: data.into(),
                mime: sniffed.mime.clone(),
                ext: sniffed.ext.clone(),
                width: None,
                height: None,
                duration_secs: None,
                animated: false,
                frames: 1,
                thumbnail: None,
            };
            match sniffed.category {
                Category::Audio => match process::probe_audio(&p.data, &sniffed.ext) {
                    Ok(info) => p.duration_secs = Some(info.duration_secs),
                    Err(_) => {
                        // Not playable: never offer it inline.
                        p.mime = "application/octet-stream".into();
                        p.ext = "bin".into();
                    }
                },
                Category::Video => {
                    p.duration_secs = process::probe_audio(&p.data, &sniffed.ext)
                        .ok()
                        .map(|i| i.duration_secs)
                        .filter(|d| *d > 0.0);
                }
                _ => {}
            }
            Ok(p)
        }
    }
}

/// GIF library uploads: replace an animated GIF by an animated lossy WebP
/// (same frame timing and loop count, downscaled to `max_dim`) when that is
/// smaller. The work is bounded by the pixel × frame budget of
/// [`process::TranscodeLimits`] (checked up front from the validated frame
/// count, and again while encoding), a process-wide slot limit and a
/// deadline; whenever any of those trips, the already-validated original GIF
/// is kept. The static first-frame thumbnail is unaffected.
async fn transcode_gif_upload(mut p: Prepared, max_dim: u32) -> Prepared {
    if !p.animated || p.mime != "image/gif" {
        return p;
    }
    let mut limits = process::TranscodeLimits::new(max_dim);
    let canvas = p.width.unwrap_or(0) as u64 * p.height.unwrap_or(0) as u64;
    if canvas.saturating_mul(p.frames as u64) > limits.max_pixels {
        tracing::debug!(
            frames = p.frames,
            canvas,
            "GIF over the transcoding budget; kept as-is"
        );
        return p;
    }
    let Ok(Ok(_slot)) = tokio::time::timeout(TRANSCODE_TIMEOUT, TRANSCODE_SLOTS.acquire()).await
    else {
        tracing::warn!("GIF transcoder busy; kept as-is");
        return p;
    };
    limits.deadline = Some(std::time::Instant::now() + TRANSCODE_TIMEOUT);
    let src = p.data.clone();
    // The deadline is checked between frames; the outer timeout only guards
    // against a single pathological frame.
    let job = tokio::task::spawn_blocking(move || process::transcode_gif(&src, limits));
    let webp = match tokio::time::timeout(TRANSCODE_TIMEOUT + Duration::from_secs(5), job).await {
        Ok(Ok(Ok(t))) => t,
        Ok(Ok(Err(e))) => {
            tracing::info!(error = %e, "GIF not transcoded; kept as-is");
            return p;
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "GIF transcoder panicked; kept as-is");
            return p;
        }
        Err(_) => {
            tracing::warn!("GIF transcoding timed out; kept as-is");
            return p;
        }
    };
    if webp.data.len() >= p.data.len() {
        return p;
    }
    p.data = webp.data.into();
    p.mime = "image/webp".into();
    p.ext = "webp".into();
    p.width = Some(webp.width);
    p.height = Some(webp.height);
    p
}

fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !miackalvin_proto::validate::is_forbidden_char(*c))
        .take(255)
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').to_string();
    if cleaned.is_empty() {
        "file".into()
    } else {
        cleaned
    }
}

fn multipart_err(e: axum::extract::multipart::MultipartError) -> ApiError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::too_large("file too large")
    } else {
        ApiError::bad_request(format!("invalid multipart body: {}", e.body_text()))
    }
}

async fn upload(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
    Query(q): Query<UploadQuery>,
    multipart: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> ApiResult<axum::Json<UploadResponse>> {
    state
        .ratelimit
        .enforce(&format!("upload:{}", auth.user_id), quotas::UPLOAD)?;
    let limit = upload_limit(&state, q.kind).await?;
    let too_large = || ApiError::too_large(format!("file exceeds the {limit} byte limit"));
    if let Some(len) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        && len > limit + FORM_OVERHEAD
    {
        return Err(too_large());
    }
    let mut multipart = multipart
        .map_err(|e| ApiError::bad_request(format!("expected multipart: {}", e.body_text())))?;
    let mut file: Option<(String, Vec<u8>)> = None;
    let mut extra = 0u64;
    while let Some(mut field) = multipart.next_field().await.map_err(multipart_err)? {
        if field.name() == Some("file") && file.is_none() {
            let filename = sanitize_filename(field.file_name().unwrap_or("file"));
            let mut buf: Vec<u8> = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(multipart_err)? {
                if (buf.len() + chunk.len()) as u64 > limit {
                    return Err(too_large());
                }
                buf.extend_from_slice(&chunk);
            }
            file = Some((filename, buf));
        } else {
            while let Some(chunk) = field.chunk().await.map_err(multipart_err)? {
                extra += chunk.len() as u64;
                if extra > FORM_OVERHEAD {
                    return Err(ApiError::bad_request("unexpected form data"));
                }
            }
        }
    }
    let (filename, data) = file.ok_or_else(|| ApiError::field("file", "missing file field"))?;
    if data.is_empty() {
        return Err(ApiError::field("file", "file is empty"));
    }

    // Quota (0 = unlimited).
    let quota = state.config.storage.user_quota_bytes;
    if quota > 0 {
        let used: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(size), 0)::bigint FROM uploads WHERE owner_id = $1",
        )
        .bind(auth.user_id.0)
        .fetch_one(&state.db)
        .await?;
        if used.max(0) as u64 + data.len() as u64 > quota {
            return Err(ApiError::too_large("storage quota exceeded"));
        }
    }

    let kind = q.kind;
    let prepared = tokio::task::spawn_blocking(move || prepare(kind, data))
        .await
        .map_err(|e| ApiError::from(anyhow::anyhow!("upload processing panicked: {e}")))??;
    let prepared = match image_spec(kind) {
        Some(spec) if kind == UploadKind::Gif => transcode_gif_upload(prepared, spec.max_dim).await,
        _ => prepared,
    };

    let kind_str = crate::db::enum_str(&kind);
    let stem = hex::encode(crate::util::random_bytes(16));
    let key = format!("{kind_str}/{stem}.{}", prepared.ext);
    let thumb_key = prepared
        .thumbnail
        .as_ref()
        .map(|_| format!("{kind_str}/{stem}_t.webp"));
    let size = prepared.data.len() as u64;
    let sha = crate::util::sha256(&prepared.data);
    state
        .storage
        .put(&key, prepared.data, &prepared.mime)
        .await?;
    if let (Some(tk), Some(t)) = (&thumb_key, prepared.thumbnail) {
        state.storage.put(tk, t.into(), "image/webp").await?;
    }
    let id = AttachmentId::new();
    let inserted = sqlx::query(
        "INSERT INTO uploads (id, owner_id, kind, key, filename, content_type, size, width, height, duration_secs, thumbnail_key, animated, sha256)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(id.0)
    .bind(auth.user_id.0)
    .bind(&kind_str)
    .bind(&key)
    .bind(&filename)
    .bind(&prepared.mime)
    .bind(size as i64)
    .bind(prepared.width.map(|v| v as i32))
    .bind(prepared.height.map(|v| v as i32))
    .bind(prepared.duration_secs)
    .bind(&thumb_key)
    .bind(prepared.animated)
    .bind(&sha)
    .execute(&state.db)
    .await;
    if let Err(e) = inserted {
        let _ = state.storage.delete(&key).await;
        if let Some(tk) = &thumb_key {
            let _ = state.storage.delete(tk).await;
        }
        return Err(e.into());
    }
    Ok(axum::Json(UploadResponse {
        upload_id: id,
        key,
        content_type: prepared.mime,
        size,
        width: prepared.width,
        height: prepared.height,
        duration_secs: prepared.duration_secs,
        thumbnail_key: thumb_key,
        animated: prepared.animated,
    }))
}

// ─── serving ──────────────────────────────────────────────────────────────

/// Content type for a key we wrote ourselves, from its extension.
pub fn content_type_for_ext(key: &str) -> &'static str {
    match key.rsplit('.').next().unwrap_or("") {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "txt" => "text/plain; charset=utf-8",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// `attachment; filename="…"; filename*=UTF-8''…` with safe encoding.
fn content_disposition(filename: Option<&str>) -> String {
    let Some(name) = filename else {
        return "attachment".into();
    };
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut pct = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            pct.push(b as char);
        } else {
            pct.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{pct}")
}

/// Parse a single `bytes=` range against `len`. `Err(())` = unsatisfiable.
fn parse_range(h: &str, len: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = h.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None; // multiple ranges: serve the whole thing
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    if len == 0 {
        return Some(Err(()));
    }
    let r = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        if n == 0 {
            return Some(Err(()));
        }
        (len.saturating_sub(n), len - 1)
    } else {
        let start: u64 = a.parse().ok()?;
        let end: u64 = if b.is_empty() {
            len - 1
        } else {
            b.parse::<u64>().ok()?.min(len - 1)
        };
        if start > end || start >= len {
            return Some(Err(()));
        }
        (start, end)
    };
    Some(Ok(r))
}

async fn lookup_media_type(state: &AppState, key: &str) -> ApiResult<(String, Option<String>)> {
    let row: Option<(String, String, bool)> = sqlx::query_as(
        "SELECT content_type, filename, key = $1 FROM uploads WHERE key = $1 OR thumbnail_key = $1 LIMIT 1",
    )
    .bind(key)
    .fetch_optional(&state.db)
    .await?;
    if let Some((ct, filename, main)) = row {
        return Ok(if main {
            (ct, Some(filename))
        } else {
            ("image/webp".into(), None)
        });
    }
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT content_type, filename FROM attachments WHERE key = $1 LIMIT 1")
            .bind(key)
            .fetch_optional(&state.db)
            .await?;
    if let Some((ct, f)) = row {
        return Ok((ct, Some(f)));
    }
    Ok((content_type_for_ext(key).to_string(), None))
}

/// Security headers shared by everything served from user-controlled bytes.
pub fn media_headers(h: &mut HeaderMap, content_type: &str, filename: Option<&str>) {
    let inline = process::is_inline_type(content_type);
    let ct = if inline {
        content_type.to_string()
    } else if content_type.starts_with("text/") {
        "text/plain; charset=utf-8".into()
    } else {
        content_type.to_string()
    };
    if let Ok(v) = HeaderValue::from_str(&ct) {
        h.insert(header::CONTENT_TYPE, v);
    } else {
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    let is_media = ct.starts_with("image/") || ct.starts_with("video/") || ct.starts_with("audio/");
    if !(inline && is_media)
        && let Ok(v) = HeaderValue::from_str(&content_disposition(filename))
    {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
}

async fn serve_media(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if !is_safe_storage_key(&key) {
        return Err(ApiError::not_found("media"));
    }
    let data = state
        .storage
        .get(&key)
        .await?
        .ok_or_else(|| ApiError::not_found("media"))?;
    let (ct, filename) = lookup_media_type(&state, &key).await?;
    let mut h = HeaderMap::new();
    media_headers(&mut h, &ct, filename.as_deref());
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let len = data.len() as u64;
    if let Some(range) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        match parse_range(range, len) {
            Some(Ok((start, end))) => {
                if let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")) {
                    h.insert(header::CONTENT_RANGE, v);
                }
                let body = data.slice(start as usize..=end as usize);
                return Ok((StatusCode::PARTIAL_CONTENT, h, body).into_response());
            }
            Some(Err(())) => {
                if let Ok(v) = HeaderValue::from_str(&format!("bytes */{len}")) {
                    h.insert(header::CONTENT_RANGE, v);
                }
                return Ok((StatusCode::RANGE_NOT_SATISFIABLE, h).into_response());
            }
            None => {}
        }
    }
    Ok((StatusCode::OK, h, data).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-9", 100), Some(Ok((0, 9))));
        assert_eq!(parse_range("bytes=90-", 100), Some(Ok((90, 99))));
        assert_eq!(parse_range("bytes=-10", 100), Some(Ok((90, 99))));
        assert_eq!(parse_range("bytes=50-500", 100), Some(Ok((50, 99))));
        assert_eq!(parse_range("bytes=100-", 100), Some(Err(())));
        assert_eq!(parse_range("bytes=5-1", 100), Some(Err(())));
        assert_eq!(parse_range("bytes=0-1,5-6", 100), None);
        assert_eq!(parse_range("items=0-1", 100), None);
    }

    #[test]
    fn filenames_and_disposition() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_filename("C:\\x\\evil\u{202E}gpj.exe"),
            "evilgpj.exe"
        );
        assert_eq!(sanitize_filename(".."), "file");
        let d = content_disposition(Some("na\"me ü.txt"));
        assert!(d.starts_with("attachment; filename=\"na_me _.txt\""));
        assert!(d.contains("filename*=UTF-8''na%22me%20%C3%BC.txt"));
    }

    #[test]
    fn caps() {
        assert_eq!(kind_cap(UploadKind::Emoji), Some(EMOJI_MAX_BYTES as u64));
        assert_eq!(kind_cap(UploadKind::Attachment), None);
        assert!(image_spec(UploadKind::Sound).is_none());
    }

    fn gif(w: u32, h: u32, frames: u32, gradient: bool) -> Vec<u8> {
        use image::codecs::gif::{GifEncoder, Repeat};
        let mut out = Vec::new();
        {
            let mut enc = GifEncoder::new_with_speed(&mut out, 10);
            enc.set_repeat(Repeat::Infinite).unwrap();
            for i in 0..frames {
                let buf = image::RgbaImage::from_fn(w, h, |x, y| {
                    if gradient {
                        image::Rgba([
                            (x * 255 / w) as u8,
                            (y * 255 / h) as u8,
                            (i * 40) as u8,
                            255,
                        ])
                    } else {
                        image::Rgba([(i * 90) as u8, 0, 0, 255])
                    }
                });
                enc.encode_frame(image::Frame::new(buf)).unwrap();
            }
        }
        out
    }

    #[tokio::test]
    async fn gif_uploads_become_webp_only_when_smaller() {
        // photo-like content: the WebP wins
        let p = prepare(UploadKind::Gif, gif(96, 64, 3, true)).unwrap();
        let original = p.data.len();
        let p = transcode_gif_upload(p, 1024).await;
        assert_eq!((p.mime.as_str(), p.ext.as_str()), ("image/webp", "webp"));
        assert!(p.data.len() < original);
        assert!(p.animated && p.thumbnail.is_some());
        // a few flat pixels: GIF is already tiny, keep it
        let src = gif(4, 4, 2, false);
        let p = transcode_gif_upload(prepare(UploadKind::Gif, src.clone()).unwrap(), 1024).await;
        assert_eq!(p.mime, "image/gif");
        assert_eq!(p.data.as_ref(), src.as_slice());
        // over the budget according to the validated frame count: untouched
        let mut p = prepare(UploadKind::Gif, gif(96, 64, 3, true)).unwrap();
        p.frames = (process::TRANSCODE_MAX_PIXELS / (96 * 64)) as usize + 1;
        let p = transcode_gif_upload(p, 1024).await;
        assert_eq!(p.mime, "image/gif");
        // static images and other kinds are never touched
        let p = prepare(UploadKind::Gif, gif(8, 8, 1, true)).unwrap();
        assert!(!p.animated);
        assert_eq!(transcode_gif_upload(p, 1024).await.mime, "image/png");
    }
}
