//! GIF libraries (personal + guild), search / trending, and the privacy proxy
//! for the optional external provider (Tenor, Giphy or Klipy).
//!
//! Clients never talk to the provider: search results are rewritten to
//! `/gifs/proxy/<base64url(media url)>`, and the proxy only fetches from the
//! provider's media CDN allow-list (plus configured extra hosts) through
//! [`crate::media::fetch::safe_get`], caching blobs under `gifcache/<sha256>`.

use super::{ClientIp, Json, Path, Query, no_content};
use crate::auth::Auth;
use crate::error::{ApiError, ApiResult, Validator};
use crate::media::fetch::safe_get;
use crate::media::process;
use crate::ratelimit::{Quota, quotas};
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;
use sqlx::postgres::PgRow;
use std::time::Duration;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::ME_GIFS, get(list_my_gifs).post(add_my_gif))
        .route(r::GUILD_GIFS, get(list_guild_gifs).post(add_guild_gif))
        .route(r::GIF, axum::routing::delete(delete_gif))
        .route(r::GIF_SEARCH, get(search))
        .route(r::GIF_TRENDING, get(trending))
}

/// `/gifs/proxy/{*path}`.
pub fn proxy_router() -> Router<AppState> {
    Router::new().route(r::GIF_PROXY, get(proxy))
}

// ─── library ──────────────────────────────────────────────────────────────

const GIF_COLS: &str = "id, owner_user, owner_guild, title, tags, key, preview_key, width, height, created_at, creator_id";

fn gif_from_row(r: &PgRow) -> sqlx::Result<Gif> {
    let owner = match (
        r.try_get::<Option<uuid::Uuid>, _>("owner_user")?,
        r.try_get::<Option<uuid::Uuid>, _>("owner_guild")?,
    ) {
        (Some(u), _) => GifOwner::User(UserId(u)),
        (None, Some(g)) => GifOwner::Guild(GuildId(g)),
        (None, None) => GifOwner::User(UserId::NIL),
    };
    Ok(Gif {
        id: GifId(r.try_get("id")?),
        owner,
        title: r.try_get("title")?,
        tags: r.try_get("tags")?,
        key: r.try_get("key")?,
        preview_key: r.try_get("preview_key")?,
        width: r.try_get::<i32, _>("width")?.max(0) as u32,
        height: r.try_get::<i32, _>("height")?.max(0) as u32,
        created_at: r.try_get("created_at")?,
    })
}

fn normalize_tags(tags: &[String]) -> Result<Vec<String>, &'static str> {
    if tags.len() > 10 {
        return Err("at most 10 tags");
    }
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim().to_lowercase();
        if t.is_empty() {
            continue;
        }
        validate::display_text(&t, 1, 30).map_err(|_| "tags must be 1-30 characters")?;
        if !out.contains(&t) {
            out.push(t);
        }
    }
    Ok(out)
}

async fn insert_gif(
    state: &AppState,
    auth: &Auth,
    owner: GifOwner,
    req: CreateGifRequest,
) -> ApiResult<Gif> {
    let mut v = Validator::new();
    let title = req.title.trim().to_string();
    if !title.is_empty() {
        v.check("title", validate::display_text(&title, 1, 100));
    }
    let tags = match normalize_tags(&req.tags) {
        Ok(t) => t,
        Err(e) => {
            v.fail("tags", e);
            vec![]
        }
    };
    v.finish()?;
    let (owner_user, owner_guild) = match owner {
        GifOwner::User(u) => (Some(u.0), None),
        GifOwner::Guild(g) => (None, Some(g.0)),
    };
    let mut tx = state.db.begin().await?;
    // Serialise per-owner inserts so the library cap holds.
    let lock_key = owner_user.or(owner_guild).unwrap_or_default();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
        .bind(lock_key.to_string())
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM gifs WHERE owner_user IS NOT DISTINCT FROM $1 AND owner_guild IS NOT DISTINCT FROM $2",
    )
    .bind(owner_user)
    .bind(owner_guild)
    .fetch_one(&mut *tx)
    .await?;
    if count >= i64::from(state.config.limits.gifs_per_library) {
        return Err(ApiError::bad_request("GIF library is full"));
    }
    let up = crate::media::claim_upload(&mut *tx, auth.user_id, req.upload_id, &[UploadKind::Gif])
        .await?;
    let preview = up
        .thumbnail_key
        .clone()
        .ok_or_else(|| ApiError::field("upload_id", "upload has no preview"))?;
    let id = GifId::new();
    let row = sqlx::query(&format!(
        "INSERT INTO gifs (id, owner_user, owner_guild, title, tags, key, preview_key, width, height, creator_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING {GIF_COLS}"
    ))
    .bind(id.0)
    .bind(owner_user)
    .bind(owner_guild)
    .bind(&title)
    .bind(&tags)
    .bind(&up.key)
    .bind(&preview)
    .bind(up.width.unwrap_or(0))
    .bind(up.height.unwrap_or(0))
    .bind(auth.user_id.0)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(gif_from_row(&row)?)
}

