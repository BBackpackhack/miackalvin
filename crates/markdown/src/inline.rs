//! Inline parsing.
//!
//! A single left-to-right scan. Atomic constructs (escapes, code spans,
//! `<…>` forms, links, bare URLs, mentions, emoji) are recognised where
//! they start. Emphasis uses *lazy* closers: an opener pairs with the first
//! later run that can close it, and the text in between is parsed
//! recursively. Closer candidates for each delimiter kind are precomputed
//! per (sub)string, so each lookup is a binary search and the whole parse is
//! O(n · depth).
//!
//! Delimiters:
//! - `*` runs: 1 = italic, 2 = bold, 3 = bold+italic (or split when the
//!   first closer found is a single/double run). Italic `*` must not be
//!   followed by whitespace when opening nor preceded by it when closing.
//! - `_` runs: 1 = italic, 2 = underline, 3 = both. Openers must not be
//!   preceded by an alphanumeric, closers not followed by one
//!   (`snake_case_names` stay plain).
//! - `~~` strike and `||` spoiler: runs of exactly two.
//! - `` ` `` / ``` `` ```: code spans closed by a run of the same length.

use crate::emoji;
use crate::{Inline, MAX_DEPTH, Options};
use miackalvin_proto::{ChannelId, EmojiId, RoleId, UserId};

const MAX_URL: usize = 2048;
const MAX_ANGLE: usize = 2100;

#[derive(Clone, Copy)]
pub struct Ctx {
    /// `[label](url)` recognised.
    pub links: bool,
    /// Bare URLs recognised (off inside link labels).
    pub autolinks: bool,
    pub depth: usize,
}

impl Ctx {
    pub fn top(opts: &Options) -> Self {
        Self {
            links: opts.allow_masked_links,
            autolinks: true,
            depth: 0,
        }
    }
    fn child(self) -> Self {
        Self {
            depth: self.depth + 1,
            ..self
        }
    }
    fn label(self) -> Self {
        Self {
            links: false,
            autolinks: false,
            depth: self.depth + 1,
        }
    }
}

/// A maximal run of one unescaped delimiter char.
#[derive(Clone, Copy, Debug)]
struct Run {
    start: usize,
    len: usize,
}

impl Run {
    fn end(&self) -> usize {
        self.start + self.len
    }
}

/// Closer candidate lists, each sorted by start.
#[derive(Default)]
struct Closers {
    star_it: Vec<Run>,
    star_bold: Vec<Run>,
    us_it: Vec<Run>,
    us_under: Vec<Run>,
    tilde: Vec<Run>,
    pipe: Vec<Run>,
    tick1: Vec<Run>,
    tick2: Vec<Run>,
}

fn next_after(list: &[Run], min_start: usize) -> Option<Run> {
    let i = list.partition_point(|r| r.start < min_start);
    list.get(i).copied()
}

struct Prep {
    escaped: Vec<bool>,
    /// For each byte that is part of a delimiter run: the run's (start, len).
    run_at: Vec<Option<(u32, u32)>>,
    closers: Closers,
    /// Matching `]` for each unescaped `[`.
    bracket: Vec<Option<usize>>,
    /// Next `>` at or after each position.
    next_gt: Vec<Option<usize>>,
}

fn is_alnum_at(s: &str, byte: usize, before: bool) -> bool {
    let c = if before {
        s[..byte].chars().next_back()
    } else {
        s[byte..].chars().next()
    };
    c.is_some_and(char::is_alphanumeric)
}

fn is_ws_at(s: &str, byte: usize, before: bool) -> bool {
    let c = if before {
        s[..byte].chars().next_back()
    } else {
        s[byte..].chars().next()
    };
    c.is_none_or(char::is_whitespace)
}

