//! `miackalvin://invite/<code>` and `miackalvin://auth?request=…&code=…&instance=…`
//! (browser sign-in hand-back) deep links.
//!
//! Sources: the launch arguments (cold start, Linux/Windows), a second
//! instance forwarding its arguments through the single-instance plugin, and
//! macOS "open URL" events. The deep-link plugin funnels the latter two into
//! `deep-link://new-url`; the cold-start link is read with `get_current()`.
//!
//! Every link is validated and normalised here before it reaches the UI as a
//! `deep-link` event. Links that arrive before the UI has asked for them are
//! also queued, and handed over once through the `deep_link_take` command (an
//! event emitted while the webview is still booting would be lost).

use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const EVENT: &str = "deep-link";
const MAX_CODE_LEN: usize = 64;
const MAX_PENDING: usize = 8;

#[derive(Default)]
pub struct DeepLinks(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    /// The UI has called `deep_link_take`; from now on events suffice.
    taken: bool,
    pending: Vec<String>,
}

/// Validate a deep link and return its normalised form
/// (`miackalvin://invite/<code>`), or `None` if it isn't one we handle.
pub fn parse(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    // (non-special scheme: the url crate keeps the host's case)
    if url.scheme() != "miackalvin" {
        return None;
    }
    if url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("auth"))
    {
        return parse_auth(&url);
    }
    if !url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("invite"))
    {
        return None;
    }
    if url.username() != "" || url.password().is_some() || url.port().is_some() {
        return None;
    }
    let mut segments = url.path_segments()?.filter(|s| !s.is_empty());
    let code = segments.next()?;
    if segments.next().is_some()
        || code.len() > MAX_CODE_LEN
        || !code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(format!("miackalvin://invite/{code}"))
}

fn token_ok(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= MAX_CODE_LEN
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `miackalvin://auth?request=<token>&code=<token>&instance=<http(s) URL>`.
fn parse_auth(url: &url::Url) -> Option<String> {
    if url.username() != "" || url.password().is_some() || url.port().is_some() {
        return None;
    }
    if url
        .path_segments()
        .is_some_and(|mut s| s.any(|p| !p.is_empty()))
    {
        return None;
    }
    let (mut request, mut code, mut instance) = (None, None, None);
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "request" if request.is_none() => request = Some(v.into_owned()),
            "code" if code.is_none() => code = Some(v.into_owned()),
            "instance" if instance.is_none() => instance = Some(v.into_owned()),
            _ => return None,
        }
    }
    let (request, code, instance) = (request?, code?, instance?);
    if !token_ok(&request) || !token_ok(&code) || instance.len() > 256 {
        return None;
    }
    let inst = url::Url::parse(&instance).ok()?;
    if !matches!(inst.scheme(), "http" | "https")
        || inst.username() != ""
        || inst.password().is_some()
        || inst.host_str().is_none()
    {
        return None;
    }
    let origin = inst.origin().ascii_serialization();
    let enc: String = url::form_urlencoded::byte_serialize(origin.as_bytes()).collect();
    Some(format!(
        "miackalvin://auth?request={request}&code={code}&instance={enc}"
    ))
}

impl DeepLinks {
    /// Drain links queued before the UI was listening.
    pub fn take(&self) -> Vec<String> {
        let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        inner.taken = true;
        std::mem::take(&mut inner.pending)
    }

    fn queue(&self, link: &str) {
        let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.taken
            && inner.pending.len() < MAX_PENDING
            && !inner.pending.iter().any(|l| l == link)
        {
            inner.pending.push(link.to_string());
        }
    }
}

/// Deliver raw URLs (from any source) to the UI.
pub fn deliver<R: Runtime>(app: &AppHandle<R>, urls: impl IntoIterator<Item = String>) {
    for raw in urls {
        let Some(link) = parse(&raw) else {
            eprintln!("miackalvin: ignoring unsupported deep link");
            continue;
        };
        if let Some(state) = app.try_state::<DeepLinks>() {
            state.queue(&link);
        }
        #[cfg(feature = "self-test")]
        crate::self_test::record_deep_link(app, &link);
        let _ = app.emit(EVENT, link);
    }
}

/// Hook the deep-link plugin up (call from `setup`).
pub fn install<R: Runtime>(app: &AppHandle<R>) {
    use tauri_plugin_deep_link::DeepLinkExt;
    app.manage(DeepLinks::default());
    let handle = app.clone();
    app.deep_link().on_open_url(move |ev| {
        deliver(&handle, ev.urls().into_iter().map(String::from));
    });
    if let Ok(Some(urls)) = app.deep_link().get_current() {
        deliver(app, urls.into_iter().map(String::from));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_auth_handback() {
        assert_eq!(
            parse("miackalvin://auth?request=abc_1&code=XYZ-9&instance=https%3A%2F%2Fchat.example.com%2F").as_deref(),
            Some("miackalvin://auth?request=abc_1&code=XYZ-9&instance=https%3A%2F%2Fchat.example.com")
        );
        for bad in [
            "miackalvin://auth?request=a&code=b",
            "miackalvin://auth?request=a&code=b&instance=javascript:alert(1)",
            "miackalvin://auth?request=a&code=b&instance=https%3A%2F%2Fu%3Ap%40h.com",
            "miackalvin://auth?request=a%2F..&code=b&instance=https%3A%2F%2Fh.com",
            "miackalvin://auth?request=a&code=b&instance=https%3A%2F%2Fh.com&extra=1",
            "miackalvin://auth/x?request=a&code=b&instance=https%3A%2F%2Fh.com",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn parses_invites() {
        assert_eq!(
            parse("miackalvin://invite/abc").as_deref(),
            Some("miackalvin://invite/abc")
        );
        assert_eq!(
            parse("miackalvin://invite/aB3-x_9/").as_deref(),
            Some("miackalvin://invite/aB3-x_9")
        );
        assert_eq!(
            parse(" miackalvin://invite/abc?utm=1#x ").as_deref(),
            Some("miackalvin://invite/abc")
        );
        assert_eq!(
            parse("MIACKALVIN://INVITE/abc").as_deref(),
            Some("miackalvin://invite/abc")
        );
    }

    #[test]
    fn rejects_everything_else() {
        for bad in [
            "",
            "miackalvin://invite",
            "miackalvin://invite/",
            "miackalvin://invite/a/b",
            "miackalvin://invite/..%2F..%2Fetc",
            "miackalvin://invite/a%20b",
            "miackalvin://invite/<script>",
            "miackalvin://evil/abc",
            "miackalvin://user:pw@invite/abc",
            "miackalvin://invite:1/abc",
            "https://invite/abc",
            "javascript:alert(1)",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(
            parse(&format!("miackalvin://invite/{}", "a".repeat(65))),
            None
        );
    }

    #[test]
    fn queue_until_taken() {
        let d = DeepLinks::default();
        d.queue("miackalvin://invite/a");
        d.queue("miackalvin://invite/a");
        d.queue("miackalvin://invite/b");
        assert_eq!(
            d.take(),
            vec!["miackalvin://invite/a", "miackalvin://invite/b"]
        );
        d.queue("miackalvin://invite/c");
        assert!(d.take().is_empty());
    }
}