async fn list_my_gifs(
    State(state): State<AppState>,
    auth: Auth,
) -> ApiResult<axum::Json<Vec<Gif>>> {
    let rows = sqlx::query(&format!(
        "SELECT {GIF_COLS} FROM gifs WHERE owner_user = $1 ORDER BY created_at DESC, id DESC"
    ))
    .bind(auth.user_id.0)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.iter().map(gif_from_row).collect::<sqlx::Result<_>>()?,
    ))
}

async fn add_my_gif(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateGifRequest>,
) -> ApiResult<axum::Json<Gif>> {
    state
        .ratelimit
        .enforce(&format!("gif:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let gif = insert_gif(&state, &auth, GifOwner::User(auth.user_id), req).await?;
    Ok(axum::Json(gif))
}

async fn list_guild_gifs(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Gif>>> {
    state.perms.guild(auth.user_id, g).await?;
    let rows = sqlx::query(&format!(
        "SELECT {GIF_COLS} FROM gifs WHERE owner_guild = $1 ORDER BY created_at DESC, id DESC"
    ))
    .bind(g.0)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(
        rows.iter().map(gif_from_row).collect::<sqlx::Result<_>>()?,
    ))
}

async fn add_guild_gif(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<CreateGifRequest>,
) -> ApiResult<axum::Json<Gif>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    super::expressions::require_create(&access)?;
    state
        .ratelimit
        .enforce(&format!("gif:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let gif = insert_gif(&state, &auth, GifOwner::Guild(g), req).await?;
    Ok(axum::Json(gif))
}

async fn delete_gif(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<GifId>,
) -> ApiResult<StatusCode> {
    let row: Option<(Option<uuid::Uuid>, Option<uuid::Uuid>, Option<uuid::Uuid>)> =
        sqlx::query_as("SELECT owner_user, owner_guild, creator_id FROM gifs WHERE id = $1")
            .bind(id.0)
            .fetch_optional(&state.db)
            .await?;
    let not_found = || ApiError::not_found("gif");
    let (owner_user, owner_guild, creator) = row.ok_or_else(not_found)?;
    match (owner_user, owner_guild) {
        (Some(u), _) if u == auth.user_id.0 => {}
        (None, Some(g)) => {
            let access = state
                .perms
                .guild(auth.user_id, GuildId(g))
                .await
                .map_err(|_| not_found())?;
            super::expressions::require_manage(&access, creator.map(UserId))?;
        }
        _ => return Err(not_found()),
    }
    sqlx::query("DELETE FROM gifs WHERE id = $1")
        .bind(id.0)
        .execute(&state.db)
        .await?;
    Ok(no_content())
}

fn like_pattern(q: &str) -> String {
    let mut s = String::from("%");
    for c in q.chars() {
        if matches!(c, '%' | '_' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('%');
    s
}

/// Personal library plus (optionally) a guild's library, newest first.
async fn library(
    state: &AppState,
    user: UserId,
    guild: Option<GuildId>,
    q: Option<&str>,
    limit: i64,
) -> ApiResult<Vec<Gif>> {
    let rows = sqlx::query(&format!(
        "SELECT {GIF_COLS} FROM gifs
         WHERE (owner_user = $1 OR ($2::uuid IS NOT NULL AND owner_guild = $2))
           AND ($3::text IS NULL OR title ILIKE $3 ESCAPE '\\' OR EXISTS (SELECT 1 FROM unnest(tags) t WHERE t ILIKE $3 ESCAPE '\\'))
         ORDER BY created_at DESC, id DESC LIMIT $4"
    ))
    .bind(user.0)
    .bind(guild.map(|g| g.0))
    .bind(q.map(like_pattern))
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    Ok(rows.iter().map(gif_from_row).collect::<sqlx::Result<_>>()?)
}

async fn search_common(
    state: &AppState,
    auth: &Auth,
    q: &GifSearchQuery,
    trending: bool,
) -> ApiResult<GifSearchResponse> {
    if let Some(g) = q.guild_id {
        state.perms.guild(auth.user_id, g).await?;
    }
    let limit = q.limit.unwrap_or(25).clamp(1, 50) as i64;
    let text =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(100).collect::<String>());
    if !trending && text.is_none() {
        return Err(ApiError::field("q", "search text required"));
    }
    let library = library(
        state,
        auth.user_id,
        q.guild_id,
        if trending { None } else { text.as_deref() },
        limit,
    )
    .await?;
    let mut external = vec![];
    if let Some(cfg) = ProviderCfg::from_state(state) {
        state
            .ratelimit
            .enforce(&format!("gif-search:{}", auth.user_id), quotas::SEARCH)?;
        let term = if trending { None } else { text.as_deref() };
        match provider_query(&cfg, term, limit as u32).await {
            Ok(v) => external = v,
            Err(e) => tracing::warn!(error = %e, "GIF provider request failed"),
        }
    }
    Ok(GifSearchResponse { library, external })
}

async fn search(
    State(state): State<AppState>,
    auth: Auth,
    Query(q): Query<GifSearchQuery>,
) -> ApiResult<axum::Json<GifSearchResponse>> {
    Ok(axum::Json(search_common(&state, &auth, &q, false).await?))
}

async fn trending(
    State(state): State<AppState>,
    auth: Auth,
    Query(q): Query<GifSearchQuery>,
) -> ApiResult<axum::Json<GifSearchResponse>> {
    Ok(axum::Json(search_common(&state, &auth, &q, true).await?))
}

// ─── external provider ────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Tenor,
    Giphy,
    Klipy,
}

impl Provider {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "tenor" => Some(Self::Tenor),
            "giphy" => Some(Self::Giphy),
            "klipy" => Some(Self::Klipy),
            _ => None,
        }
    }

    fn default_base(self) -> &'static str {
        match self {
            Self::Tenor => "https://tenor.googleapis.com/v2",
            Self::Giphy => "https://api.giphy.com/v1",
            Self::Klipy => "https://api.klipy.com/api/v1",
        }
    }

    /// The provider's media CDN domains (subdomains included).
    fn media_domains(self) -> &'static [&'static str] {
        match self {
            Self::Tenor => &["tenor.com"],
            Self::Giphy => &["giphy.com"],
            Self::Klipy => &["klipy.com"],
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProviderCfg {
    pub provider: Provider,
    pub base: String,
    pub api_key: String,
    pub extra_hosts: Vec<String>,
    pub allow_private: bool,
}

impl ProviderCfg {
    pub fn from_state(state: &AppState) -> Option<Self> {
        let g = &state.config.gifs;
        let provider = Provider::parse(g.provider.as_deref()?)?;
        let api_key = g.api_key.clone().filter(|k| !k.is_empty())?;
        Some(Self {
            provider,
            base: g
                .base_url
                .clone()
                .unwrap_or_else(|| provider.default_base().to_string()),
            api_key,
            extra_hosts: g
                .media_hosts
                .iter()
                .map(|h| h.to_ascii_lowercase())
                .collect(),
            allow_private: state.config.security.allow_private_fetch,
        })
    }

    /// Whether the proxy may fetch `url`.
    pub fn media_allowed(&self, url: &url::Url) -> bool {
        let scheme_ok = url.scheme() == "https" || (self.allow_private && url.scheme() == "http");
        if !scheme_ok || !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
            return false;
        };
        let with_port = match url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.clone(),
        };
        if self
            .extra_hosts
            .iter()
            .any(|h| *h == with_port || *h == host && url.port().is_none())
        {
            return true;
        }
        if url.port().is_some() || !matches!(url.host(), Some(url::Host::Domain(_))) {
            return false;
        }
        self.provider
            .media_domains()
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")))
    }

    /// Search (`term = Some`) or trending (`None`) request URL.
    pub fn request_url(&self, term: Option<&str>, limit: u32) -> Result<url::Url, url::ParseError> {
        let base = self.base.trim_end_matches('/');
        let limit = limit.to_string();
        Ok(match self.provider {
            Provider::Tenor => {
                let mut u = url::Url::parse(&format!(
                    "{base}/{}",
                    if term.is_some() { "search" } else { "featured" }
                ))?;
                {
                    let mut q = u.query_pairs_mut();
                    if let Some(t) = term {
                        q.append_pair("q", t);
                    }
                    q.append_pair("key", &self.api_key)
                        .append_pair("client_key", "miackalvin")
                        .append_pair("limit", &limit)
                        .append_pair("media_filter", "gif,tinygif")
                        .append_pair("contentfilter", "medium");
                }
                u
            }
            Provider::Giphy => {
                let mut u = url::Url::parse(&format!(
                    "{base}/gifs/{}",
                    if term.is_some() { "search" } else { "trending" }
                ))?;
                {
                    let mut q = u.query_pairs_mut();
                    q.append_pair("api_key", &self.api_key);
                    if let Some(t) = term {
                        q.append_pair("q", t);
                    }
                    q.append_pair("limit", &limit)
                        .append_pair("rating", "pg-13");
                }
                u
            }
            Provider::Klipy => {
                let mut u = url::Url::parse(base)?;
                u.path_segments_mut()
                    .map_err(|_| url::ParseError::RelativeUrlWithCannotBeABaseBase)?
                    .push(&self.api_key)
                    .push("gifs")
                    .push(if term.is_some() { "search" } else { "trending" });
                {
                    let mut q = u.query_pairs_mut();
                    if let Some(t) = term {
                        q.append_pair("q", t);
                    }
                    q.append_pair("per_page", &limit)
                        .append_pair("page", "1")
                        .append_pair("customer_id", "miackalvin")
                        .append_pair("content_filter", "medium");
                }
                u
            }
        })
    }
}

