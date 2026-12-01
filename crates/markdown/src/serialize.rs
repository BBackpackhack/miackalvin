//! AST → markdown, such that re-parsing yields the same AST.
//!
//! Text is escaped conservatively (every char that could start markup, plus
//! block markers at the start of a line). Italic picks `*` or `_` from its
//! neighbours and content so that delimiter runs never merge; adjacent
//! quotes and same-kind lists get a blank line between them so they stay
//! separate.

use crate::emoji;
use crate::{Block, Inline};

pub fn blocks(bs: &[Block]) -> String {
    let mut out = String::new();
    for (i, b) in bs.iter().enumerate() {
        if i > 0 {
            out.push('\n');
            if needs_gap(&bs[i - 1], b) {
                out.push('\n');
            }
        }
        block(b, &mut out);
    }
    out
}

fn needs_gap(a: &Block, b: &Block) -> bool {
    match (a, b) {
        (Block::Quote(_), Block::Quote(_)) => true,
        (Block::List { ordered: x, .. }, Block::List { ordered: y, .. }) => x == y,
        _ => false,
    }
}

fn block(b: &Block, out: &mut String) {
    match b {
        Block::Paragraph(inl) => out.push_str(&inline_fresh(inl)),
        Block::Heading { level, content } => {
            for _ in 0..(*level).clamp(1, 3) {
                out.push('#');
            }
            out.push(' ');
            out.push_str(&inline_fresh(content));
        }
        Block::Subtext(content) => {
            out.push_str("-# ");
            out.push_str(&inline_fresh(content));
        }
        Block::Quote(inner) => {
            let s = blocks(inner);
            for (i, line) in s.split('\n').enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                out.push_str("> ");
                out.push_str(line);
            }
        }
        Block::CodeBlock { lang, code } => {
            out.push_str("```");
            if let Some(l) = lang {
                out.push_str(l);
            }
            out.push('\n');
            out.push_str(code);
            out.push_str("\n```");
        }
        Block::List {
            ordered,
            start,
            items,
        } => list(*ordered, *start, items, 0, out),
    }
}

fn list(ordered: bool, start: u32, items: &[Vec<Block>], indent: usize, out: &mut String) {
    for (k, item) in items.iter().enumerate() {
        if k > 0 {
            out.push('\n');
        }
        for _ in 0..indent {
            out.push(' ');
        }
        if ordered {
            let n = start.saturating_add(k as u32).min(999_999_999);
            out.push_str(&n.to_string());
            out.push_str(". ");
        } else {
            out.push_str("- ");
        }
        let mut first = true;
        for b in item {
            match b {
                Block::Paragraph(inl) if first => out.push_str(&inline_fresh(inl)),
                Block::List {
                    ordered,
                    start,
                    items,
                } => {
                    out.push('\n');
                    list(*ordered, *start, items, indent + 2, out);
                }
                other => {
                    // Not produced by the parser; best effort.
                    out.push('\n');
                    block(other, out);
                }
            }
            first = false;
        }
    }
}

/// Chars escaped in text anywhere.
fn special(c: char) -> bool {
    matches!(
        c,
        '\\' | '*' | '_' | '~' | '|' | '`' | '<' | '>' | '[' | ']' | ':' | '@' | '#'
    )
}

#[derive(Clone, Copy, Default)]
struct Flags {
    /// Inside a `*` italic: nested italics must use `_`.
    star_it: bool,
    /// Inside a `_` italic: nested italics must use `*`.
    us_it: bool,
    /// Delimiter char of the direct parent when it's bold (`*`) or
    /// underline (`_`): an italic touching the parent's own delimiter is
    /// parsed back correctly (`***a* b**`, `**a *b***`, `___a___`).
    parent: Option<char>,
    /// Position among siblings.
    first: bool,
    last: bool,
}

struct Ser {
    out: String,
    /// The last thing written was this (unescaped) delimiter char.
    last_delim: Option<char>,
    /// The last thing written was a bare URL (text after it must not
    /// extend it).
    after_url: bool,
    /// Italics that found no safe delimiter (used to retry the other one).
    fallbacks: usize,
}

fn inline_fresh(nodes: &[Inline]) -> String {
    let mut s = Ser {
        out: String::new(),
        last_delim: None,
        after_url: false,
        fallbacks: 0,
    };
    s.nodes(nodes, None, Flags::default());
    s.out
}