fn prepare(s: &str) -> Prep {
    let b = s.as_bytes();
    let n = b.len();
    let mut escaped = vec![false; n];
    let mut i = 0;
    while i < n {
        if b[i] == b'\\' && !escaped[i] && i + 1 < n && b[i + 1].is_ascii_punctuation() {
            escaped[i + 1] = true;
            i += 2;
        } else {
            i += 1;
        }
    }
    let mut run_at = vec![None; n];
    let mut closers = Closers::default();
    let mut stack: Vec<usize> = vec![];
    let mut bracket = vec![None; n];
    let mut i = 0;
    while i < n {
        let c = b[i];
        if escaped[i] {
            i += 1;
            continue;
        }
        match c {
            b'*' | b'_' | b'~' | b'|' | b'`' => {
                let mut j = i;
                while j < n && b[j] == c && !escaped[j] {
                    j += 1;
                }
                let run = Run {
                    start: i,
                    len: j - i,
                };
                for slot in &mut run_at[i..j] {
                    *slot = Some((i as u32, (j - i) as u32));
                }
                match c {
                    b'*' => {
                        if matches!(run.len, 1 | 3) && !is_ws_at(s, i, true) {
                            closers.star_it.push(run);
                        }
                        if matches!(run.len, 2 | 3) {
                            closers.star_bold.push(run);
                        }
                    }
                    b'_' => {
                        if !is_alnum_at(s, j, false) {
                            if matches!(run.len, 1 | 3) {
                                closers.us_it.push(run);
                            }
                            if matches!(run.len, 2 | 3) {
                                closers.us_under.push(run);
                            }
                        }
                    }
                    b'~' if run.len == 2 => closers.tilde.push(run),
                    b'|' if run.len == 2 => closers.pipe.push(run),
                    b'`' if run.len == 1 => closers.tick1.push(run),
                    b'`' if run.len == 2 => closers.tick2.push(run),
                    _ => {}
                }
                i = j;
                continue;
            }
            b'[' => stack.push(i),
            b']' => {
                if let Some(o) = stack.pop() {
                    bracket[o] = Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    let mut next_gt = vec![None; n + 1];
    for i in (0..n).rev() {
        next_gt[i] = if b[i] == b'>' {
            Some(i)
        } else {
            next_gt[i + 1]
        };
    }
    Prep {
        escaped,
        run_at,
        closers,
        bracket,
        next_gt,
    }
}

struct P<'a> {
    s: &'a str,
    ctx: Ctx,
    prep: Prep,
    out: Vec<Inline>,
    text: String,
}

pub fn parse_inline(s: &str, ctx: Ctx) -> Vec<Inline> {
    if s.is_empty() {
        return vec![];
    }
    let mut p = P {
        s,
        ctx,
        prep: prepare(s),
        out: vec![],
        text: String::new(),
    };
    p.run();
    p.flush();
    p.out
}

impl<'a> P<'a> {
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.out.push(Inline::Text(std::mem::take(&mut self.text)));
        }
    }

    fn push(&mut self, node: Inline) {
        self.flush();
        self.out.push(node);
    }

    fn sub(&self, a: usize, b: usize, ctx: Ctx) -> Vec<Inline> {
        parse_inline(&self.s[a..b], ctx)
    }

    fn can_nest(&self, levels: usize) -> bool {
        self.ctx.depth + levels <= MAX_DEPTH
    }

    fn run(&mut self) {
        let s = self.s;
        let b = s.as_bytes();
        let n = b.len();
        let mut i = 0;
        while i < n {
            let c = b[i];
            if self.prep.escaped[i] {
                // The backslash before it was skipped; emit the char itself.
                self.text.push(c as char);
                i += 1;
                continue;
            }
            let consumed = match c {
                b'\\' if i + 1 < n && self.prep.escaped[i + 1] => {
                    // Skip the backslash; the escaped char is emitted next.
                    Some(1)
                }
                b'\n' => {
                    self.push(Inline::LineBreak);
                    Some(1)
                }
                b'`' => self.code(i),
                b'*' => self.keycap(i).or_else(|| self.emphasis(i, b'*')),
                b'_' => self.emphasis(i, b'_'),
                b'~' => self.pair(i, b'~'),
                b'|' => self.pair(i, b'|'),
                b'<' => self.angle(i),
                b'[' if self.ctx.links && self.can_nest(1) => self.link(i),
                b'h' | b'H' if self.ctx.autolinks => self.autolink(i),
                b'@' => self.everyone(i),
                b':' => self.shortcode(i),
                b'#' | b'0'..=b'9' => self.keycap(i),
                _ if c >= 0x80 => self.unicode_emoji(i),
                _ => None,
            };
            match consumed {
                Some(k) => i += k,
                None => {
                    // Literal char (whole run for delimiters, so a failed
                    // opener isn't retried char by char).
                    let len = match self.prep.run_at[i] {
                        Some((st, ln)) if c != b'*' && c != b'_' => {
                            (st as usize + ln as usize).saturating_sub(i).max(1)
                        }
                        _ => s[i..].chars().next().map_or(1, char::len_utf8),
                    };
                    self.text.push_str(&s[i..i + len]);
                    i += len;
                }
            }
        }
    }

    fn keycap(&mut self, i: usize) -> Option<usize> {
        let len = emoji::emoji_len(&self.s[i..])?;
        let seq = &self.s[i..i + len];
        self.push(Inline::UnicodeEmoji(emoji::canonical(seq).to_string()));
        Some(len)
    }

    fn unicode_emoji(&mut self, i: usize) -> Option<usize> {
        let c = self.s[i..].chars().next()?;
        if !emoji::maybe_start(c) {
            return None;
        }
        self.keycap(i)
    }

    /// Remaining length of the delimiter run containing `i`, from `i`.
    fn run_from(&self, i: usize) -> usize {
        match self.prep.run_at[i] {
            Some((st, ln)) => st as usize + ln as usize - i,
            None => 0,
        }
    }

    fn code(&mut self, i: usize) -> Option<usize> {
        let r = self.run_from(i);
        let list = match r {
            1 => &self.prep.closers.tick1,
            2 => &self.prep.closers.tick2,
            _ => return None,
        };
        let close = next_after(list, i + r + 1)?;
        let code = self.s[i + r..close.start].to_string();
        self.push(Inline::Code(code));
        Some(close.end() - i)
    }

    /// `~~strike~~` / `||spoiler||`.
    fn pair(&mut self, i: usize, d: u8) -> Option<usize> {
        if self.run_from(i) != 2 || !self.can_nest(1) {
            return None;
        }
        let list = if d == b'~' {
            &self.prep.closers.tilde
        } else {
            &self.prep.closers.pipe
        };
        let close = next_after(list, i + 3)?;
        let inner = self.sub(i + 2, close.start, self.ctx.child());
        self.push(if d == b'~' {
            Inline::Strike(inner)
        } else {
            Inline::Spoiler(inner)
        });
        Some(close.end() - i)
    }

    fn emphasis(&mut self, i: usize, d: u8) -> Option<usize> {
        let (run_start, run_len) = self.prep.run_at[i].map(|(a, b)| (a as usize, b as usize))?;
        let r = run_start + run_len - i;
        if r > 3 {
            // Too long to open: emit the excess literally.
            self.text.push_str(&self.s[i..i + r - 3]);
            return Some(r - 3);
        }
        if !self.can_nest(1) {
            return None;
        }
        let star = d == b'*';
        if !star && is_alnum_at(self.s, run_start, true) {
            return None;
        }
        let (it_list, strong_list) = if star {
            (&self.prep.closers.star_it, &self.prep.closers.star_bold)
        } else {
            (&self.prep.closers.us_it, &self.prep.closers.us_under)
        };
        let strong = |v: Vec<Inline>| {
            if star {
                Inline::Bold(v)
            } else {
                Inline::Underline(v)
            }
        };
        let after = i + r;
        match r {
            1 => {
                if star && is_ws_at(self.s, after, false) {
                    return None;
                }
                let c = next_after(it_list, after + 1)?;
                let inner = self.sub(after, c.end() - 1, self.ctx.child());
                self.push(Inline::Italic(inner));
                Some(c.end() - i)
            }
            2 => {
                let c = next_after(strong_list, after + 1)?;
                let inner = self.sub(after, c.end() - 2, self.ctx.child());
                self.push(strong(inner));
                Some(c.end() - i)
            }
            _ => {
                let ci = next_after(it_list, after + 1);
                let cb = next_after(strong_list, after + 1);
                let first = match (ci, cb) {
                    (Some(a), Some(b)) => {
                        if a.start <= b.start {
                            a
                        } else {
                            b
                        }
                    }
                    (Some(a), None) => a,
                    (None, Some(b)) => b,
                    (None, None) => return None,
                };
                let in_it = ci.is_some_and(|a| a.start == first.start);
                let in_strong = cb.is_some_and(|b| b.start == first.start);
                if first.len == 3 && in_it && in_strong {
                    if !self.can_nest(2) {
                        return None;
                    }
                    let inner = self.sub(after, first.start, self.ctx.child().child());
                    self.push(strong(vec![Inline::Italic(inner)]));
                    return Some(first.end() - i);
                }
                if in_strong {
                    // The double run closes first → outer italic.
                    let c = next_after(it_list, first.end())?;
                    let inner = self.sub(i + 1, c.end() - 1, self.ctx.child());
                    self.push(Inline::Italic(inner));
                    Some(c.end() - i)
                } else {
                    // The single run closes first → outer bold/underline.
                    let c = next_after(strong_list, first.end())?;
                    let inner = self.sub(i + 2, c.end() - 2, self.ctx.child());
                    self.push(strong(inner));
                    Some(c.end() - i)
                }
            }
        }
    }

    fn link(&mut self, i: usize) -> Option<usize> {
        let close = self.prep.bracket[i]?;
        if close == i + 1 {
            return None;
        }
        let b = self.s.as_bytes();
        if b.get(close + 1) != Some(&b'(') {
            return None;
        }
        let url_start = close + 2;
        let mut depth = 0usize;
        let mut j = url_start;
        loop {
            let c = *b.get(j)?;
            if j - url_start > MAX_URL {
                return None;
            }
            match c {
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                c if c.is_ascii_whitespace() || c.is_ascii_control() || c == b'<' || c == b'>' => {
                    return None;
                }
                _ => {}
            }
            j += 1;
        }
        let url = &self.s[url_start..j];
        if !link_scheme_ok(url, true) {
            return None;
        }
        let label = self.sub(i + 1, close, self.ctx.label());
        let mut shown = String::new();
        crate::walk::inline_plain(&label, &mut shown);
        if label_misleads(&shown, url) {
            // `[paypal.com](https://evil.example)`: show where it really goes.
            self.push(Inline::AutoLink {
                url: url.to_string(),
                suppress_embed: false,
            });
            return Some(j + 1 - i);
        }
        self.push(Inline::Link {
            url: url.to_string(),
            label,
        });
        Some(j + 1 - i)
    }

    fn autolink(&mut self, i: usize) -> Option<usize> {
        let s = self.s;
        if is_alnum_at(s, i, true) {
            return None;
        }
        let rest = &s[i..];
        let scheme = if starts_with_ci(rest, "https://") {
            8
        } else if starts_with_ci(rest, "http://") {
            7
        } else {
            return None;
        };
        let mut end = 0;
        for (k, c) in rest.char_indices() {
            if c.is_whitespace()
                || c.is_control()
                || matches!(c, '<' | '>' | '"' | '`' | '\\')
                || k > MAX_URL
            {
                break;
            }
            end = k + c.len_utf8();
        }
        let len = trim_url(&rest[..end]);
        if len <= scheme {
            return None;
        }
        self.push(Inline::AutoLink {
            url: rest[..len].to_string(),
            suppress_embed: false,
        });
        Some(len)
    }

    fn everyone(&mut self, i: usize) -> Option<usize> {
        if is_alnum_at(self.s, i, true) {
            return None;
        }
        let rest = &self.s[i..];
        if rest.starts_with("@everyone") {
            self.push(Inline::Everyone);
            Some(9)
        } else if rest.starts_with("@here") {
            self.push(Inline::Here);
            Some(5)
        } else {
            None
        }
    }

    fn shortcode(&mut self, i: usize) -> Option<usize> {
        let rest = &self.s.as_bytes()[i + 1..];
        let end = rest
            .iter()
            .take(64)
            .position(|&c| !(c.is_ascii_alphanumeric() || matches!(c, b'_' | b'+' | b'-')))?;
        if end == 0 || rest[end] != b':' || self.prep.escaped[i + 1 + end] {
            return None;
        }
        let name = &self.s[i + 1..i + 1 + end];
        let e = emoji::from_shortcode(name)?;
        self.push(Inline::UnicodeEmoji(e.to_string()));
        Some(end + 2)
    }

    fn angle(&mut self, i: usize) -> Option<usize> {
        let gt = self.prep.next_gt[i]?;
        if gt - i > MAX_ANGLE {
            return None;
        }
        let inner = &self.s[i + 1..gt];
        let node = angle_node(inner)?;
        self.push(node);
        Some(gt + 1 - i)
    }
}

fn angle_node(inner: &str) -> Option<Inline> {
    if let Some(id) = inner.strip_prefix("@&") {
        return Some(Inline::RoleMention(RoleId(id.parse().ok()?)));
    }
    if let Some(id) = inner.strip_prefix('@') {
        let id = id.strip_prefix('!').unwrap_or(id);
        return Some(Inline::UserMention(UserId(id.parse().ok()?)));
    }
    if let Some(id) = inner.strip_prefix('#') {
        return Some(Inline::ChannelMention(ChannelId(id.parse().ok()?)));
    }
    if let Some(rest) = inner.strip_prefix("t:") {
        let (num, style) = match rest.split_once(':') {
            Some((n, st)) => {
                let mut cs = st.chars();
                let c = cs.next()?;
                if cs.next().is_some() || !"tTdDfFR".contains(c) {
                    return None;
                }
                (n, c)
            }
            None => (rest, 'f'),
        };
        let digits = num.strip_prefix('-').unwrap_or(num);
        if digits.is_empty() || digits.len() > 16 || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        return Some(Inline::Timestamp {
            unix: num.parse().ok()?,
            style,
        });
    }
    let (animated, rest) = if let Some(r) = inner.strip_prefix("a:") {
        (true, Some(r))
    } else {
        (false, inner.strip_prefix(':'))
    };
    if let Some(rest) = rest {
        let (name, id) = rest.split_once(':')?;
        if !valid_emoji_name(name) {
            return None;
        }
        return Some(Inline::CustomEmoji {
            id: EmojiId(id.parse().ok()?),
            name: name.to_string(),
            animated,
        });
    }
    if inner.len() <= MAX_URL && link_scheme_ok(inner, true) {
        return Some(Inline::AutoLink {
            url: inner.to_string(),
            suppress_embed: true,
        });
    }
    None
}

pub fn valid_emoji_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// `http(s)://host…` or (when `mailto`) `mailto:addr`, without whitespace
/// or control characters.
pub fn link_scheme_ok(url: &str, mailto: bool) -> bool {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) || url.contains(['<', '>']) {
        return false;
    }
    let rest = if starts_with_ci(url, "https://") {
        &url[8..]
    } else if starts_with_ci(url, "http://") || (mailto && starts_with_ci(url, "mailto:")) {
        &url[7..]
    } else {
        return false;
    };
    !rest.is_empty()
}

