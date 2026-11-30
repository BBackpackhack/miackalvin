//! Minimal i18n scaffold.
//!
//! UI strings are looked up by key with [`t!`](crate::t). English is the
//! only bundled locale; add a table in `i18n/<lang>.rs`, register it in
//! [`table_for`] and the language picker lists it. Missing keys fall back to
//! English, then to the key itself (so gaps are visible, never empty).
//!
//! `t!("key")` → `&'static str`; `t!("key", name = value, …)` → `String`
//! with `{name}` placeholders replaced.

mod en;

use std::sync::atomic::{AtomicUsize, Ordering};

pub type Table = &'static [(&'static str, &'static str)];

/// Available locales: (code, native name, table).
pub const LOCALES: &[(&str, &str, Table)] = &[("en", "English", en::EN)];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn table_for(code: &str) -> Option<usize> {
    LOCALES.iter().position(|(c, _, _)| *c == code)
}

/// Switch the active locale (unknown codes are ignored).
pub fn set_locale(code: &str) {
    if let Some(i) = table_for(code) {
        CURRENT.store(i, Ordering::Relaxed);
    }
}

pub fn locale() -> &'static str {
    LOCALES[CURRENT.load(Ordering::Relaxed).min(LOCALES.len() - 1)].0
}

fn find(table: Table, key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// Look up a string.
pub fn tr(key: &'static str) -> &'static str {
    let cur = LOCALES[CURRENT.load(Ordering::Relaxed).min(LOCALES.len() - 1)].2;
    find(cur, key).or_else(|| find(en::EN, key)).unwrap_or(key)
}

/// Look up and interpolate `{name}` placeholders.
pub fn tr_args(key: &'static str, args: &[(&str, String)]) -> String {
    let mut s = tr(key).to_string();
    for (k, v) in args {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::i18n::tr($key)
    };
    ($key:literal, $($name:ident = $val:expr),+ $(,)?) => {
        $crate::i18n::tr_args($key, &[$((stringify!($name), ($val).to_string())),+])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_and_interpolation() {
        assert_eq!(crate::t!("auth.login"), "Log in");
        assert_eq!(crate::t!("missing.key.example"), "missing.key.example");
        assert_eq!(
            crate::t!("chat.typing.one", name = "alice"),
            "alice is typing…"
        );
    }

    #[test]
    fn no_duplicate_keys() {
        for (code, _, table) in LOCALES {
            let mut keys: Vec<&str> = table.iter().map(|(k, _)| *k).collect();
            let n = keys.len();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), n, "duplicate keys in {code}");
        }
    }
}