/// First char a node serialises to (`\` for escaped text; `*` assumed for
/// italics).
fn lead(n: &Inline) -> Option<char> {
    Some(match n {
        Inline::Text(t) => {
            let c = t.chars().next()?;
            if special(c) { '\\' } else { c }
        }
        Inline::Bold(_) | Inline::Italic(_) => '*',
        Inline::Underline(_) => '_',
        Inline::Strike(_) => '~',
        Inline::Spoiler(_) => '|',
        Inline::Code(_) => '`',
        Inline::Link { .. } => '[',
        Inline::AutoLink {
            url,
            suppress_embed: false,
        } => url.chars().next()?,
        Inline::AutoLink { .. }
        | Inline::UserMention(_)
        | Inline::RoleMention(_)
        | Inline::ChannelMention(_)
        | Inline::CustomEmoji { .. }
        | Inline::Timestamp { .. } => '<',
        Inline::Everyone | Inline::Here => '@',
        Inline::UnicodeEmoji(e) if always_shortcode(e) => ':',
        Inline::UnicodeEmoji(e) => e.chars().next()?,
        Inline::LineBreak => '\n',
    })
}

/// Does unescaped raw text inside `nodes` (code, URLs, emoji names) contain
/// a run of `d` that could close an italic? Conservative.
fn raw_has_closer(nodes: &[Inline], d: u8) -> bool {
    fn risky(s: &str, d: u8) -> bool {
        // Same escape rule as the parser (the char before raw text is
        // always a non-backslash delimiter).
        let b = s.as_bytes();
        let mut escaped = vec![false; b.len()];
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' && i + 1 < b.len() && b[i + 1].is_ascii_punctuation() {
                escaped[i + 1] = true;
                i += 2;
            } else {
                i += 1;
            }
        }
        let mut i = 0;
        while i < b.len() {
            if b[i] != d || escaped[i] {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < b.len() && b[j] == d && !escaped[j] {
                j += 1;
            }
            if matches!(j - i, 1 | 3) {
                let closes = if d == b'*' {
                    i == 0 || !b[i - 1].is_ascii_whitespace()
                } else {
                    !s[j..].starts_with(char::is_alphanumeric)
                };
                if closes {
                    return true;
                }
            }
            i = j;
        }
        false
    }
    nodes.iter().any(|n| match n {
        Inline::Code(c) => risky(c, d),
        Inline::AutoLink { url, .. } => risky(url, d),
        Inline::Link { url, label } => risky(url, d) || raw_has_closer(label, d),
        Inline::CustomEmoji { name, .. } => risky(name, d),
        Inline::Bold(c)
        | Inline::Italic(c)
        | Inline::Underline(c)
        | Inline::Strike(c)
        | Inline::Spoiler(c) => raw_has_closer(c, d),
        _ => false,
    })
}

/// Whether an italic with this content may use `*` / `_`, ignoring its
/// neighbours.
fn italic_content_ok(content: &[Inline], flags: Flags, sole_in_bold: bool) -> (bool, bool) {
    (
        !flags.star_it && mode_ok(content, true, sole_in_bold),
        !flags.us_it && mode_ok(content, false, sole_in_bold),
    )
}

/// Can an italic with this content use `*` (`star`) or `_`? Nested italics
/// must then be able to use the other delimiter.
fn mode_ok(content: &[Inline], star: bool, sole_in_bold: bool) -> bool {
    let base = if star {
        // A lone bold child would read as `***x***` (bold+italic); touching
        // ones at either end are fine (`***a** b*`, `*a **b***`).
        !raw_has_closer(content, b'*')
            && !matches!(content, [Inline::Bold(_)])
            && (!starts_ws(content) || sole_in_bold)
            && !ends_ws(content)
            // `*` + U+20E3 would read as a keycap emoji (except inside
            // `***…***`, where the third star is never a scan position).
            && (sole_in_bold
                || !matches!(content.first(), Some(Inline::Text(t))
                    if t.starts_with('\u{20e3}') || t.starts_with("\u{fe0f}\u{20e3}")))
    } else {
        !raw_has_closer(content, b'_') && !matches!(content, [Inline::Underline(_)])
    };
    base && nested_ok(content, !star)
}

fn nested_ok(nodes: &[Inline], star: bool) -> bool {
    nodes.iter().all(|n| match n {
        Inline::Italic(c) => mode_ok(c, star, false),
        Inline::Bold(c) => match c.as_slice() {
            [Inline::Italic(x)] => mode_ok(x, star, true),
            _ => nested_ok(c, star),
        },
        Inline::Underline(c) | Inline::Strike(c) | Inline::Spoiler(c) => nested_ok(c, star),
        _ => true,
    })
}

/// Emoji written as `:shortcode:` regardless of neighbours: `*️⃣` would
/// merge into emphasis runs, and letter-like emoji (`🅰️`, `ℹ️`) count as
/// alphanumeric for `_` word boundaries.
fn always_shortcode(e: &str) -> bool {
    (e.starts_with('*')
        || e.starts_with(char::is_alphanumeric)
        || e.ends_with(char::is_alphanumeric))
        && emoji::shortcode(e).is_some()
}