/// Rewrite a provider media URL to this instance's proxy path.
pub fn proxy_path(media_url: &str) -> String {
    format!(
        "/gifs/proxy/{}",
        URL_SAFE_NO_PAD.encode(media_url.as_bytes())
    )
}

/// Decode a proxy path segment back to the original URL.
pub fn decode_proxy(segment: &str) -> Option<String> {
    let seg = segment.split(['/', '.']).next()?;
    if seg.is_empty() || seg.len() > 4096 {
        return None;
    }
    let raw = URL_SAFE_NO_PAD.decode(seg.as_bytes()).ok()?;
    String::from_utf8(raw).ok()
}

fn num(v: &serde_json::Value) -> u32 {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32
}

fn s(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// Parse a provider response into proxied [`ExternalGif`]s. Items whose media
/// isn't on the allow-list are dropped.
pub fn parse_results(cfg: &ProviderCfg, body: &serde_json::Value) -> Vec<ExternalGif> {
    let mut out = vec![];
    let mut push = |id: String, title: String, url: String, preview: String, w: u32, h: u32| {
        let ok = |u: &str| url::Url::parse(u).is_ok_and(|u| cfg.media_allowed(&u));
        if id.is_empty() || !ok(&url) || !ok(&preview) {
            return;
        }
        out.push(ExternalGif {
            provider_id: id.chars().take(128).collect(),
            title: title.chars().take(200).collect(),
            url: proxy_path(&url),
            preview_url: proxy_path(&preview),
            width: w,
            height: h,
        });
    };
    match cfg.provider {
        Provider::Tenor => {
            for item in body["results"].as_array().into_iter().flatten() {
                let gif = &item["media_formats"]["gif"];
                let tiny = &item["media_formats"]["tinygif"];
                let preview = if tiny["url"].is_string() { tiny } else { gif };
                let title = item["title"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .or_else(|| item["content_description"].as_str())
                    .unwrap_or_default();
                push(
                    s(&item["id"]),
                    title.to_string(),
                    s(&gif["url"]),
                    s(&preview["url"]),
                    num(&gif["dims"][0]),
                    num(&gif["dims"][1]),
                );
            }
        }
        Provider::Giphy => {
            for item in body["data"].as_array().into_iter().flatten() {
                let images = &item["images"];
                let main = &images["original"];
                let preview = ["fixed_width_small", "fixed_width", "preview_gif"]
                    .iter()
                    .map(|k| &images[*k])
                    .find(|v| v["url"].is_string())
                    .unwrap_or(main);
                push(
                    s(&item["id"]),
                    s(&item["title"]),
                    s(&main["url"]),
                    s(&preview["url"]),
                    num(&main["width"]),
                    num(&main["height"]),
                );
            }
        }
        Provider::Klipy => {
            for item in body["data"]["data"].as_array().into_iter().flatten() {
                let file = &item["file"];
                let main = ["md", "hd", "sm"]
                    .iter()
                    .map(|k| &file[*k]["gif"])
                    .find(|v| v["url"].is_string())
                    .unwrap_or(&serde_json::Value::Null);
                let preview = ["sm", "xs", "md"]
                    .iter()
                    .map(|k| &file[*k]["gif"])
                    .find(|v| v["url"].is_string())
                    .unwrap_or(main);
                push(
                    s(&item["id"]),
                    s(&item["title"]),
                    s(&main["url"]),
                    s(&preview["url"]),
                    num(&main["width"]),
                    num(&main["height"]),
                );
            }
        }
    }
    out
}

/// Query the provider (server-side; the client's IP never reaches it).
pub async fn provider_query(
    cfg: &ProviderCfg,
    term: Option<&str>,
    limit: u32,
) -> anyhow::Result<Vec<ExternalGif>> {
    let url = cfg.request_url(term, limit)?;
    let resp = safe_get(
        url.as_str(),
        2 * 1024 * 1024,
        Duration::from_secs(8),
        cfg.allow_private,
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    let body: serde_json::Value = serde_json::from_slice(&resp.body)?;
    Ok(parse_results(cfg, &body))
}

async fn proxy(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(path): Path<String>,
) -> ApiResult<Response> {
    let not_found = || ApiError::not_found("gif");
    let cfg = ProviderCfg::from_state(&state).ok_or_else(not_found)?;
    let target = decode_proxy(&path).ok_or_else(not_found)?;
    let url = url::Url::parse(&target).map_err(|_| not_found())?;
    if !cfg.media_allowed(&url) {
        return Err(not_found());
    }
    let cache_key = format!(
        "gifcache/{}",
        hex::encode(crate::util::sha256(target.as_bytes()))
    );
    let data = match state.storage.get(&cache_key).await? {
        Some(d) => d,
        None => {
            state
                .ratelimit
                .enforce(&format!("gif-proxy:{ip}"), Quota::new(120, 60))?;
            let fetched = safe_get(
                url.as_str(),
                limits::GIF_MAX_BYTES as u64,
                Duration::from_secs(15),
                cfg.allow_private,
            )
            .await
            .map_err(|e| {
                tracing::debug!(error = %e, "gif proxy fetch failed");
                not_found()
            })?;
            let sniffed = process::sniff(&fetched.body);
            if !matches!(
                sniffed.category,
                process::Category::Image | process::Category::Video
            ) || !process::is_inline_type(&sniffed.mime)
            {
                return Err(not_found());
            }
            state
                .storage
                .put(&cache_key, fetched.body.clone(), &sniffed.mime)
                .await?;
            fetched.body
        }
    };
    let sniffed = process::sniff(&data);
    if !process::is_inline_type(&sniffed.mime) {
        return Err(not_found());
    }
    let mut h = HeaderMap::new();
    super::uploads::media_headers(&mut h, &sniffed.mime, None);
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    Ok((StatusCode::OK, h, data).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(p: Provider) -> ProviderCfg {
        ProviderCfg {
            provider: p,
            base: p.default_base().into(),
            api_key: "k&y=1".into(),
            extra_hosts: vec![],
            allow_private: false,
        }
    }

    fn u(s: &str) -> url::Url {
        url::Url::parse(s).unwrap()
    }

    #[test]
    fn proxy_paths_roundtrip() {
        let url = "https://media.tenor.com/abc/x.gif?y=1&z=ü";
        let p = proxy_path(url);
        assert!(p.starts_with("/gifs/proxy/"));
        let seg = p.trim_start_matches("/gifs/proxy/");
        assert!(
            seg.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(decode_proxy(seg).as_deref(), Some(url));
        assert_eq!(decode_proxy(&format!("{seg}.gif")).as_deref(), Some(url));
        assert_eq!(decode_proxy("!!!"), None);
        assert_eq!(decode_proxy(""), None);
        assert_eq!(decode_proxy(&URL_SAFE_NO_PAD.encode([0xff, 0xfe])), None);
    }

    #[test]
    fn media_allow_list() {
        let t = cfg(Provider::Tenor);
        assert!(t.media_allowed(&u("https://media.tenor.com/x.gif")));
        assert!(t.media_allowed(&u("https://media1.tenor.com/x.gif")));
        assert!(t.media_allowed(&u("https://tenor.com/x.gif")));
        for bad in [
            "http://media.tenor.com/x.gif",
            "https://media.tenor.com.evil.com/x.gif",
            "https://eviltenor.com/x.gif",
            "https://user:pw@media.tenor.com/x.gif",
            "https://media.tenor.com:8443/x.gif",
            "https://127.0.0.1/x.gif",
            "https://media.giphy.com/x.gif",
            "file:///etc/passwd",
        ] {
            assert!(!t.media_allowed(&u(bad)), "{bad}");
        }
        let g = cfg(Provider::Giphy);
        assert!(g.media_allowed(&u("https://media4.giphy.com/media/x/giphy.gif")));
        assert!(!g.media_allowed(&u("https://media.tenor.com/x.gif")));
        let k = cfg(Provider::Klipy);
        assert!(k.media_allowed(&u("https://static.klipy.com/x.gif")));
        let mut test = cfg(Provider::Tenor);
        test.extra_hosts = vec!["127.0.0.1:9000".into()];
        test.allow_private = true;
        assert!(test.media_allowed(&u("http://127.0.0.1:9000/a.gif")));
        assert!(!test.media_allowed(&u("http://127.0.0.1:9001/a.gif")));
    }

    #[test]
    fn request_urls_escape_inputs() {
        let t = cfg(Provider::Tenor)
            .request_url(Some("cats & dogs"), 10)
            .unwrap();
        assert_eq!(t.path(), "/v2/search");
        let pairs: Vec<(String, String)> = t.query_pairs().into_owned().collect();
        assert!(pairs.contains(&("q".into(), "cats & dogs".into())));
        assert!(pairs.contains(&("key".into(), "k&y=1".into())));
        let tr = cfg(Provider::Tenor).request_url(None, 5).unwrap();
        assert_eq!(tr.path(), "/v2/featured");
        let g = cfg(Provider::Giphy).request_url(None, 5).unwrap();
        assert_eq!(g.path(), "/v1/gifs/trending");
        let k = cfg(Provider::Klipy).request_url(Some("x"), 5).unwrap();
        assert_eq!(k.path(), "/api/v1/k&y=1/gifs/search");
    }

    #[test]
    fn parses_provider_payloads() {
        let tenor = serde_json::json!({"results":[
            {"id":"1","title":"","content_description":"a cat","media_formats":{
                "gif":{"url":"https://media.tenor.com/a.gif","dims":[320,240]},
                "tinygif":{"url":"https://media.tenor.com/a_s.gif","dims":[100,75]}}},
            {"id":"2","title":"evil","media_formats":{"gif":{"url":"https://evil.example/a.gif","dims":[1,1]}}}
        ]});
        let r = parse_results(&cfg(Provider::Tenor), &tenor);
        assert_eq!(r.len(), 1, "off-list media dropped");
        assert_eq!(r[0].title, "a cat");
        assert_eq!((r[0].width, r[0].height), (320, 240));
        assert_eq!(
            decode_proxy(r[0].preview_url.trim_start_matches("/gifs/proxy/")).unwrap(),
            "https://media.tenor.com/a_s.gif"
        );
        let giphy = serde_json::json!({"data":[{"id":"g1","title":"dance","images":{
            "original":{"url":"https://media2.giphy.com/a.gif","width":"480","height":"270"},
            "fixed_width_small":{"url":"https://media2.giphy.com/s.gif"}}}]});
        let r = parse_results(&cfg(Provider::Giphy), &giphy);
        assert_eq!((r[0].provider_id.as_str(), r[0].width), ("g1", 480));
        let klipy = serde_json::json!({"result":true,"data":{"data":[{"id":42,"title":"wave","file":{
            "md":{"gif":{"url":"https://static.klipy.com/m.gif","width":300,"height":200}},
            "sm":{"gif":{"url":"https://static.klipy.com/s.gif","width":150,"height":100}}}}]}});
        let r = parse_results(&cfg(Provider::Klipy), &klipy);
        assert_eq!((r[0].provider_id.as_str(), r[0].height), ("42", 200));
        assert!(parse_results(&cfg(Provider::Klipy), &serde_json::json!({"oops":1})).is_empty());
    }

    #[test]
    fn like_escaping() {
        assert_eq!(like_pattern("50%_off\\"), "%50\\%\\_off\\\\%");
    }
}
