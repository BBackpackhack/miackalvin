//! Link previews. A background worker watches MESSAGE_CREATE on the internal
//! bus; for plaintext messages it extracts up to five http(s) links (skipping
//! `<url>`-suppressed ones and code), fetches them through
//! [`crate::media::fetch::safe_get`] (SSRF-safe), parses OpenGraph / Twitter
//! metadata, proxies preview images into storage (`embeds/<sha256>.<ext>`,
//! re-encoded like uploads) and patches the message's embeds.

use crate::bus::Target;
use crate::media::fetch::safe_get;
use crate::media::process::{self, Category, ImageSpec, Thumbnail};
use crate::state::AppState;
use axum::Router;
use dashmap::DashMap;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::*;
use regex::Regex;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

const MAX_LINKS: usize = 5;
const CACHE_TTL: Duration = Duration::from_secs(600);
const CACHE_MAX: usize = 2000;
const CONCURRENCY: usize = 8;
const PREVIEW_MAX_DIM: u32 = 1280;

pub fn router() -> Router<AppState> {
    Router::new()
}

/// Background worker hook (called once at startup).
pub fn spawn(state: AppState) {
    if !state.config.embeds.enabled {
        return;
    }
    let mut rx = state.bus.subscribe();
    let permits = Arc::new(Semaphore::new(CONCURRENCY));
    tokio::spawn(async move {
        loop {
            let d = match rx.recv().await {
                Ok(d) => d,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(skipped = n, "embed worker lagged");
                    continue;
                }
                Err(_) => break,
            };
            let Event::MessageCreate(m) = &*d.event else {
                continue;
            };
            if m.encrypted.is_some()
                || m.flags
                    .intersects(MessageFlags::SUPPRESS_EMBEDS | MessageFlags::EPHEMERAL)
                || matches!(d.target, Target::User(_))
            {
                continue;
            }
            let urls = extract_urls(&m.content);
            if urls.is_empty() {
                continue;
            }
            let msg = (**m).clone();
            let state = state.clone();
            let permits = permits.clone();
            tokio::spawn(async move {
                let Ok(_permit) = permits.acquire().await else {
                    return;
                };
                if let Err(e) = unfurl(&state, &msg, urls).await {
                    tracing::debug!(message = %msg.id, error = ?e, "unfurl failed");
                }
            });
        }
    });
}

// ─── link extraction ──────────────────────────────────────────────────────

