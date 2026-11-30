//! Sending and recognising GIF messages.
//!
//! **Wire format.** A GIF is sent as a plain message whose whole content is
//! the absolute URL of instance-served media, wrapped in `<…>`:
//!
//! * library GIFs (personal / server): `<https://host/media/gif/<stem>.<ext>>`
//! * external provider results: `<https://host/gifs/proxy/<token>>`
//!
//! This needs no server support beyond the existing message API, works in
//! E2EE channels (it's just content), never re-uploads the file and keeps
//! client IPs away from the provider (the URL is the instance's proxy). The
//! angle brackets suppress the server's link unfurler (it would otherwise
//! fetch our own media back); clients that don't know the convention still
//! show a working link. When rendering, a message whose content is exactly
//! such a URL **on the same instance** is shown as an inline GIF; anything
//! else stays a normal link.

/// Content of a message sending the GIF at `url` (absolute).
pub fn message_content(url: &str) -> String {
    format!("<{}>", url.trim())
}

/// Absolute URL for a path on the instance (`base` may be empty for the
/// same-origin web client, then `origin` is used).
pub fn absolute(base: &str, origin: &str, path_or_url: &str) -> String {
    if path_or_url.starts_with("https://") || path_or_url.starts_with("http://") {
        return path_or_url.to_string();
    }
    let root = if base.is_empty() { origin } else { base };
    format!(
        "{}/{}",
        root.trim_end_matches('/'),
        path_or_url.trim_start_matches('/')
    )
}

/// A GIF recognised in message content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GifRef {
    /// Animated media URL.
    pub url: String,
    /// Static first-frame preview when derivable (library GIFs).
    pub still: Option<String>,
}

/// Recognise a GIF message. `instance_roots` are the absolute roots this
/// instance is reachable at (API base and/or page origin).
pub fn parse_message(content: &str, instance_roots: &[&str]) -> Option<GifRef> {
    let t = content.trim();
    let t = t
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(t);
    if t.is_empty()
        || t.chars()
            .any(|c| c.is_whitespace() || c == '<' || c == '>' || c == '"')
    {
        return None;
    }
    let root = instance_roots
        .iter()
        .map(|r| r.trim_end_matches('/'))
        .filter(|r| r.starts_with("https://") || r.starts_with("http://"))
        .find(|r| t.starts_with(r) && t[r.len()..].starts_with('/'))?;
    let path = &t[root.len()..];
    if path.contains("..") || path.contains('?') || path.contains('#') {
        return None;
    }
    if let Some(file) = path.strip_prefix("/media/gif/") {
        let (stem, ext) = file.rsplit_once('.')?;
        let safe = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        if !safe(stem) || !safe(ext) || stem.ends_with("_t") {
            return None;
        }
        return Some(GifRef {
            url: t.to_string(),
            still: Some(format!("{root}/media/gif/{stem}_t.webp")),
        });
    }
    if let Some(token) = path.strip_prefix("/gifs/proxy/") {
        let ok = !token.is_empty()
            && token
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'));
        return ok.then(|| GifRef {
            url: t.to_string(),
            still: None,
        });
    }
    None
}

/// Should GIFs animate without hover? (`autoplay_gifs` defaults to on.)
pub fn autoplay(setting: Option<bool>, reduced_motion: bool) -> bool {
    setting.unwrap_or(true) && !reduced_motion
}

/// Title for a GIF added from a file name (`party-cat.gif` → `party cat`).
pub fn title_from_filename(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let t: String = stem
        .chars()
        .map(|c| if c == '-' || c == '_' { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    t.chars().take(100).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOTS: &[&str] = &["https://chat.example.com"];

    #[test]
    fn content_roundtrip() {
        let url = absolute("", "https://chat.example.com", "/media/gif/ab12cd.webp");
        assert_eq!(url, "https://chat.example.com/media/gif/ab12cd.webp");
        let c = message_content(&url);
        assert_eq!(c, "<https://chat.example.com/media/gif/ab12cd.webp>");
        let g = parse_message(&c, ROOTS).unwrap();
        assert_eq!(g.url, url);
        assert_eq!(
            g.still.as_deref(),
            Some("https://chat.example.com/media/gif/ab12cd_t.webp")
        );
        // Bare URL works too.
        assert!(parse_message(&url, ROOTS).is_some());
        let p = absolute("https://chat.example.com/", "x", "/gifs/proxy/aHR0cHM6Ly9t");
        let g = parse_message(&message_content(&p), ROOTS).unwrap();
        assert_eq!(g.still, None);
        assert_eq!(absolute("b", "o", "https://x.y/z"), "https://x.y/z");
    }

    #[test]
    fn rejects_other_content() {
        for c in [
            "",
            "hello",
            "<https://evil.example/media/gif/a.gif>",
            "https://chat.example.com.evil/media/gif/a.gif",
            "https://chat.example.com/media/attachment/a.png",
            "https://chat.example.com/media/gif/a.gif extra",
            "look https://chat.example.com/media/gif/a.gif",
            "https://chat.example.com/media/gif/../x.gif",
            "https://chat.example.com/media/gif/a_t.webp",
            "https://chat.example.com/media/gif/a.gif?x=1",
            "https://chat.example.com/gifs/proxy/",
            "javascript:alert(1)",
        ] {
            assert!(parse_message(c, ROOTS).is_none(), "{c:?}");
        }
        assert!(parse_message("https://chat.example.com/media/gif/a.gif", &["", "/rel"]).is_none());
    }

    #[test]
    fn autoplay_rules() {
        assert!(autoplay(None, false));
        assert!(autoplay(Some(true), false));
        assert!(!autoplay(Some(false), false));
        assert!(!autoplay(None, true));
    }

    #[test]
    fn titles() {
        assert_eq!(
            title_from_filename("party-cat_dance.gif"),
            "party cat dance"
        );
        assert_eq!(title_from_filename("noext"), "noext");
        assert_eq!(title_from_filename(".gif"), "");
    }
}
