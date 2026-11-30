//! Input validation shared by server and client.

use crate::limits::*;

/// Usernames: lowercase ASCII letters, digits, `_` and `.`; no leading/trailing
/// or doubled dots.
pub fn username(s: &str) -> Result<(), &'static str> {
    let len = s.len();
    if !(USERNAME_MIN..=USERNAME_MAX).contains(&len) {
        return Err("must be 2-32 characters");
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
    {
        return Err("only lowercase letters, numbers, _ and . allowed");
    }
    if s.starts_with('.') || s.ends_with('.') || s.contains("..") {
        return Err("dots cannot be at the start/end or repeated");
    }
    Ok(())
}

/// Free-text names (display names, guild names…): trimmed length within bounds,
/// no control characters, no bidi overrides / zero-width spoofing characters.
pub fn display_text(s: &str, min: usize, max: usize) -> Result<(), &'static str> {
    let t = s.trim();
    let n = t.chars().count();
    if n < min || n > max {
        return Err("length out of range");
    }
    if t.chars().any(is_forbidden_char) {
        return Err("contains forbidden characters");
    }
    Ok(())
}

/// Multi-line content (messages, bios). Allows newlines/tabs but no other controls.
pub fn content_text(s: &str, max: usize) -> Result<(), &'static str> {
    if s.chars().count() > max {
        return Err("too long");
    }
    if s.chars()
        .any(|c| c != '\n' && c != '\t' && is_forbidden_char(c))
    {
        return Err("contains forbidden characters");
    }
    Ok(())
}

pub fn is_forbidden_char(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{202A}'..='\u{202E}' // bidi embedding/override
            | '\u{2066}'..='\u{2069}' // bidi isolates
            | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{FEFF}')
}

/// Channel names for text-like channels: lowercase, dashes for spaces.
pub fn normalize_channel_name(s: &str) -> String {
    let mut out = String::new();
    for c in s.trim().chars().flat_map(char::to_lowercase) {
        if c.is_whitespace() {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else if c.is_alphanumeric() || c == '-' || c == '_' {
            out.push(c);
        } else if !c.is_control() && !is_forbidden_char(c) && !"#@:`<>".contains(c) {
            out.push(c); // allow emoji and other symbols
        }
    }
    out.trim_matches('-')
        .chars()
        .take(CHANNEL_NAME_MAX)
        .collect()
}

pub fn emoji_name(s: &str) -> Result<(), &'static str> {
    if !(EMOJI_NAME_MIN..=EMOJI_NAME_MAX).contains(&s.len())
        || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err("2-32 characters: letters, numbers and _");
    }
    Ok(())
}

pub fn command_name(s: &str) -> Result<(), &'static str> {
    if !(1..=32).contains(&s.len())
        || !s
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err("1-32 characters: lowercase letters, numbers, _ and -");
    }
    Ok(())
}

pub fn vanity_code(s: &str) -> Result<(), &'static str> {
    if !(VANITY_MIN..=VANITY_MAX).contains(&s.len())
        || !s
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("3-32 characters: lowercase letters, numbers and -");
    }
    Ok(())
}

/// Storage keys look like `bucket/hex.ext`; never contain `..`, absolute paths
/// or unusual characters, so they can be safely mapped to the filesystem.
pub fn is_safe_storage_key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 200
        && !k.starts_with('/')
        && !k.contains("..")
        && k.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.'))
}

pub fn password(s: &str) -> Result<(), &'static str> {
    let n = s.chars().count();
    if n < PASSWORD_MIN {
        return Err("must be at least 10 characters");
    }
    if n > PASSWORD_MAX {
        return Err("too long");
    }
    Ok(())
}

pub fn email(s: &str) -> Result<(), &'static str> {
    let Some((local, domain)) = s.rsplit_once('@') else {
        return Err("invalid email");
    };
    if local.is_empty()
        || domain.len() < 3
        || !domain.contains('.')
        || s.len() > 254
        || s.chars().any(char::is_whitespace)
    {
        return Err("invalid email");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        assert!(username("alice").is_ok());
        assert!(username("a.b_c9").is_ok());
        for bad in [
            "A",
            "Alice",
            "a",
            ".ab",
            "ab.",
            "a..b",
            "al ice",
            "ąb",
            &"x".repeat(33),
        ] {
            assert!(username(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn display_texts() {
        assert!(display_text("  Cool Guild ✨ ", 2, 100).is_ok());
        assert!(display_text("evil\u{202E}txt", 1, 32).is_err());
        assert!(display_text("x", 2, 100).is_err());
        assert!(content_text("line1\nline2\t!", 100).is_ok());
        assert!(content_text("bell\u{7}", 100).is_err());
    }

    #[test]
    fn channel_names() {
        assert_eq!(normalize_channel_name("  General Chat  "), "general-chat");
        assert_eq!(normalize_channel_name("memes 🐸"), "memes-🐸");
        assert_eq!(normalize_channel_name("a<b>#c"), "abc");
    }

    #[test]
    fn storage_keys() {
        assert!(is_safe_storage_key("avatars/abc123.webp"));
        for bad in ["", "/etc/passwd", "../x", "a/../b", "a b", "a\\b"] {
            assert!(!is_safe_storage_key(bad), "{bad}");
        }
    }
}
