//! The rich composer's document model.
//!
//! The markdown string is the single source of truth (it is what gets sent:
//! `**bold**`, `<@uuid>`, `<:name:uuid>`, …). [`Doc::parse`] splits it into
//! lines and styled spans for display — markers like `**` stay in the text
//! (shown dimmed) while their content is rendered bold, mentions and custom
//! emoji become atomic chips. The parse is an *exact partition* of the
//! source: every byte lands in exactly one span, so [`Doc::to_markdown`]
//! reproduces the input byte-for-byte and caret offsets map 1:1 between the
//! DOM and the string.
//!
//! The grammar follows Discord-flavoured markdown closely enough for live
//! highlighting (the message renderer is the authority on display).

use miackalvin_proto::{ChannelId, EmojiId, RoleId, UserId};

/// Inline style flags (combinable).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style(u16);

impl Style {
    pub const NONE: Style = Style(0);
    pub const BOLD: Style = Style(1);
    pub const ITALIC: Style = Style(1 << 1);
    pub const UNDERLINE: Style = Style(1 << 2);
    pub const STRIKE: Style = Style(1 << 3);
    pub const SPOILER: Style = Style(1 << 4);
    pub const CODE: Style = Style(1 << 5);
    pub const LINK: Style = Style(1 << 6);
    /// `@everyone` / `@here`.
    pub const MENTION: Style = Style(1 << 7);
    /// Language tag after an opening code fence.
    pub const LANG: Style = Style(1 << 8);

    pub const fn union(self, other: Style) -> Style {
        Style(self.0 | other.0)
    }
    pub const fn contains(self, other: Style) -> bool {
        self.0 & other.0 == other.0
    }
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// CSS classes for this style (`md-b`, `md-i`, …).
    pub fn classes(self) -> Vec<&'static str> {
        const NAMES: [(Style, &str); 9] = [
            (Style::BOLD, "md-b"),
            (Style::ITALIC, "md-i"),
            (Style::UNDERLINE, "md-u"),
            (Style::STRIKE, "md-s"),
            (Style::SPOILER, "md-spoiler"),
            (Style::CODE, "md-code"),
            (Style::LINK, "md-link"),
            (Style::MENTION, "md-mention"),
            (Style::LANG, "md-lang"),
        ];
        NAMES
            .iter()
            .filter(|(s, _)| self.contains(*s))
            .map(|(_, n)| *n)
            .collect()
    }
}

impl std::ops::BitOr for Style {
    type Output = Style;
    fn bitor(self, rhs: Style) -> Style {
        self.union(rhs)
    }
}

/// An atomic token shown as a chip (deleted/moved as a unit).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Chip {
    User(UserId),
    Role(RoleId),
    Channel(ChannelId),
    Emoji {
        id: EmojiId,
        name: String,
        animated: bool,
    },
}

