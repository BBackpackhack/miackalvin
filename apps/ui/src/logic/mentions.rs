//! Composer autocomplete: detect the `@user`, `#channel`, `:emoji:` or
//! `/command` token under the caret and splice completions back in.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerKind {
    User,
    Channel,
    Emoji,
    Command,
}

impl TriggerKind {
    pub fn symbol(self) -> char {
        match self {
            Self::User => '@',
            Self::Channel => '#',
            Self::Emoji => ':',
            Self::Command => '/',
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub kind: TriggerKind,
    /// Byte offset of the trigger character.
    pub start: usize,
    /// Byte offset of the caret (end of the token).
    pub end: usize,
    /// Text typed after the trigger.
    pub query: String,
}

/// Is the caret inside an inline code span or code block (odd backtick count)?
fn in_code(before: &str) -> bool {
    let fences = before.matches("```").count();
    if fences % 2 == 1 {
        return true;
    }
    let singles = before.replace("```", "").matches('`').count();
    singles % 2 == 1
}

/// Find the autocomplete trigger ending at `cursor` (a byte offset).
pub fn active_trigger(text: &str, cursor: usize) -> Option<Trigger> {
    let cursor = cursor.min(text.len());
    if !text.is_char_boundary(cursor) {
        return None;
    }
    let before = &text[..cursor];
    if in_code(before) {
        return None;
    }
    // Walk back to the start of the current token.
    let token_start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let token = &before[token_start..];
    let mut chars = token.chars();
    let first = chars.next()?;
    let kind = match first {
        '@' => TriggerKind::User,
        '#' => TriggerKind::Channel,
        ':' => TriggerKind::Emoji,
        '/' if token_start == 0 => TriggerKind::Command,
        _ => return None,
    };
    let query: String = chars.collect();
    if query
        .chars()
        .any(|c| matches!(c, '@' | '#' | '<' | '>' | '`'))
    {
        return None;
    }
    if kind == TriggerKind::Emoji {
        // `:)` and closed `:name:` are not completions; need 2+ chars.
        if query.chars().count() < 2 || query.contains(':') {
            return None;
        }
        if !query
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '+')
        {
            return None;
        }
    }
    if kind == TriggerKind::Command && query.contains('/') {
        return None;
    }
    Some(Trigger {
        kind,
        start: token_start,
        end: cursor,
        query,
    })
}

/// Replace the trigger token with `replacement` plus a trailing space.
/// Returns the new text and the caret byte offset.
pub fn apply_completion(text: &str, trigger: &Trigger, replacement: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len() + replacement.len() + 1);
    out.push_str(&text[..trigger.start]);
    out.push_str(replacement);
    let rest = &text[trigger.end.min(text.len())..];
    if !rest.starts_with(' ') {
        out.push(' ');
    }
    let caret = out.len() + usize::from(rest.starts_with(' '));
    out.push_str(rest);
    (out, caret)
}

/// Convert a UTF-16 offset (DOM selection) to a byte offset.
pub fn utf16_to_byte(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        if units >= utf16 {
            return i;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// Convert a byte offset to a UTF-16 offset (for `setSelectionRange`).
pub fn byte_to_utf16(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())]
        .chars()
        .map(char::len_utf16)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trig(text: &str) -> Option<Trigger> {
        active_trigger(text, text.len())
    }

    #[test]
    fn detects_triggers() {
        let t = trig("hey @al").unwrap();
        assert_eq!(t.kind, TriggerKind::User);
        assert_eq!(t.query, "al");
        assert_eq!(t.start, 4);
        assert_eq!(trig("@").unwrap().query, "");
        assert_eq!(trig("see #gen").unwrap().kind, TriggerKind::Channel);
        assert_eq!(trig("nice :thu").unwrap().kind, TriggerKind::Emoji);
        assert_eq!(trig("/gi").unwrap().kind, TriggerKind::Command);
    }

    #[test]
    fn ignores_non_triggers() {
        assert!(trig("email@example.com").is_none(), "mid-word @");
        assert!(trig("hey @alice ").is_none(), "caret after space");
        assert!(trig("smile :)").is_none());
        assert!(trig("done :ok:").is_none(), "closed emoji");
        assert!(trig("a :x").is_none(), "emoji needs 2 chars");
        assert!(trig("path a/b").is_none());
        assert!(trig("text /cmd").is_none(), "commands only at start");
        assert!(trig("`code @x").is_none(), "inside inline code");
        assert!(trig("```\n@x").is_none(), "inside code block");
        assert!(trig("`a` @x").is_some(), "after closed code");
    }

    #[test]
    fn caret_in_middle() {
        let text = "hi @bo there";
        let t = active_trigger(text, 6).unwrap();
        assert_eq!(t.query, "bo");
        let (out, caret) = apply_completion(text, &t, "<@123>");
        assert_eq!(out, "hi <@123> there");
        assert_eq!(&out[..caret], "hi <@123> ");
    }

    #[test]
    fn completion_appends_space_at_end() {
        let text = "ping @ali";
        let t = trig(text).unwrap();
        let (out, caret) = apply_completion(text, &t, "<@42>");
        assert_eq!(out, "ping <@42> ");
        assert_eq!(caret, out.len());
    }

    #[test]
    fn utf16_offsets() {
        let s = "🦀 @x";
        assert_eq!(utf16_to_byte(s, 0), 0);
        assert_eq!(utf16_to_byte(s, 2), 4, "crab is 2 UTF-16 units / 4 bytes");
        assert_eq!(utf16_to_byte(s, 99), s.len());
        assert_eq!(byte_to_utf16(s, 4), 2);
        let t = active_trigger(s, utf16_to_byte(s, 5)).unwrap();
        assert_eq!(t.query, "x");
    }
}
