//! Interim tokenizer used until `miackalvin-markdown` lands: plain text,
//! line breaks, mentions (`<@id>`, `<@&id>`, `<#id>`, `@everyone`,
//! `@here`), custom emoji (`<:name:id>`) and bare http(s) links.

use miackalvin_proto::{ChannelId, EmojiId, RoleId, UserId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Text(String),
    LineBreak,
    User(UserId),
    Role(RoleId),
    Channel(ChannelId),
    Everyone,
    Here,
    Emoji {
        id: EmojiId,
        name: String,
        animated: bool,
    },
    Link(String),
}

fn push_text(out: &mut Vec<Token>, s: &str) {
    if s.is_empty() {
        return;
    }
    if let Some(Token::Text(prev)) = out.last_mut() {
        prev.push_str(s);
    } else {
        out.push(Token::Text(s.to_string()));
    }
}

/// Parse `<…>` constructs at the start of `s`; returns token + consumed bytes.
fn angle(s: &str) -> Option<(Token, usize)> {
    let end = s.find('>')?;
    let inner = &s[1..end];
    let tok = if let Some(id) = inner.strip_prefix("@&") {
        Token::Role(id.parse().ok()?)
    } else if let Some(id) = inner.strip_prefix('@') {
        Token::User(id.trim_start_matches('!').parse().ok()?)
    } else if let Some(id) = inner.strip_prefix('#') {
        Token::Channel(id.parse().ok()?)
    } else if inner.starts_with(':') || inner.starts_with("a:") {
        let animated = inner.starts_with("a:");
        let rest = inner.trim_start_matches("a:").trim_start_matches(':');
        let (name, id) = rest.split_once(':')?;
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        Token::Emoji {
            id: id.parse().ok()?,
            name: name.to_string(),
            animated,
        }
    } else if inner.starts_with("https://") || inner.starts_with("http://") {
        // `<https://…>` suppresses embeds but is still a link.
        if inner.chars().any(char::is_whitespace) {
            return None;
        }
        Token::Link(inner.to_string())
    } else {
        return None;
    };
    Some((tok, end + 1))
}

fn link_len(s: &str) -> usize {
    let mut end = s
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    // Trailing punctuation is usually sentence punctuation.
    while end > 0 {
        let last = s[..end].chars().next_back().unwrap_or(' ');
        if matches!(last, '.' | ',' | '!' | '?' | ':' | ';' | '\'') {
            end -= last.len_utf8();
        } else if last == ')' && s[..end].matches(')').count() > s[..end].matches('(').count() {
            end -= 1;
        } else {
            break;
        }
    }
    end
}

pub fn tokenize(src: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut text_start = 0;
    let bytes = src.as_bytes();
    while i < src.len() {
        let rest = &src[i..];
        let at_word_start = i == 0
            || !src[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        let mut matched: Option<(Token, usize)> = None;
        match bytes[i] {
            b'\n' => matched = Some((Token::LineBreak, 1)),
            b'<' => matched = angle(rest),
            b'@' if at_word_start => {
                if rest.starts_with("@everyone") {
                    matched = Some((Token::Everyone, 9));
                } else if rest.starts_with("@here") {
                    matched = Some((Token::Here, 5));
                }
            }
            b'h' if at_word_start
                && (rest.starts_with("https://") || rest.starts_with("http://")) =>
            {
                let n = link_len(rest);
                let scheme_len = if rest.starts_with("https://") { 8 } else { 7 };
                if n > scheme_len {
                    matched = Some((Token::Link(rest[..n].to_string()), n));
                }
            }
            _ => {}
        }
        match matched {
            Some((tok, n)) => {
                push_text(&mut out, &src[text_start..i]);
                out.push(tok);
                i += n;
                text_start = i;
            }
            None => {
                i += rest.chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    push_text(&mut out, &src[text_start..]);
    out
}

/// Only emoji (unicode or custom) and whitespace, at most 27 of them →
/// render large ("jumbo").
pub fn is_emoji_only(tokens: &[Token]) -> bool {
    let mut count = 0;
    for t in tokens {
        match t {
            Token::Emoji { .. } => count += 1,
            Token::Text(s) => {
                for c in s.chars() {
                    if c.is_whitespace() || c == '\u{200d}' || c == '\u{fe0f}' {
                        continue;
                    }
                    if is_emoji_char(c) {
                        count += 1;
                    } else {
                        return false;
                    }
                }
            }
            Token::LineBreak => {}
            _ => return false,
        }
    }
    (1..=27).contains(&count)
}

fn is_emoji_char(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF
        | 0xE0020..=0xE007F | 0x2190..=0x21FF | 0x3030 | 0x303D
        | 0x3297 | 0x3299 | 0x00A9 | 0x00AE | 0x203C | 0x2049 | 0x2122 | 0x2139)
}

/// Only http(s) URLs are ever rendered as links.
pub fn safe_url(url: &str) -> Option<&str> {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_and_breaks() {
        assert_eq!(
            tokenize("a\nb"),
            vec![
                Token::Text("a".into()),
                Token::LineBreak,
                Token::Text("b".into())
            ]
        );
        assert_eq!(tokenize(""), vec![]);
        assert_eq!(tokenize("x < y > z"), vec![Token::Text("x < y > z".into())]);
    }

    #[test]
    fn mentions() {
        let u = UserId::new();
        let r = RoleId::new();
        let c = ChannelId::new();
        let src = format!("hi <@{u}> and <@&{r}> in <#{c}> @everyone@here");
        let toks = tokenize(&src);
        assert!(toks.contains(&Token::User(u)));
        assert!(toks.contains(&Token::Role(r)));
        assert!(toks.contains(&Token::Channel(c)));
        assert!(toks.contains(&Token::Everyone));
        // `@here` glued to a word is not a mention
        assert!(!toks.contains(&Token::Here));
        assert!(
            tokenize("mail me@here.com")
                .iter()
                .all(|t| matches!(t, Token::Text(_)))
        );
        assert_eq!(
            tokenize("<@not-a-uuid>"),
            vec![Token::Text("<@not-a-uuid>".into())]
        );
    }

    #[test]
    fn links() {
        let t = tokenize("see https://example.com/a?b=1. ok");
        assert_eq!(t[1], Token::Link("https://example.com/a?b=1".into()));
        assert_eq!(t[2], Token::Text(". ok".into()));
        let t = tokenize("(https://en.wikipedia.org/wiki/Rust_(programming_language))");
        assert!(matches!(&t[1], Token::Link(u) if u.ends_with("language)")));
        assert_eq!(
            tokenize("<https://x.y/z>"),
            vec![Token::Link("https://x.y/z".into())]
        );
        assert!(
            tokenize("javascript:alert(1)")
                .iter()
                .all(|t| matches!(t, Token::Text(_)))
        );
        assert_eq!(safe_url("JavaScript:alert(1)"), None);
        assert_eq!(safe_url("https://ok"), Some("https://ok"));
    }

    #[test]
    fn emoji_only() {
        assert!(is_emoji_only(&tokenize("🦀")));
        assert!(is_emoji_only(&tokenize("🦀 🎉 👍🏽")));
        let e = EmojiId::new();
        assert!(is_emoji_only(&tokenize(&format!(
            "<:party:{e}> <a:wave:{e}>"
        ))));
        assert!(!is_emoji_only(&tokenize("🦀 rust")));
        assert!(!is_emoji_only(&tokenize("   ")));
        assert!(!is_emoji_only(&tokenize(&"🦀".repeat(30))));
    }
}