impl Chip {
    /// Markdown source of the chip.
    pub fn markdown(&self) -> String {
        match self {
            Chip::User(id) => format!("<@{id}>"),
            Chip::Role(id) => format!("<@&{id}>"),
            Chip::Channel(id) => format!("<#{id}>"),
            Chip::Emoji { id, name, animated } => {
                format!("<{}:{name}:{id}>", if *animated { "a" } else { "" })
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpanKind {
    /// Plain (possibly styled) text.
    Text,
    /// Formatting syntax: `**`, `> `, `` ` ``, `- `, `\` …
    Marker,
    /// A link (`https://…`, `<https://…>` or the url part of `[t](url)`).
    Link,
    Chip(Chip),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub kind: SpanKind,
    pub style: Style,
    /// Exact markdown source of this span.
    pub src: String,
}

impl Span {
    fn new(kind: SpanKind, style: Style, src: &str) -> Self {
        Self {
            kind,
            style,
            src: src.to_string(),
        }
    }
    pub fn len(&self) -> usize {
        self.src.len()
    }
    pub fn is_empty(&self) -> bool {
        self.src.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Plain,
    /// `# `, `## `, `### `.
    Heading(u8),
    /// `-# ` small text.
    Subtext,
    /// `- ` / `* ` (optionally indented).
    Bullet,
    /// `1. ` (optionally indented).
    Ordered,
    /// Line starting a multi-line code block (```` ```lang ````).
    FenceOpen,
    /// Inside a multi-line code block.
    Code,
    /// Line closing a multi-line code block.
    FenceClose,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    /// Inside a `> ` / `>>> ` quote.
    pub quote: bool,
    pub spans: Vec<Span>,
    /// Byte offset (within the line) of a ```` ``` ```` opening a multi-line block.
    pub fence_open: Option<usize>,
    /// Byte offset (within the line) of a ```` ``` ```` closing the open block.
    pub fence_close: Option<usize>,
}

impl Line {
    pub fn len(&self) -> usize {
        self.spans.iter().map(Span::len).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.spans.iter().all(Span::is_empty)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doc {
    pub lines: Vec<Line>,
}

impl Doc {
    /// Parse markdown source into styled lines (never fails).
    pub fn parse(src: &str) -> Doc {
        let mut lines = Vec::new();
        let mut in_code = false;
        let mut quote_rest = false;
        for raw in src.split('\n') {
            let mut spans = Vec::new();
            if in_code {
                let (kind, close, reopen) = parse_code_line(raw, &mut spans);
                in_code = close.is_none() || reopen.is_some();
                lines.push(Line {
                    kind,
                    quote: quote_rest,
                    spans,
                    fence_open: reopen,
                    fence_close: close,
                });
                continue;
            }
            let mut pos = 0;
            let mut quote = quote_rest;
            if !quote_rest {
                if raw.starts_with(">>> ") {
                    spans.push(Span::new(SpanKind::Marker, Style::NONE, ">>> "));
                    pos = 4;
                    quote = true;
                    quote_rest = true;
                } else if raw.starts_with("> ") {
                    spans.push(Span::new(SpanKind::Marker, Style::NONE, "> "));
                    pos = 2;
                    quote = true;
                }
            }
            let (mut kind, prefix_len) = block_prefix(&raw[pos..]);
            if prefix_len > 0 {
                spans.push(Span::new(
                    SpanKind::Marker,
                    Style::NONE,
                    &raw[pos..pos + prefix_len],
                ));
                pos += prefix_len;
            }
            let style = match kind {
                LineKind::Heading(_) => Style::BOLD,
                _ => Style::NONE,
            };
            let mut p = Inline::new(&raw[pos..]);
            let fence_open = p.run(style, &mut spans, true).map(|at| {
                in_code = true;
                if at == 0 && kind == LineKind::Plain {
                    kind = LineKind::FenceOpen;
                }
                pos + at
            });
            lines.push(Line {
                kind,
                quote,
                spans,
                fence_open,
                fence_close: None,
            });
        }
        Doc { lines }
    }

    /// Serialise back to markdown (lossless).
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        for (i, l) in self.lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            for s in &l.spans {
                out.push_str(&s.src);
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.lines.len() <= 1 && self.lines.iter().all(Line::is_empty)
    }

    /// All chips with their byte ranges in the source.
    pub fn chips(&self) -> Vec<(usize, usize, Chip)> {
        let mut out = vec![];
        let mut at = 0;
        for (i, l) in self.lines.iter().enumerate() {
            if i > 0 {
                at += 1;
            }
            for s in &l.spans {
                if let SpanKind::Chip(c) = &s.kind {
                    out.push((at, at + s.len(), c.clone()));
                }
                at += s.len();
            }
        }
        out
    }
}

/// A line inside an open code block: its kind, where the block closes and
/// where a new block re-opens (offsets within the line).
fn parse_code_line(raw: &str, spans: &mut Vec<Span>) -> (LineKind, Option<usize>, Option<usize>) {
    match raw.find("```") {
        Some(p) => {
            if p > 0 {
                spans.push(Span::new(SpanKind::Text, Style::CODE, &raw[..p]));
            }
            spans.push(Span::new(SpanKind::Marker, Style::NONE, "```"));
            let mut inl = Inline::new(&raw[p + 3..]);
            let reopen = inl.run(Style::NONE, spans, true).map(|at| p + 3 + at);
            let kind = if p == 0 {
                LineKind::FenceClose
            } else {
                LineKind::Code
            };
            (kind, Some(p), reopen)
        }
        None => {
            if !raw.is_empty() {
                spans.push(Span::new(SpanKind::Text, Style::CODE, raw));
            }
            (LineKind::Code, None, None)
        }
    }
}

/// Block-level prefix at the start of a line (after any quote marker).
fn block_prefix(s: &str) -> (LineKind, usize) {
    for (p, n) in [("### ", 3u8), ("## ", 2), ("# ", 1)] {
        if s.starts_with(p) {
            return (LineKind::Heading(n), p.len());
        }
    }
    if s.starts_with("-# ") {
        return (LineKind::Subtext, 3);
    }
    let indent = s.len() - s.trim_start_matches(' ').len();
    let rest = &s[indent..];
    if rest.starts_with("- ") || rest.starts_with("* ") {
        return (LineKind::Bullet, indent + 2);
    }
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if (1..=9).contains(&digits) && rest[digits..].starts_with(". ") {
        return (LineKind::Ordered, indent + digits + 2);
    }
    (LineKind::Plain, 0)
}

const DELIMS: [(&str, Style); 6] = [
    ("||", Style::SPOILER),
    ("~~", Style::STRIKE),
    ("**", Style::BOLD),
    ("__", Style::UNDERLINE),
    ("*", Style::ITALIC),
    ("_", Style::ITALIC),
];

fn first_char(s: &str) -> Option<char> {
    s.chars().next()
}

fn prev_char(s: &str, i: usize) -> Option<char> {
    s[..i].chars().next_back()
}

fn is_boundary(c: Option<char>) -> bool {
    c.is_none_or(|c| !c.is_alphanumeric())
}

fn run_len(s: &str, c: char) -> usize {
    s.len() - s.trim_start_matches(c).len()
}

/// Find a run of exactly `n` backticks at or after `from`.
fn find_backticks(s: &str, from: usize, n: usize) -> Option<usize> {
    let mut j = from;
    while j < s.len() {
        let r = run_len(&s[j..], '`');
        if r == n {
            return Some(j);
        }
        j += r.max(first_char(&s[j..]).map_or(1, char::len_utf8));
    }
    None
}

/// Length of a bare link at the start of `s` (`0` if none).
fn link_len(s: &str) -> usize {
    let lower = s.get(..8).unwrap_or(s).to_ascii_lowercase();
    let scheme = if lower.starts_with("https://") {
        8
    } else if lower.starts_with("http://") {
        7
    } else {
        return 0;
    };
    let mut end = s
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    while end > scheme {
        let last = s[..end].chars().next_back().unwrap_or(' ');
        if matches!(
            last,
            '.' | ',' | '!' | '?' | ':' | ';' | '\'' | '*' | '_' | '~' | '|'
        ) {
            end -= last.len_utf8();
        } else if last == ')' && s[..end].matches(')').count() > s[..end].matches('(').count() {
            end -= 1;
        } else {
            break;
        }
    }
    if end > scheme { end } else { 0 }
}

/// `<…>` token at the start of `s`: chip or suppressed link.
fn angle(s: &str) -> Option<(Span, usize)> {
    let end = s.get(..200).unwrap_or(s).find('>')?;
    let inner = &s[1..end];
    let src = &s[..=end];
    let chip = if let Some(id) = inner.strip_prefix("@&") {
        Chip::Role(id.parse().ok()?)
    } else if let Some(id) = inner.strip_prefix('@') {
        Chip::User(id.trim_start_matches('!').parse().ok()?)
    } else if let Some(id) = inner.strip_prefix('#') {
        Chip::Channel(id.parse().ok()?)
    } else if inner.starts_with(':') || inner.starts_with("a:") {
        let animated = inner.starts_with("a:");
        let rest = if animated { &inner[2..] } else { &inner[1..] };
        let (name, id) = rest.split_once(':')?;
        if name.len() < 2
            || name.len() > 32
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return None;
        }
        Chip::Emoji {
            id: id.parse().ok()?,
            name: name.to_string(),
            animated,
        }
    } else if link_len(inner) == inner.len() && !inner.is_empty() {
        return Some((Span::new(SpanKind::Link, Style::LINK, src), src.len()));
    } else {
        return None;
    };
    Some((Span::new(SpanKind::Chip(chip), Style::NONE, src), src.len()))
}

/// Length of the chip token (`<@id>`, `<#id>`, `<:name:id>`, …) at the
/// start of `s`, if any.
pub fn chip_len(s: &str) -> Option<usize> {
    if !s.starts_with('<') {
        return None;
    }
    angle(s)
        .filter(|(sp, _)| matches!(sp.kind, SpanKind::Chip(_)))
        .map(|(_, l)| l)
}

/// `[text](https://url)` at the start of `s`: (text end, total length).
fn masked_link(s: &str) -> Option<(usize, usize)> {
    let close = s.find("](")?;
    let text = &s[1..close];
    if text.is_empty() || text.contains('[') || text.contains(']') {
        return None;
    }
    let url_start = close + 2;
    let url_end = url_start + s[url_start..].find(')')?;
    let url = &s[url_start..url_end];
    (link_len(url) == url.len() && !url.is_empty()).then_some((close, url_end + 1))
}

/// Inline parser over one line (or the content of a delimiter pair).
struct Inline<'a> {
    s: &'a str,
}

impl<'a> Inline<'a> {
    fn new(s: &'a str) -> Self {
        Self { s }
    }

    /// Parse into `out`. At the top level an unclosed ```` ``` ```` opens a
    /// multi-line code block: returns its byte offset.
    fn run(&mut self, style: Style, out: &mut Vec<Span>, top: bool) -> Option<usize> {
        let s = self.s;
        let mut i = 0;
        let mut text_start = 0;
        let flush = |out: &mut Vec<Span>, from: usize, to: usize| {
            if to > from {
                out.push(Span::new(SpanKind::Text, style, &s[from..to]));
            }
        };
        'outer: while i < s.len() {
            let rest = &s[i..];
            let Some(c) = first_char(rest) else { break };
            match c {
                '\\' => {
                    if let Some(n) = rest[1..].chars().next().filter(char::is_ascii_punctuation) {
                        flush(out, text_start, i);
                        out.push(Span::new(SpanKind::Marker, style, "\\"));
                        out.push(Span::new(SpanKind::Text, style, &rest[1..1 + n.len_utf8()]));
                        i += 1 + n.len_utf8();
                        text_start = i;
                        continue;
                    }
                }
                '`' => {
                    let n = run_len(rest, '`');
                    if let Some(close) = find_backticks(s, i + n, n) {
                        flush(out, text_start, i);
                        out.push(Span::new(SpanKind::Marker, style, &s[i..i + n]));
                        if close > i + n {
                            out.push(Span::new(
                                SpanKind::Text,
                                style | Style::CODE,
                                &s[i + n..close],
                            ));
                        }
                        out.push(Span::new(SpanKind::Marker, style, &s[close..close + n]));
                        i = close + n;
                        text_start = i;
                        continue;
                    }
                    if top && n == 3 {
                        flush(out, text_start, i);
                        out.push(Span::new(SpanKind::Marker, Style::NONE, "```"));
                        if i + 3 < s.len() {
                            out.push(Span::new(SpanKind::Text, Style::LANG, &s[i + 3..]));
                        }
                        return Some(i);
                    }
                    i += n;
                    continue;
                }
                '<' => {
                    if let Some((span, len)) = angle(rest) {
                        flush(out, text_start, i);
                        out.push(span);
                        i += len;
                        text_start = i;
                        continue;
                    }
                }
                '[' => {
                    if let Some((close, total)) = masked_link(rest) {
                        flush(out, text_start, i);
                        out.push(Span::new(SpanKind::Marker, style, "["));
                        Inline::new(&rest[1..close]).run(style | Style::LINK, out, false);
                        out.push(Span::new(SpanKind::Link, Style::LINK, &rest[close..total]));
                        i += total;
                        text_start = i;
                        continue;
                    }
                }
                'h' | 'H' if is_boundary(prev_char(s, i)) => {
                    let n = link_len(rest);
                    if n > 0 {
                        flush(out, text_start, i);
                        out.push(Span::new(SpanKind::Link, style | Style::LINK, &rest[..n]));
                        i += n;
                        text_start = i;
                        continue;
                    }
                }
                '@' if is_boundary(prev_char(s, i)) => {
                    for word in ["@everyone", "@here"] {
                        if rest.starts_with(word) && is_boundary(first_char(&rest[word.len()..])) {
                            flush(out, text_start, i);
                            out.push(Span::new(SpanKind::Text, style | Style::MENTION, word));
                            i += word.len();
                            text_start = i;
                            continue 'outer;
                        }
                    }
                }
                _ => {}
            }
            for (delim, st) in DELIMS {
                if rest.starts_with(delim)
                    && can_open(s, i, delim)
                    && let Some(j) = find_closer(s, i + delim.len(), delim)
                {
                    flush(out, text_start, i);
                    out.push(Span::new(SpanKind::Marker, style, delim));
                    Inline::new(&s[i + delim.len()..j]).run(style | st, out, false);
                    out.push(Span::new(SpanKind::Marker, style, delim));
                    i = j + delim.len();
                    text_start = i;
                    continue 'outer;
                }
            }
            i += c.len_utf8();
        }
        flush(out, text_start, s.len());
        None
    }
}

fn can_open(s: &str, i: usize, delim: &str) -> bool {
    let next = first_char(&s[i + delim.len()..]);
    if next.is_none_or(char::is_whitespace) {
        return false;
    }
    if delim == "_" && !is_boundary(prev_char(s, i)) {
        return false;
    }
    true
}

/// Byte offset of the delimiter closing a span that starts at `from`.
fn find_closer(s: &str, from: usize, delim: &str) -> Option<usize> {
    let d = delim.len();
    let dc = first_char(delim)?;
    let mut j = from;
    while j < s.len() {
        let rest = &s[j..];
        let c = first_char(rest)?;
        match c {
            '\\' => {
                j += 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                continue;
            }
            '`' => {
                let n = run_len(rest, '`');
                j = find_backticks(s, j + n, n).map_or(j + n, |k| k + n);
                continue;
            }
            '<' => {
                if let Some((_, len)) = angle(rest) {
                    j += len;
                    continue;
                }
            }
            'h' | 'H' if is_boundary(prev_char(s, j)) => {
                let n = link_len(rest);
                if n > 0 {
                    j += n;
                    continue;
                }
            }
            _ => {}
        }
        if rest.starts_with(delim) && j > from {
            let prev_ok = prev_char(s, j).is_some_and(|p| !p.is_whitespace());
            let next_ok = delim != "_" || is_boundary(first_char(&rest[d..]));
            if prev_ok && next_ok {
                let mut k = j;
                if matches!(dc, '*' | '_') {
                    while s[k + d..].starts_with(dc) {
                        k += 1;
                    }
                }
                return Some(k);
            }
        }
        if d == 1 && matches!(c, '*' | '_') && rest[1..].starts_with(c) {
            // A nested `**…**` / `__…__`: skip it whole.
            let dd = &rest[..2];
            j = find_closer(s, j + 2, dd).map_or(j + 2, |k| k + 2);
            continue;
        }
        j += c.len_utf8();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const U: &str = "0190f1b2-3c4d-7e8f-9a0b-1c2d3e4f5a6b";

    fn spans(src: &str) -> Vec<(SpanKind, Style, String)> {
        Doc::parse(src)
            .lines
            .into_iter()
            .flat_map(|l| l.spans)
            .map(|s| (s.kind, s.style, s.src))
            .collect()
    }

    fn texts(src: &str, style: Style) -> Vec<String> {
        spans(src)
            .into_iter()
            .filter(|(k, s, _)| *k == SpanKind::Text && s.contains(style) && !style.is_empty())
            .map(|(_, _, t)| t)
            .collect()
    }

    fn kinds(src: &str) -> Vec<LineKind> {
        Doc::parse(src).lines.iter().map(|l| l.kind).collect()
    }

    fn roundtrip(src: &str) {
        assert_eq!(Doc::parse(src).to_markdown(), src, "round-trip of {src:?}");
    }

    #[test]
    fn bold_italic_underline_strike_spoiler() {
        assert_eq!(
            spans("**a**"),
            vec![
                (SpanKind::Marker, Style::NONE, "**".into()),
                (SpanKind::Text, Style::BOLD, "a".into()),
                (SpanKind::Marker, Style::NONE, "**".into()),
            ]
        );
        assert_eq!(texts("x *it* y", Style::ITALIC), vec!["it"]);
        assert_eq!(texts("x _it_ y", Style::ITALIC), vec!["it"]);
        assert_eq!(texts("__u__", Style::UNDERLINE), vec!["u"]);
        assert_eq!(texts("~~gone~~", Style::STRIKE), vec!["gone"]);
        assert_eq!(texts("||secret||", Style::SPOILER), vec!["secret"]);
    }

    #[test]
    fn nesting() {
        assert_eq!(
            texts("**bold *both* b**", Style::BOLD | Style::ITALIC),
            vec!["both"]
        );
        assert_eq!(texts("***x***", Style::BOLD | Style::ITALIC), vec!["x"]);
        assert_eq!(texts("*a **b** c*", Style::ITALIC), vec!["a ", "b", " c"]);
        assert_eq!(texts("*a **b** c*", Style::BOLD), vec!["b"]);
        assert_eq!(texts("||**x**||", Style::SPOILER | Style::BOLD), vec!["x"]);
    }

    #[test]
    fn non_formatting() {
        assert!(texts("snake_case_name", Style::ITALIC).is_empty());
        assert!(texts("2 * 3 * 4", Style::ITALIC).is_empty());
        assert!(texts("** not bold **", Style::BOLD).is_empty());
        assert!(texts("**", Style::BOLD).is_empty());
        assert!(texts("`*a*`", Style::ITALIC).is_empty());
        assert_eq!(texts("`*a*`", Style::CODE), vec!["*a*"]);
        assert!(texts(r"\*not\*", Style::ITALIC).is_empty());
        assert!(texts("see https://x.com/a_b_c ok", Style::ITALIC).is_empty());
        assert!(texts("_a https://x.com/b_c d", Style::ITALIC).is_empty());
    }

    #[test]
    fn code_spans() {
        assert_eq!(texts("a `b` c", Style::CODE), vec!["b"]);
        assert_eq!(texts("``a`b``", Style::CODE), vec!["a`b"]);
        assert_eq!(texts("```x```", Style::CODE), vec!["x"]);
        assert_eq!(kinds("```x```"), vec![LineKind::Plain]);
    }

    #[test]
    fn code_blocks() {
        let src = "```rust\nfn x() {}\n  let a = *b*;\n```\nafter **b**";
        assert_eq!(
            kinds(src),
            vec![
                LineKind::FenceOpen,
                LineKind::Code,
                LineKind::Code,
                LineKind::FenceClose,
                LineKind::Plain
            ]
        );
        assert_eq!(texts(src, Style::LANG), vec!["rust"]);
        assert!(texts(src, Style::ITALIC).is_empty());
        assert_eq!(texts(src, Style::BOLD), vec!["b"]);
        // Unclosed block runs to the end.
        assert_eq!(
            kinds("```\na\nb"),
            vec![LineKind::FenceOpen, LineKind::Code, LineKind::Code]
        );
        // Fence opened mid-line.
        assert_eq!(
            kinds("look ```\ncode\n```"),
            vec![LineKind::Plain, LineKind::Code, LineKind::FenceClose]
        );
    }

    #[test]
    fn block_prefixes() {
        assert_eq!(
            kinds("# h\n## h\n### h\n-# small\n- a\n* b\n  - c\n1. x\n12. y\nplain"),
            vec![
                LineKind::Heading(1),
                LineKind::Heading(2),
                LineKind::Heading(3),
                LineKind::Subtext,
                LineKind::Bullet,
                LineKind::Bullet,
                LineKind::Bullet,
                LineKind::Ordered,
                LineKind::Ordered,
                LineKind::Plain,
            ]
        );
        assert_eq!(kinds("#nope\n-nope\n1.nope"), vec![LineKind::Plain; 3]);
        let d = Doc::parse("> quoted\nnot\n>>> all\nof\nthis");
        let q: Vec<bool> = d.lines.iter().map(|l| l.quote).collect();
        assert_eq!(q, vec![true, false, true, true, true]);
        assert_eq!(Doc::parse("> # big").lines[0].kind, LineKind::Heading(1));
    }

    #[test]
    fn chips_and_links() {
        let src = format!("hi <@{U}> in <#{U}> as <@&{U}> :) <:party:{U}> <a:dance:{U}>");
        let chips: Vec<Chip> = Doc::parse(&src).chips().into_iter().map(|c| c.2).collect();
        assert_eq!(chips.len(), 5);
        assert!(matches!(chips[0], Chip::User(_)));
        assert!(matches!(chips[1], Chip::Channel(_)));
        assert!(matches!(chips[2], Chip::Role(_)));
        assert!(matches!(&chips[3], Chip::Emoji { name, animated: false, .. } if name == "party"));
        assert!(matches!(&chips[4], Chip::Emoji { name, animated: true, .. } if name == "dance"));
        for (s, e, c) in Doc::parse(&src).chips() {
            assert_eq!(&src[s..e], c.markdown());
        }
        assert!(Doc::parse("<@nope> <:x:1>").chips().is_empty());
        let links: Vec<String> =
            spans("go https://a.b/c?d=1. and <https://e.f> or [site](https://g.h)")
                .into_iter()
                .filter(|(k, _, _)| *k == SpanKind::Link)
                .map(|(_, _, s)| s)
                .collect();
        assert_eq!(
            links,
            vec!["https://a.b/c?d=1", "<https://e.f>", "](https://g.h)"]
        );
        assert_eq!(texts("[site](https://g.h)", Style::LINK), vec!["site"]);
        assert_eq!(
            texts("hey @everyone and @here!", Style::MENTION),
            vec!["@everyone", "@here"]
        );
        assert!(texts("mail@everyone.com", Style::MENTION).is_empty());
    }

    #[test]
    fn roundtrips() {
        for s in [
            "",
            "\n",
            "\n\n",
            "plain",
            "**a** *b* __c__ ~~d~~ ||e|| `f`",
            "***x*** **a* *b**",
            "```rust\nfn main() {}\n```",
            "```\nunclosed\n\n",
            "> q\n>>> rest\nmore",
            "- a\n  - b\n1. c\n# d\n-# e",
            "emoji 🦀 and ünïcödé ** ~~ || `",
            r"\*\_\~\`\\ \a",
            "<@x> <:a:b> <https://x> [a](b) [a](https://c)",
            "a\r\nb\tc",
        ] {
            roundtrip(s);
        }
        roundtrip(&format!("<@{U}><@&{U}><#{U}><a:ab:{U}>"));
    }

    #[test]
    fn fuzz_roundtrip_never_panics() {
        // Small deterministic LCG over markdown-relevant characters.
        let alphabet: Vec<char> = "ab *_~|`<>@#:&[]()\\\n-1.h t p s/é🦀".chars().collect();
        let mut seed: u64 = 0x5eed;
        for _ in 0..3000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let len = (seed >> 33) as usize % 40;
            let mut s = String::new();
            for _ in 0..len {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                s.push(alphabet[(seed >> 33) as usize % alphabet.len()]);
            }
            roundtrip(&s);
        }
    }

    #[test]
    fn style_classes() {
        assert_eq!(
            (Style::BOLD | Style::CODE).classes(),
            vec!["md-b", "md-code"]
        );
        assert!(Style::NONE.classes().is_empty());
        assert!(Doc::parse("").is_empty());
        assert!(!Doc::parse("a").is_empty());
    }
}
