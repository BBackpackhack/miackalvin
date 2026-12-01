//! Unicode emoji segmentation.
//!
//! A greedy grammar (base, variation selector, skin tones, tags, keycaps,
//! ZWJ sequences, regional-indicator pairs) proposes a sequence which is then
//! validated against the `emojis` table, backing off to the base character.
//! Characters that default to text presentation (`©`, `❤`) only count as
//! emoji when followed by U+FE0F.

const ZWJ: char = '\u{200d}';
const VS16: char = '\u{fe0f}';
const KEYCAP: char = '\u{20e3}';
/// Longest sequence considered (real emoji are ≤ 10 code points).
const MAX_SEQ: usize = 16;

fn is_tone(c: char) -> bool {
    ('\u{1f3fb}'..='\u{1f3ff}').contains(&c)
}

fn is_tag(c: char) -> bool {
    ('\u{e0020}'..='\u{e007f}').contains(&c)
}

fn is_ri(c: char) -> bool {
    ('\u{1f1e6}'..='\u{1f1ff}').contains(&c)
}

/// Cheap prefilter: could `c` start (or be part of) an emoji?
pub fn maybe_start(c: char) -> bool {
    c == '\u{a9}' || c == '\u{ae}' || c as u32 >= 0x203c
}

/// Could this char begin a keycap sequence (`1️⃣`, `#️⃣`, `*️⃣`)?
pub fn keycap_base(c: char) -> bool {
    c.is_ascii_digit() || c == '#' || c == '*'
}

fn known(seq: &str) -> bool {
    emojis::get(seq).is_some()
}

fn accept(seq: &str) -> bool {
    match emojis::get(seq) {
        // Text-presentation characters need an explicit VS16.
        Some(e) => seq.chars().nth(1).is_some() || e.as_str() == seq,
        None => false,
    }
}

/// Byte length of the emoji at the start of `s`, if any.
pub fn emoji_len(s: &str) -> Option<usize> {
    let mut chars = s.chars();
    let c = chars.next()?;
    if keycap_base(c) {
        let rest = &s[1..];
        return if rest.starts_with("\u{fe0f}\u{20e3}") {
            Some(1 + 3 + 3)
        } else if rest.starts_with(KEYCAP) {
            Some(1 + 3)
        } else {
            None
        };
    }
    if !maybe_start(c) {
        return None;
    }
    if is_ri(c) {
        let n = c.len_utf8();
        return match s[n..].chars().next() {
            Some(d) if is_ri(d) => Some(n + d.len_utf8()),
            _ => known(&s[..n]).then_some(n),
        };
    }
    let base = c.len_utf8();
    let mut end = base;
    let mut count = 1;
    // Component boundaries, longest last; backed off from on lookup failure.
    let mut ends = vec![];
    'seq: loop {
        while let Some(n) = s[end..].chars().next() {
            if count >= MAX_SEQ {
                break 'seq;
            }
            if n == VS16 || is_tone(n) || is_tag(n) || n == KEYCAP {
                end += n.len_utf8();
                count += 1;
            } else {
                break;
            }
        }
        ends.push(end);
        if count + 2 <= MAX_SEQ
            && s[end..].starts_with(ZWJ)
            && let Some(n) = s[end + ZWJ.len_utf8()..].chars().next()
            && maybe_start(n)
            && known(&s[end + ZWJ.len_utf8()..end + ZWJ.len_utf8() + n.len_utf8()])
        {
            end += ZWJ.len_utf8() + n.len_utf8();
            count += 2;
            continue;
        }
        break;
    }
    ends.push(end);
    if s[base..].starts_with(VS16) {
        ends.push(base + VS16.len_utf8());
    }
    ends.push(base);
    ends.sort_unstable();
    ends.dedup();
    ends.into_iter().rev().find(|&e| accept(&s[..e]))
}

/// Shortcode for an emoji string (used when the literal would merge with
/// what follows it).
pub fn shortcode(s: &str) -> Option<&'static str> {
    emojis::get(s).and_then(|e| e.shortcode())
}

/// Fully-qualified form of a recognised sequence (`*⃣` → `*️⃣`).
pub fn canonical(seq: &str) -> &str {
    emojis::get(seq).map_or(seq, |e| e.as_str())
}

/// `:name:` → the emoji string.
pub fn from_shortcode(name: &str) -> Option<&'static str> {
    emojis::get_by_shortcode(name).map(|e| e.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments() {
        assert_eq!(emoji_len("😀x"), Some(4));
        assert_eq!(emoji_len("👍🏽!"), Some(8));
        assert_eq!(emoji_len("🏳️‍🌈"), Some("🏳️‍🌈".len()));
        assert_eq!(emoji_len("👨‍👩‍👧‍👦"), Some("👨‍👩‍👧‍👦".len()));
        assert_eq!(emoji_len("🇺🇸🇬🇧"), Some(8));
        assert_eq!(emoji_len("1️⃣"), Some(7));
        assert_eq!(emoji_len("1"), None);
        assert_eq!(emoji_len("#x"), None);
        assert_eq!(emoji_len("©"), None, "text presentation");
        assert_eq!(emoji_len("©️"), Some(5));
        assert_eq!(emoji_len("⚡"), Some(3));
        assert_eq!(emoji_len("❤️"), Some(6));
        assert_eq!(emoji_len("→"), None);
        assert_eq!(emoji_len("a"), None);
        // Invalid combination backs off to the base emoji.
        assert_eq!(emoji_len("😀\u{fe0f}"), Some(4));
    }

    #[test]
    fn shortcodes() {
        assert_eq!(from_shortcode("smile"), Some("😄"));
        assert_eq!(from_shortcode("nope_not_one"), None);
        assert!(shortcode("👍").is_some());
    }
}
