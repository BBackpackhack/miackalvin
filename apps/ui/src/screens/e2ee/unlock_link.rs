//! "Email it to myself": an unlock link for new devices.
//!
//! The recovery key travels in the URL *fragment* (`/#unlock=…`), which
//! browsers never send to the server, and the email is written by the
//! user's own mail app (`mailto:`), so the instance never sees the key.
//! Opening the link on a new device pre-fills the unlock dialog; the
//! fragment is removed from the address bar right away.

use std::cell::RefCell;

const FRAGMENT: &str = "unlock=";

thread_local! {
    static PENDING: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// `https://chat.example/#unlock=EsTj-3ySt-…` (dashes: parse ignores them).
pub fn link(base: &str, key: &str) -> String {
    let compact: String = key.split_whitespace().collect::<Vec<_>>().join("-");
    format!("{}/#{FRAGMENT}{compact}", base.trim_end_matches('/'))
}

/// The key from a location hash (`#unlock=…`), if it is one.
pub fn parse(hash: &str) -> Option<String> {
    let v = hash.strip_prefix('#')?.strip_prefix(FRAGMENT)?;
    let key: String = v
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    (key.len() >= 20).then(|| key.replace('-', " "))
}

/// Percent-encode for a `mailto:` query value (RFC 6068).
pub fn mail_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3 / 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The `mailto:` URL with the key and the link.
pub fn mailto(to: Option<&str>, base: &str, key: &str) -> String {
    let url = link(base, key);
    let subject = "Your Miackalvin recovery key";
    let body = format!(
        "Your Miackalvin recovery key:\n\n{key}\n\n\
         To unlock your encrypted chats on a new phone or computer, sign in there first, \
         then open this link on that device:\n\n{url}\n\n\
         Anyone who can read this email can unlock your encrypted messages. Keep it in a \
         private mailbox, and delete it if you ever set up a new recovery key.\n"
    );
    let to = to.map(mail_encode).unwrap_or_default();
    format!(
        "mailto:{to}?subject={}&body={}",
        mail_encode(subject),
        mail_encode(&body)
    )
}

/// Called once at startup: keep a key from `#unlock=…` in memory and strip
/// it from the address bar (and history).
pub fn capture() {
    let Some(w) = crate::platform::window() else {
        return;
    };
    let Ok(hash) = w.location().hash() else {
        return;
    };
    let Some(key) = parse(&hash) else { return };
    PENDING.with(|p| *p.borrow_mut() = Some(key));
    if let (Ok(history), Ok(path)) = (w.history(), w.location().pathname()) {
        let _ = history.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&path));
    }
}

pub fn pending() -> bool {
    PENDING.with(|p| p.borrow().is_some())
}

pub fn take() -> Option<String> {
    PENDING.with(|p| p.borrow_mut().take())
}

/// Open the user's mail app with the key and link.
pub fn send(to: Option<&str>, base: &str, key: &str) {
    let url = mailto(to, base, key);
    if crate::platform::is_desktop() {
        crate::platform::open_external(&url);
    } else if let Some(w) = crate::platform::window() {
        // Same tab: a mailto: hands off to the mail app without leaving
        // an empty tab behind.
        let _ = w.location().set_href(&url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "EsTj 3yST Abcd Efgh Jkmn Pqrs Tuvw Xyz1 2345 6789 abcd efgh i";

    #[test]
    fn link_round_trips_through_the_fragment() {
        let l = link("https://chat.example/", KEY);
        assert_eq!(
            l,
            "https://chat.example/#unlock=EsTj-3yST-Abcd-Efgh-Jkmn-Pqrs-Tuvw-Xyz1-2345-6789-abcd-efgh-i"
        );
        let hash = &l[l.find('#').unwrap()..];
        assert_eq!(parse(hash).as_deref(), Some(KEY));
    }

    #[test]
    fn other_fragments_are_ignored() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("#chat"), None);
        assert_eq!(parse("#unlock=short"), None);
        // Junk is dropped, not passed on.
        assert_eq!(
            parse("#unlock=EsTj-3yST-<script>-Abcd-Efgh-Jkmn").as_deref(),
            Some("EsTj 3yST script Abcd Efgh Jkmn")
        );
    }

    #[test]
    fn mailto_is_encoded() {
        let m = mailto(Some("me@example.com"), "https://chat.example", KEY);
        assert!(m.starts_with("mailto:me%40example.com?subject=Your%20Miackalvin"));
        assert!(!m.contains(' ') && !m.contains('\n'));
        assert!(m.contains("unlock%3DEsTj-3yST"));
    }
}
