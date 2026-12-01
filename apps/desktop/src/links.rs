//! URL policy: what may be opened in the system browser, and which pages
//! count as the app's own UI (allowed to load in the webview and to get
//! microphone / camera access).

use url::Url;

const MAX_URL_LEN: usize = 8192;

/// Validate a link for `open_external`: only `http(s)` and `mailto`, returned
/// normalised (percent-encoded) so the OS opener never sees raw input.
pub fn external(raw: &str) -> Result<Url, String> {
    if raw.len() > MAX_URL_LEN {
        return Err("url too long".into());
    }
    let url = Url::parse(raw).map_err(|_| "invalid url")?;
    match url.scheme() {
        "http" | "https" if url.host_str().is_some_and(|h| !h.is_empty()) => Ok(url),
        "mailto" => Ok(url),
        _ => Err("scheme not allowed".into()),
    }
}

/// Is `url` the bundled UI? `tauri://localhost` (Linux, macOS) or
/// `http(s)://tauri.localhost` (Windows). `dev_url` is the `trunk serve` URL,
/// accepted in development builds only.
pub fn is_app_url(url: &Url, dev_url: Option<&Url>) -> bool {
    is_bundled(url, cfg!(windows)) || dev_url.is_some_and(|d| d.origin() == url.origin())
}

/// Only the scheme the platform's webview really serves the bundle from
/// counts: elsewhere `http://tauri.localhost` is an ordinary (loopback) web
/// origin that a local service could answer, and must not get the app's
/// navigation and microphone rights.
fn is_bundled(url: &Url, windows: bool) -> bool {
    match url.scheme() {
        "tauri" if !windows => url.host_str() == Some("localhost") && url.port().is_none(),
        "http" | "https" if windows => {
            url.host_str() == Some("tauri.localhost") && url.port().is_none()
        }
        _ => false,
    }
}

/// The dev server URL when running a development build.
pub fn dev_url<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<Url> {
    if cfg!(dev) {
        app.config().build.dev_url.clone()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_links() {
        for ok in [
            "https://example.com",
            "http://example.com/a?b#c",
            "HTTPS://EXAMPLE.COM/x",
            "mailto:a@example.com",
        ] {
            assert!(external(ok).is_ok(), "{ok}");
        }
        assert_eq!(
            external(" https://example.com/a b\n").unwrap().as_str(),
            "https://example.com/a%20b"
        );
        assert_eq!(
            external("https://example.com/\"x\"").unwrap().as_str(),
            "https://example.com/%22x%22"
        );
        for bad in [
            "javascript:alert(1)",
            " JavaScript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox",
            "tauri://localhost/",
            "ftp://example.com",
            "smb://host/share",
            "//example.com",
            "example.com",
            "",
        ] {
            assert!(external(bad).is_err(), "{bad}");
        }
        assert!(external(&format!("https://example.com/{}", "a".repeat(MAX_URL_LEN))).is_err());
    }

    #[test]
    fn app_urls() {
        let u = |s: &str| Url::parse(s).unwrap();
        // Linux / macOS: the custom scheme only.
        assert!(is_bundled(&u("tauri://localhost/"), false));
        assert!(is_bundled(&u("tauri://localhost/index.html"), false));
        assert!(!is_bundled(&u("http://tauri.localhost/"), false));
        assert!(!is_bundled(&u("https://tauri.localhost/"), false));
        // Windows (WebView2): http(s)://tauri.localhost only.
        assert!(is_bundled(&u("http://tauri.localhost/"), true));
        assert!(is_bundled(&u("https://tauri.localhost/x"), true));
        assert!(!is_bundled(&u("tauri://localhost/"), true));
        assert!(!is_bundled(&u("http://tauri.localhost:8080/"), true));
        assert!(!is_bundled(&u("http://evil.tauri.localhost/"), true));
        let native = if cfg!(windows) {
            "http://tauri.localhost/"
        } else {
            "tauri://localhost/"
        };
        assert!(is_app_url(&u(native), None));
        assert!(!is_app_url(&u("https://example.com/"), None));
        assert!(!is_app_url(&u("tauri://evil/"), None));
        assert!(!is_app_url(&u("http://localhost:1420/"), None));
        let dev = u("http://localhost:1420");
        assert!(is_app_url(&u("http://localhost:1420/x"), Some(&dev)));
        assert!(!is_app_url(&u("http://localhost:1421/"), Some(&dev)));
    }
}