fn starts_ws(nodes: &[Inline]) -> bool {
    match nodes.first() {
        Some(Inline::Text(t)) => t.starts_with(char::is_whitespace),
        Some(Inline::LineBreak) => true,
        _ => false,
    }
}

fn ends_ws(nodes: &[Inline]) -> bool {
    match nodes.last() {
        Some(Inline::Text(t)) => t.ends_with(char::is_whitespace),
        Some(Inline::LineBreak) => true,
        // `**x **` + `*` makes a `***` run preceded by whitespace.
        Some(Inline::Bold(c)) => ends_ws(c),
        _ => false,
    }
}

impl Ser {
    fn at_line_start(&self) -> bool {
        self.out.is_empty() || self.out.ends_with('\n')
    }

    fn prev_alnum(&self) -> bool {
        self.last_delim.is_none()
            && self
                .out
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
    }

    fn raw(&mut self, s: &str) {
        self.out.push_str(s);
        self.last_delim = None;
        self.after_url = false;
    }

    fn delim(&mut self, d: &str) {
        self.out.push_str(d);
        self.last_delim = d.chars().next();
        // `after_url` survives delimiters: `url*-x*` would extend the URL.
    }

    fn nodes(&mut self, nodes: &[Inline], after: Option<char>, flags: Flags) {
        for (i, n) in nodes.iter().enumerate() {
            let next = match nodes.get(i + 1) {
                // An italic that can only use one delimiter announces it;
                // one that can use either adapts to us (neutral `!`).
                Some(Inline::Italic(c)) => {
                    let after_next = match nodes.get(i + 2) {
                        Some(m) => lead(m),
                        None => after,
                    };
                    let closes_parent = |d| i + 2 == nodes.len() && flags.parent == Some(d);
                    let (s, u) = italic_content_ok(c, flags, false);
                    let s = s && (after_next != Some('*') || closes_parent('*'));
                    let u = u
                        && (after_next != Some('_') || closes_parent('_'))
                        && !after_next.is_some_and(char::is_alphanumeric);
                    match (s, u) {
                        (true, false) => Some('*'),
                        (false, true) => Some('_'),
                        _ => Some('!'),
                    }
                }
                Some(m) => lead(m),
                None => after,
            };
            let f = Flags {
                first: i == 0,
                last: i + 1 == nodes.len(),
                ..flags
            };
            if let Inline::UnicodeEmoji(e) = n {
                self.emoji(
                    e,
                    i.checked_sub(1).and_then(|k| nodes.get(k)),
                    &nodes[i + 1..],
                    after,
                );
                continue;
            }
            self.node(n, next, f);
        }
    }

    /// A unicode emoji: literally, unless it would merge with its neighbours
    /// when re-segmented (then as `:shortcode:`).
    fn emoji(&mut self, e: &str, prev: Option<&Inline>, rest: &[Inline], after: Option<char>) {
        let mut probe = e.to_string();
        for n in rest {
            match n {
                Inline::Text(t) => probe.extend(t.chars().take(16)),
                Inline::UnicodeEmoji(x) => probe.push_str(x),
                other => {
                    probe.extend(lead(other));
                    break;
                }
            }
            if probe.len() > e.len() + 64 {
                break;
            }
        }
        if rest.is_empty() {
            probe.extend(after);
        }
        let merges = emoji::emoji_len(&probe) != Some(e.len())
            || always_shortcode(e)
            // `❤` + ZWJ (text) + `🔥` would join into one sequence.
            || matches!(prev, Some(Inline::Text(t)) if t.ends_with('\u{200d}'));
        match emoji::shortcode(e) {
            Some(code) if merges => self.raw(&format!(":{code}:")),
            _ => self.raw(e),
        }
    }

    fn wrap(&mut self, d: &str, content: &[Inline], flags: Flags) {
        let flags = Flags {
            parent: match d {
                "**" => Some('*'),
                "__" => Some('_'),
                _ => None,
            },
            ..flags
        };
        self.delim(d);
        self.nodes(content, d.chars().next(), flags);
        self.delim(d);
    }