/// Does a masked link's visible label name a different site than its target?
/// Any word of the label that looks like a URL, a domain or an e-mail address
/// must have the target's host (ignoring `www.` and case); otherwise the link
/// is shown as its bare URL instead.
pub(crate) fn label_misleads(label: &str, url: &str) -> bool {
    let target = url_host(url);
    label
        .split(|c: char| c.is_whitespace())
        .filter_map(shown_host)
        .any(|shown| target.as_deref() != Some(shown.as_str()))
}

/// Host of an `http(s)` / `mailto` URL, lowercased, without `www.`.
fn url_host(url: &str) -> Option<String> {
    let lower = url.to_lowercase();
    let host = if let Some(rest) = lower.strip_prefix("mailto:") {
        let addr = rest.split(['?', '#']).next()?;
        addr.rsplit_once('@')?.1.to_string()
    } else {
        let rest = lower.split_once("://")?.1;
        let authority = rest.split(['/', '?', '#', '\\']).next()?;
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        strip_port(host_port).to_string()
    };
    Some(normalise_host(&host))
}

fn strip_port(host: &str) -> &str {
    if host.starts_with('[') {
        return host.split_inclusive(']').next().unwrap_or(host);
    }
    match host.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    }
}

fn normalise_host(host: &str) -> String {
    let h = host.trim_end_matches('.');
    h.strip_prefix("www.").unwrap_or(h).to_string()
}