static URL_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?i)\bhttps?://[^\s<>"'`]+"#).ok());
static CODE_BLOCK_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?s)```.*?```|`[^`\n]*`").ok());

fn trim_url(mut s: &str) -> &str {
    loop {
        let Some(last) = s.chars().last() else {
            return s;
        };
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '*' | '_' | '~' | '\'' | '"' => true,
            ')' => s.matches('(').count() < s.matches(')').count(),
            ']' => s.matches('[').count() < s.matches(']').count(),
            _ => false,
        };
        if !strip {
            return s;
        }
        s = &s[..s.len() - last.len_utf8()];
    }
}

/// Up to five distinct http(s) URLs worth previewing.
pub fn extract_urls(content: &str) -> Vec<String> {
    let (Some(url_re), Some(code_re)) = (URL_RE.as_ref(), CODE_BLOCK_RE.as_ref()) else {
        return vec![];
    };
    // Blank out code so its contents are never unfurled (lengths preserved).
    let cleaned = code_re.replace_all(content, |c: &regex::Captures| " ".repeat(c[0].len()));
    let bytes = cleaned.as_bytes();
    let mut out: Vec<String> = vec![];
    for m in url_re.find_iter(&cleaned) {
        let raw = trim_url(m.as_str());
        let end = m.start() + raw.len();
        let suppressed = m.start() > 0
            && bytes.get(m.start() - 1) == Some(&b'<')
            && bytes.get(end) == Some(&b'>');
        let raw = raw.trim_end_matches('>');
        if suppressed {
            continue;
        }
        let Ok(u) = url::Url::parse(raw) else {
            continue;
        };
        if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
            continue;
        }
        let s = u.to_string();
        if !out.contains(&s) {
            out.push(s);
        }
        if out.len() >= MAX_LINKS {
            break;
        }
    }
    out
}

// ─── HTML metadata ────────────────────────────────────────────────────────

#[derive(Debug, Default, PartialEq)]
pub struct PageMeta {
    pub title: Option<String>,
    pub description: Option<String>,
    pub site_name: Option<String>,
    pub image: Option<String>,
    pub og_type: Option<String>,
    pub twitter_card: Option<String>,
    pub theme_color: Option<Color>,
}

fn clean(s: &str, max: usize) -> Option<String> {
    let s: String = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !miackalvin_proto::validate::is_forbidden_char(*c))
        .take(max)
        .collect();
    (!s.is_empty()).then_some(s)
}

/// Extract OpenGraph / Twitter / HTML metadata. Relative image URLs are
/// resolved against `base`.
pub fn parse_html(html: &str, base: &url::Url) -> PageMeta {
    let doc = scraper::Html::parse_document(html);
    let mut meta = PageMeta::default();
    let mut tw_title = None;
    let mut tw_desc = None;
    let mut tw_image = None;
    let mut plain_desc = None;
    if let Ok(sel) = scraper::Selector::parse("meta") {
        for el in doc.select(&sel) {
            let v = el.value();
            let key = v
                .attr("property")
                .or_else(|| v.attr("name"))
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let Some(content) = v.attr("content") else {
                continue;
            };
            let set = |slot: &mut Option<String>, max| {
                if slot.is_none() {
                    *slot = clean(content, max);
                }
            };
            match key.as_str() {
                "og:title" => set(&mut meta.title, 256),
                "og:description" => set(&mut meta.description, 350),
                "og:site_name" => set(&mut meta.site_name, 100),
                "og:image" | "og:image:url" | "og:image:secure_url" => set(&mut meta.image, 2048),
                "og:type" => set(&mut meta.og_type, 64),
                "twitter:title" => set(&mut tw_title, 256),
                "twitter:description" => set(&mut tw_desc, 350),
                "twitter:image" | "twitter:image:src" => set(&mut tw_image, 2048),
                "twitter:card" => set(&mut meta.twitter_card, 64),
                "description" => set(&mut plain_desc, 350),
                "theme-color" => {
                    if meta.theme_color.is_none() {
                        meta.theme_color = Color::parse_css(content.trim());
                    }
                }
                _ => {}
            }
        }
    }
    if meta.title.is_none() {
        meta.title = tw_title.or_else(|| {
            scraper::Selector::parse("title").ok().and_then(|s| {
                doc.select(&s)
                    .next()
                    .and_then(|t| clean(&t.text().collect::<String>(), 256))
            })
        });
    }
    if meta.description.is_none() {
        meta.description = tw_desc.or(plain_desc);
    }
    meta.image = meta
        .image
        .or(tw_image)
        .and_then(|i| base.join(&i).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .map(|u| u.to_string());
    meta
}

// ─── fetching ─────────────────────────────────────────────────────────────

static CACHE: LazyLock<DashMap<String, (Instant, Option<Embed>)>> = LazyLock::new(DashMap::new);

/// Download an image through the SSRF-safe fetcher and store it re-encoded.
async fn proxy_image(state: &AppState, url: &str) -> Option<EmbedMedia> {
    let cfg = &state.config.embeds;
    let fetched = safe_get(
        url,
        cfg.max_fetch_bytes,
        Duration::from_secs(cfg.timeout_secs),
        state.config.security.allow_private_fetch,
    )
    .await
    .ok()?;
    store_image(state, url, fetched.body.to_vec()).await
}

async fn store_image(state: &AppState, url: &str, data: Vec<u8>) -> Option<EmbedMedia> {
    if process::sniff(&data).category != Category::Image {
        return None;
    }
    let img = tokio::task::spawn_blocking(move || {
        process::process_image(
            &data,
            ImageSpec {
                max_dim: PREVIEW_MAX_DIM,
                allow_animated: true,
                thumbnail: Thumbnail::Never,
            },
        )
    })
    .await
    .ok()?
    .ok()?;
    let key = format!(
        "embeds/{}.{}",
        hex::encode(crate::util::sha256(url.as_bytes())),
        img.ext
    );
    state
        .storage
        .put(&key, img.data.into(), img.mime)
        .await
        .ok()?;
    Some(EmbedMedia {
        key,
        width: Some(img.width),
        height: Some(img.height),
        content_type: Some(img.mime.to_string()),
    })
}

/// Build the embed for one URL (cached for a few minutes).
async fn embed_for(state: &AppState, url: &str) -> Option<Embed> {
    if let Some(e) = CACHE.get(url)
        && e.0.elapsed() < CACHE_TTL
    {
        return e.1.clone();
    }
    let embed = fetch_embed(state, url).await;
    if CACHE.len() > CACHE_MAX {
        CACHE.retain(|_, v| v.0.elapsed() < CACHE_TTL);
    }
    CACHE.insert(url.to_string(), (Instant::now(), embed.clone()));
    embed
}

async fn fetch_embed(state: &AppState, url: &str) -> Option<Embed> {
    let cfg = &state.config.embeds;
    let fetched = safe_get(
        url,
        cfg.max_fetch_bytes,
        Duration::from_secs(cfg.timeout_secs),
        state.config.security.allow_private_fetch,
    )
    .await
    .ok()?;
    let sniffed = process::sniff(&fetched.body);
    if sniffed.category == Category::Image {
        let media = store_image(state, url, fetched.body.to_vec()).await?;
        return Some(Embed {
            kind: EmbedKind::Image,
            url: Some(url.to_string()),
            image: Some(media),
            ..Default::default()
        });
    }
    let is_html = fetched
        .content_type
        .as_deref()
        .is_some_and(|c| c.to_ascii_lowercase().contains("html"))
        || sniffed.mime.starts_with("text/");
    if !is_html {
        return None;
    }
    let html = String::from_utf8_lossy(&fetched.body).into_owned();
    let base = fetched.final_url.clone();
    let meta = tokio::task::spawn_blocking(move || parse_html(&html, &base))
        .await
        .ok()?;
    if meta.title.is_none() && meta.description.is_none() {
        return None;
    }
    let kind = match meta.og_type.as_deref() {
        Some("article") => EmbedKind::Article,
        Some(t) if t.starts_with("video") => EmbedKind::Video,
        _ => EmbedKind::Link,
    };
    let media = match &meta.image {
        Some(i) => proxy_image(state, i).await,
        None => None,
    };
    let large = meta.twitter_card.as_deref() == Some("summary_large_image");
    Some(Embed {
        kind,
        url: Some(url.to_string()),
        title: meta.title,
        description: meta.description,
        site_name: meta.site_name,
        color: meta.theme_color,
        image: if large { media.clone() } else { None },
        thumbnail: if large { None } else { media },
        ..Default::default()
    })
}

async fn unfurl(state: &AppState, msg: &Message, urls: Vec<String>) -> anyhow::Result<()> {
    // Users need EMBED_LINKS (webhook/bot content is already vetted upstream).
    if msg.webhook_id.is_none() {
        let access = state.perms.channel(msg.author.id, msg.channel_id).await;
        if !access.is_ok_and(|a| a.has(Permissions::EMBED_LINKS)) {
            return Ok(());
        }
    }
    let room = limits::MAX_EMBEDS_PER_MESSAGE.saturating_sub(msg.embeds.len());
    let mut embeds = vec![];
    for u in urls.iter().take(room) {
        if let Some(e) = embed_for(state, u).await {
            embeds.push(e);
        }
    }
    if embeds.is_empty() {
        return Ok(());
    }
    let n = sqlx::query(
        "UPDATE messages SET embeds = embeds || $2::jsonb
         WHERE id = $1 AND NOT deleted AND ephemeral_user_id IS NULL AND enc_ciphertext IS NULL
           AND (flags & $3) = 0 AND jsonb_array_length(embeds) + $4 <= $5",
    )
    .bind(msg.id.0)
    .bind(serde_json::to_value(&embeds)?)
    .bind(MessageFlags::SUPPRESS_EMBEDS.bits() as i32)
    .bind(embeds.len() as i32)
    .bind(limits::MAX_EMBEDS_PER_MESSAGE as i32)
    .execute(&state.db)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(());
    }
    let Some(updated) = crate::api::messages::load_messages_by_ids(state, UserId::NIL, &[msg.id])
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .pop()
    else {
        return Ok(());
    };
    let target = crate::api::messages::channel_target(state, msg.channel_id, msg.guild_id).await;
    state
        .dispatch(target, Event::MessageUpdate(Box::new(updated)))
        .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_extraction() {
        let c = "see https://example.com/a, and (https://en.wikipedia.org/wiki/Rust_(programming_language)) \
                 plus <https://hidden.example/x> and `https://code.example/` and\n```\nhttps://block.example\n```\n\
                 https://example.com/a again. ftp://nope.example javascript:alert(1)";
        assert_eq!(
            extract_urls(c),
            vec![
                "https://example.com/a".to_string(),
                "https://en.wikipedia.org/wiki/Rust_(programming_language)".to_string(),
            ]
        );
        let many: String = (0..8).map(|i| format!("https://e{i}.example/ ")).collect();
        assert_eq!(extract_urls(&many).len(), 5);
        assert_eq!(
            extract_urls("http://x.example/p?q=1!"),
            vec!["http://x.example/p?q=1"]
        );
        assert!(extract_urls("no links").is_empty());
    }

    #[test]
    fn html_metadata() {
        let base = url::Url::parse("https://site.example/posts/1").unwrap();
        let html = r##"<html><head>
            <title>Fallback &amp; title</title>
            <meta property="og:title" content="  Hello   &quot;World&quot; ">
            <meta property="og:type" content="article">
            <meta name="twitter:card" content="summary_large_image">
            <meta name="twitter:description" content="tw desc">
            <meta property="og:image" content="/img/cover.png">
            <meta name="theme-color" content="#ff8800">
            <script>document.write('<meta property="og:title" content="evil">')</script>
        </head><body><meta property="og:site_name" content="Late Site"></body></html>"##;
        let m = parse_html(html, &base);
        assert_eq!(m.title.as_deref(), Some("Hello \"World\""));
        assert_eq!(m.description.as_deref(), Some("tw desc"));
        assert_eq!(m.og_type.as_deref(), Some("article"));
        assert_eq!(m.twitter_card.as_deref(), Some("summary_large_image"));
        assert_eq!(
            m.image.as_deref(),
            Some("https://site.example/img/cover.png")
        );
        assert_eq!(m.theme_color, Some(Color(0xff8800)));
        assert_eq!(m.site_name.as_deref(), Some("Late Site"));

        let m = parse_html(
            "<title>Just a title</title><meta name=description content='plain'><meta property=og:image content='javascript:alert(1)'>",
            &base,
        );
        assert_eq!(m.title.as_deref(), Some("Just a title"));
        assert_eq!(m.description.as_deref(), Some("plain"));
        assert_eq!(m.image, None, "non-http images dropped");
        assert_eq!(parse_html("<p>nothing</p>", &base), PageMeta::default());
    }
}