    fn node(&mut self, n: &Inline, next: Option<char>, flags: Flags) {
        match n {
            Inline::Text(t) => self.text(t),
            Inline::Bold(c) => self.wrap("**", c, flags),
            Inline::Underline(c) => self.wrap("__", c, flags),
            Inline::Strike(c) => self.wrap("~~", c, flags),
            Inline::Spoiler(c) => self.wrap("||", c, flags),
            Inline::Italic(c) => self.italic(c, next, flags),
            Inline::Code(code) => self.code(code),
            Inline::Link { url, label } => {
                let label = inline_fresh(label);
                self.raw(&format!("[{label}]({url})"));
            }
            Inline::AutoLink {
                url,
                suppress_embed,
            } => {
                if *suppress_embed {
                    self.raw(&format!("<{url}>"));
                } else {
                    self.raw(url);
                    self.after_url = true;
                }
            }
            Inline::UserMention(u) => self.raw(&format!("<@{u}>")),
            Inline::RoleMention(r) => self.raw(&format!("<@&{r}>")),
            Inline::ChannelMention(c) => self.raw(&format!("<#{c}>")),
            Inline::Everyone => self.raw("@everyone"),
            Inline::Here => self.raw("@here"),
            Inline::CustomEmoji { id, name, animated } => {
                let a = if *animated { "a" } else { "" };
                self.raw(&format!("<{a}:{name}:{id}>"));
            }
            Inline::UnicodeEmoji(e) => self.emoji(e, None, &[], next),
            Inline::Timestamp { unix, style } => self.raw(&format!("<t:{unix}:{style}>")),
            Inline::LineBreak => self.raw("\n"),
        }
    }

    fn italic(&mut self, content: &[Inline], next: Option<char>, flags: Flags) {
        // Touching the parent bold/underline's own delimiter is fine.
        let open_parent = |c| flags.first && flags.parent == Some(c);
        let close_parent = |c| flags.last && flags.parent == Some(c);
        let prev_star = self.last_delim == Some('*') && !open_parent('*');
        let prev_us = self.last_delim == Some('_') && !open_parent('_');
        let next_star = next == Some('*') && !close_parent('*');
        let next_us = next == Some('_') && !close_parent('_');
        let sole_in_bold = open_parent('*') && close_parent('*');
        let (star_content, us_content) = italic_content_ok(content, flags, sole_in_bold);
        let star_ok = star_content && !prev_star && !next_star;
        let us_ok = us_content
            && !prev_us
            && !self.prev_alnum()
            && !next_us
            && !next.is_some_and(char::is_alphanumeric);
        let star = Flags {
            star_it: true,
            ..flags
        };
        let us = Flags {
            us_it: true,
            ..flags
        };
        match (star_ok, us_ok) {
            (true, true) => {
                // Prefer `*`, unless that forces a nested italic into a
                // delimiter it can't use.
                let snapshot = (
                    self.out.len(),
                    self.last_delim,
                    self.after_url,
                    self.fallbacks,
                );
                self.wrap("*", content, star);
                if self.fallbacks > snapshot.3 {
                    self.out.truncate(snapshot.0);
                    (self.last_delim, self.after_url, self.fallbacks) =
                        (snapshot.1, snapshot.2, snapshot.3);
                    self.wrap("_", content, us);
                }
            }
            (true, false) => self.wrap("*", content, star),
            (false, true) => self.wrap("_", content, us),
            (false, false) => {
                self.fallbacks += 1;
                self.wrap("*", content, star);
            }
        }
    }

    fn code(&mut self, code: &str) {
        // Pick a fence length that doesn't occur (unescaped) inside.
        let b = code.as_bytes();
        let mut escaped = vec![false; b.len()];
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' && i + 1 < b.len() && b[i + 1].is_ascii_punctuation() {
                escaped[i + 1] = true;
                i += 2;
            } else {
                i += 1;
            }
        }
        let mut has1 = false;
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'`' && !escaped[i] {
                let mut j = i;
                while j < b.len() && b[j] == b'`' && !escaped[j] {
                    j += 1;
                }
                has1 |= j - i == 1;
                i = j;
            } else {
                i += 1;
            }
        }
        let fence = if has1 { "``" } else { "`" };
        self.raw(&format!("{fence}{code}{fence}"));
    }

    fn text(&mut self, t: &str) {
        let mut rest = t;
        if self.after_url
            && let Some(c) = rest.chars().next()
            && c.is_ascii_punctuation()
            && !special(c)
        {
            self.out.push('\\');
            self.out.push(c);
            rest = &rest[1..];
        }
        self.after_url = false;
        if self.at_line_start() {
            let trimmed = rest.trim_start_matches(' ');
            let lead = &rest[..rest.len() - trimmed.len()];
            self.out.push_str(lead);
            rest = trimmed;
            if let Some(r) = rest.strip_prefix(['-', '+']) {
                self.out.push('\\');
                self.out.push_str(&rest[..1]);
                rest = r;
            } else {
                let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                if digits > 0 && rest.as_bytes().get(digits) == Some(&b'.') {
                    self.out.push_str(&rest[..digits]);
                    self.out.push_str("\\.");
                    rest = &rest[digits + 1..];
                }
            }
        }
        for c in rest.chars() {
            if special(c) {
                self.out.push('\\');
            }
            self.out.push(c);
        }
        self.last_delim = None;
    }
}