/// The host a label word presents itself as, if it looks like a link target.
fn shown_host(word: &str) -> Option<String> {
    let w = word
        .trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '<' | '>' | '"' | '\'' | ',' | ';' | '!' | '?' | '[' | ']'
            )
        })
        .trim_end_matches(['.', ':']);
    if w.is_empty() {
        return None;
    }
    // IDNA treats these as dots too (`paypal。com`).
    let lower: String = w
        .to_lowercase()
        .chars()
        .map(|c| {
            if matches!(c, '。' | '．' | '｡') {
                '.'
            } else {
                c
            }
        })
        .collect();
    if lower.contains("://") || lower.starts_with("mailto:") {
        // Any scheme at all claims a destination.
        return Some(url_host(&lower).unwrap_or_default());
    }
    // `user@example.com` or `example.com/path`
    let rest = lower.rsplit_once('@').map_or(lower.as_str(), |(_, d)| d);
    let host = strip_port(rest.split(['/', '?', '#']).next().unwrap_or(rest));
    let host = host.trim_end_matches('.');
    let labels: Vec<&str> = host.split('.').collect();
    let tld = labels.last()?;
    // Unicode letters count: `pаypal.com` with a Cyrillic `а` is still a domain.
    let domain_like = labels.len() >= 2
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-'))
        && (2..=24).contains(&tld.chars().count())
        && tld.chars().all(char::is_alphabetic);
    domain_like.then(|| normalise_host(host))
}

/// Length of `url` after dropping trailing sentence punctuation, markdown
/// delimiters and unbalanced closing brackets.
fn trim_url(url: &str) -> usize {
    let opens = url.bytes().filter(|&c| c == b'(').count();
    let mut closes = url.bytes().filter(|&c| c == b')').count();
    let sq_open = url.bytes().filter(|&c| c == b'[').count();
    let mut sq_close = url.bytes().filter(|&c| c == b']').count();
    let mut end = url.len();
    while let Some(&c) = url.as_bytes()[..end].last() {
        let strip = match c {
            b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'"' | b'*' | b'_' | b'~' | b'|' => {
                true
            }
            b')' if closes > opens => {
                closes -= 1;
                true
            }
            b']' if sq_close > sq_open => {
                sq_close -= 1;
                true
            }
            _ => false,
        };
        if !strip {
            break;
        }
        end -= 1;
    }
    end
}
