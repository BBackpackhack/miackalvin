//! The header search language.
//!
//! `from:alice in:general has:image mentions:bob before:2026-03-01
//! after:2026-01-01 during:2026-02 pinned:true free text "exact phrase"`
//!
//! * [`parse`] / [`format`] convert between the box text and a
//!   [`ParsedQuery`] (round-trip stable).
//! * [`to_search_query`] resolves names to ids and dates to UTC instants,
//!   producing the wire [`SearchQuery`]; [`from_search_query`] goes back.
//! * [`token_at`] / [`apply_completion`] drive the autocomplete.
//! * [`highlight`] splits result text into matched / unmatched runs.

use chrono::{Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use miackalvin_proto::models::Timestamp;
use miackalvin_proto::rest::SearchQuery;
use miackalvin_proto::{ChannelId, UserId};

/// Results per page (the server caps at 25).
pub const PAGE_SIZE: u32 = 25;

/// `has:` values the server understands.
pub const HAS_VALUES: &[&str] = &["link", "image", "video", "file", "embed", "poll", "sticker"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilterKey {
    From,
    In,
    Has,
    Mentions,
    Before,
    After,
    During,
    Pinned,
}

impl FilterKey {
    pub const ALL: [FilterKey; 8] = [
        FilterKey::From,
        FilterKey::In,
        FilterKey::Has,
        FilterKey::Mentions,
        FilterKey::Before,
        FilterKey::After,
        FilterKey::During,
        FilterKey::Pinned,
    ];

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "from" => Self::From,
            "in" => Self::In,
            "has" => Self::Has,
            "mentions" => Self::Mentions,
            "before" => Self::Before,
            "after" => Self::After,
            "during" => Self::During,
            "pinned" => Self::Pinned,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::From => "from",
            Self::In => "in",
            Self::Has => "has",
            Self::Mentions => "mentions",
            Self::Before => "before",
            Self::After => "after",
            Self::During => "during",
            Self::Pinned => "pinned",
        }
    }

    /// Example shown in the autocomplete.
    pub fn hint(self) -> &'static str {
        match self {
            Self::From => "user",
            Self::In => "channel",
            Self::Has => "link, image, video, file, embed, poll or sticker",
            Self::Mentions => "user",
            Self::Before | Self::After | Self::During => "YYYY-MM-DD, YYYY-MM, today",
            Self::Pinned => "true or false",
        }
    }

    pub fn is_date(self) -> bool {
        matches!(self, Self::Before | Self::After | Self::During)
    }
}

/// One `key:value` filter as typed (names, not ids).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub key: FilterKey,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    /// Free-text tokens in order (quoted phrases keep their quotes).
    pub terms: Vec<String>,
    pub filters: Vec<Filter>,
}

impl ParsedQuery {
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.filters.iter().all(|f| f.value.is_empty())
    }

    /// The free text as sent to the server.
    pub fn text(&self) -> String {
        self.terms.join(" ")
    }

    pub fn remove_filter(&mut self, index: usize) {
        if index < self.filters.len() {
            self.filters.remove(index);
        }
    }
}

/// Split into whitespace-separated tokens, keeping `"quoted runs"` (also
/// after a `key:`) together. Returns `(start, end)` byte ranges.
fn tokens(input: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut start = None;
    let mut quoted = false;
    for (i, c) in input.char_indices() {
        if c == '"' {
            quoted = !quoted;
            if start.is_none() {
                start = Some(i);
            }
        } else if c.is_whitespace() && !quoted {
            if let Some(s) = start.take() {
                out.push((s, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push((s, input.len()));
    }
    out
}

fn unquote(v: &str) -> String {
    let t = v.strip_prefix('"').unwrap_or(v);
    t.strip_suffix('"').unwrap_or(t).to_string()
}

fn quote_if_needed(v: &str) -> String {
    if v.chars().any(char::is_whitespace) {
        format!("\"{v}\"")
    } else {
        v.to_string()
    }
}

fn split_filter(tok: &str) -> Option<(FilterKey, &str)> {
    let (k, v) = tok.split_once(':')?;
    Some((FilterKey::parse(k)?, v))
}

pub fn parse(input: &str) -> ParsedQuery {
    let mut q = ParsedQuery::default();
    for (s, e) in tokens(input) {
        let tok = &input[s..e];
        match split_filter(tok) {
            Some((key, v)) => q.filters.push(Filter {
                key,
                value: unquote(v),
            }),
            None => q.terms.push(tok.to_string()),
        }
    }
    q
}

/// Canonical text for a parsed query: filters first, then free text.
pub fn format(q: &ParsedQuery) -> String {
    let mut parts: Vec<String> = q
        .filters
        .iter()
        .map(|f| format!("{}:{}", f.key.as_str(), quote_if_needed(&f.value)))
        .collect();
    parts.extend(q.terms.iter().cloned());
    parts.join(" ")
}

// ── dates ──────────────────────────────────────────────────────────────────

/// A calendar span typed in a date filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateSpec {
    Day(NaiveDate),
    Month(i32, u32),
    Year(i32),
}

impl DateSpec {
    /// First day of the span.
    pub fn start(self) -> NaiveDate {
        match self {
            Self::Day(d) => d,
            Self::Month(y, m) => NaiveDate::from_ymd_opt(y, m, 1).unwrap_or_default(),
            Self::Year(y) => NaiveDate::from_ymd_opt(y, 1, 1).unwrap_or_default(),
        }
    }

    /// First day after the span.
    pub fn end_exclusive(self) -> NaiveDate {
        match self {
            Self::Day(d) => d.succ_opt().unwrap_or(d),
            Self::Month(y, m) => {
                let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
                NaiveDate::from_ymd_opt(ny, nm, 1).unwrap_or_default()
            }
            Self::Year(y) => NaiveDate::from_ymd_opt(y + 1, 1, 1).unwrap_or_default(),
        }
    }
}

/// `2026-03-02`, `2026-3-2`, `2026-03`, `2026`, `today`, `yesterday`.
pub fn parse_date(s: &str, today: NaiveDate) -> Option<DateSpec> {
    let s = s.trim().to_ascii_lowercase();
    match s.as_str() {
        "today" => return Some(DateSpec::Day(today)),
        "yesterday" => return today.pred_opt().map(DateSpec::Day),
        _ => {}
    }
    let parts: Vec<&str> = s.split('-').collect();
    let num = |p: &str| -> Option<u32> {
        (!p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    };
    match parts.as_slice() {
        [y] if y.len() == 4 => {
            let y = num(y)? as i32;
            NaiveDate::from_ymd_opt(y, 1, 1).map(|_| DateSpec::Year(y))
        }
        [y, m] if y.len() == 4 => {
            let (y, m) = (num(y)? as i32, num(m)?);
            NaiveDate::from_ymd_opt(y, m, 1).map(|_| DateSpec::Month(y, m))
        }
        [y, m, d] if y.len() == 4 => {
            NaiveDate::from_ymd_opt(num(y)? as i32, num(m)?, num(d)?).map(DateSpec::Day)
        }
        _ => None,
    }
}

/// Midnight of `d` in `tz`, as UTC.
fn midnight<T: TimeZone>(d: NaiveDate, tz: &T) -> Option<Timestamp> {
    tz.from_local_datetime(&d.and_time(NaiveTime::MIN))
        .earliest()
        .map(|t| t.with_timezone(&Utc))
}

/// The server treats `after` as exclusive (it adds a millisecond), so "after
/// the instant `t`" is sent as `t - 1ms`.
fn just_before(t: Timestamp) -> Timestamp {
    t - Duration::milliseconds(1)
}

// ── resolution ─────────────────────────────────────────────────────────────

/// Looks up typed names (usernames / channel names) in the guild.
pub trait Resolver {
    fn user(&self, name: &str) -> Option<UserId>;
    fn channel(&self, name: &str) -> Option<ChannelId>;
}

/// Turns ids back into names for [`from_search_query`].
pub trait Namer {
    fn user_name(&self, id: UserId) -> Option<String>;
    fn channel_name(&self, id: ChannelId) -> Option<String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryError {
    UnknownUser(String),
    UnknownChannel(String),
    BadDate(String),
    BadHas(String),
    BadBool(String),
    /// Only filters, all empty, and no text.
    Empty,
}

impl QueryError {
    pub fn message(&self) -> String {
        match self {
            Self::UnknownUser(n) => format!("No member called “{n}”"),
            Self::UnknownChannel(n) => format!("No channel called “{n}”"),
            Self::BadDate(d) => format!("“{d}” isn't a date (try YYYY-MM-DD)"),
            Self::BadHas(h) => format!("“{h}” isn't one of {}", HAS_VALUES.join(", ")),
            Self::BadBool(b) => format!("pinned: expects true or false, not “{b}”"),
            Self::Empty => "Type something to search for".into(),
        }
    }
}

fn strip_at(v: &str) -> &str {
    v.strip_prefix('@').unwrap_or(v)
}

fn strip_hash(v: &str) -> &str {
    v.strip_prefix('#').unwrap_or(v)
}

/// Build the wire query. Later filters of the same key win. `today` anchors
/// relative dates; `tz` is the viewer's time zone.
pub fn to_search_query<T: TimeZone>(
    q: &ParsedQuery,
    resolver: &impl Resolver,
    today: NaiveDate,
    tz: &T,
) -> Result<SearchQuery, Vec<QueryError>> {
    let mut out = SearchQuery::default();
    let mut errors = vec![];
    for f in &q.filters {
        let v = f.value.trim();
        if v.is_empty() {
            continue;
        }
        match f.key {
            FilterKey::From => match resolver.user(strip_at(v)) {
                Some(u) => out.author_id = Some(u),
                None => errors.push(QueryError::UnknownUser(strip_at(v).into())),
            },
            FilterKey::Mentions => match resolver.user(strip_at(v)) {
                Some(u) => out.mentions = Some(u),
                None => errors.push(QueryError::UnknownUser(strip_at(v).into())),
            },
            FilterKey::In => match resolver.channel(strip_hash(v)) {
                Some(c) => out.channel_id = Some(c),
                None => errors.push(QueryError::UnknownChannel(strip_hash(v).into())),
            },
            FilterKey::Has => {
                let h = v.to_ascii_lowercase();
                if HAS_VALUES.contains(&h.as_str()) {
                    out.has = Some(h);
                } else {
                    errors.push(QueryError::BadHas(v.into()));
                }
            }
            FilterKey::Pinned => match v.to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => out.pinned = Some(true),
                "false" | "no" | "0" => out.pinned = Some(false),
                _ => errors.push(QueryError::BadBool(v.into())),
            },
            FilterKey::Before | FilterKey::After | FilterKey::During => {
                let Some(spec) = parse_date(v, today) else {
                    errors.push(QueryError::BadDate(v.into()));
                    continue;
                };
                let start = midnight(spec.start(), tz);
                let end = midnight(spec.end_exclusive(), tz);
                match f.key {
                    FilterKey::Before => out.before = start,
                    FilterKey::After => out.after = end.map(just_before),
                    _ => {
                        out.after = start.map(just_before);
                        out.before = end;
                    }
                }
            }
        }
    }
    let text = q.text();
    if !text.trim().is_empty() {
        out.q = Some(text);
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let any = out.q.is_some()
        || out.author_id.is_some()
        || out.mentions.is_some()
        || out.channel_id.is_some()
        || out.has.is_some()
        || out.pinned.is_some()
        || out.before.is_some()
        || out.after.is_some();
    if !any {
        return Err(vec![QueryError::Empty]);
    }
    Ok(out)
}

fn local_date<T: TimeZone>(t: Timestamp, tz: &T) -> NaiveDate {
    t.with_timezone(tz).naive_local().date()
}

fn iso(d: NaiveDate) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
}

/// The inverse of [`to_search_query`] (ids → names, instants → dates).
/// Unknown ids are kept as their id string.
pub fn from_search_query<T: TimeZone>(q: &SearchQuery, namer: &impl Namer, tz: &T) -> ParsedQuery {
    let mut filters = vec![];
    let mut push = |key, value: String| filters.push(Filter { key, value });
    if let Some(u) = q.author_id {
        push(
            FilterKey::From,
            namer.user_name(u).unwrap_or_else(|| u.to_string()),
        );
    }
    if let Some(c) = q.channel_id {
        push(
            FilterKey::In,
            namer.channel_name(c).unwrap_or_else(|| c.to_string()),
        );
    }
    if let Some(h) = &q.has {
        push(FilterKey::Has, h.clone());
    }
    if let Some(u) = q.mentions {
        push(
            FilterKey::Mentions,
            namer.user_name(u).unwrap_or_else(|| u.to_string()),
        );
    }
    match (q.after, q.before) {
        (Some(a), Some(b)) => {
            let first = local_date(a + Duration::milliseconds(1), tz);
            let next = local_date(b, tz);
            if first.succ_opt() == Some(next) {
                push(FilterKey::During, iso(first));
            } else {
                push(FilterKey::Before, iso(next));
                push(FilterKey::After, iso(local_date(a, tz)));
            }
        }
        (None, Some(b)) => push(FilterKey::Before, iso(local_date(b, tz))),
        (Some(a), None) => push(FilterKey::After, iso(local_date(a, tz))),
        (None, None) => {}
    }
    if let Some(p) = q.pinned {
        push(FilterKey::Pinned, p.to_string());
    }
    let terms = q.q.as_deref().map(|t| parse(t).terms).unwrap_or_default();
    ParsedQuery { terms, filters }
}

// ── autocomplete ───────────────────────────────────────────────────────────

/// The token under the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// Byte range of the whole token in the input.
    pub start: usize,
    pub end: usize,
    /// `Some` when the token is `key:partial`.
    pub key: Option<FilterKey>,
    /// Text typed so far (key prefix, or the value after `key:`).
    pub partial: String,
}

/// The token containing byte offset `cursor` (an empty token between spaces
/// or at the end yields an empty partial).
pub fn token_at(input: &str, cursor: usize) -> Completion {
    let cursor = cursor.min(input.len());
    for (s, e) in tokens(input) {
        if s <= cursor && cursor <= e {
            let tok = &input[s..e];
            return match split_filter(tok) {
                Some((key, v)) => Completion {
                    start: s,
                    end: e,
                    key: Some(key),
                    partial: unquote(v),
                },
                None => Completion {
                    start: s,
                    end: e,
                    key: None,
                    partial: tok.to_string(),
                },
            };
        }
    }
    Completion {
        start: cursor,
        end: cursor,
        key: None,
        partial: String::new(),
    }
}

/// Filter keys matching a typed prefix (all of them for an empty prefix).
pub fn suggest_keys(partial: &str) -> Vec<FilterKey> {
    let p = partial.to_ascii_lowercase();
    FilterKey::ALL
        .into_iter()
        .filter(|k| k.as_str().starts_with(&p) && p != k.as_str())
        .collect()
}

/// Static value suggestions (`has:`, `pinned:` and dates).
pub fn suggest_values(key: FilterKey, partial: &str, today: NaiveDate) -> Vec<String> {
    let p = partial.to_ascii_lowercase();
    let list: Vec<String> = match key {
        FilterKey::Has => HAS_VALUES.iter().map(|s| s.to_string()).collect(),
        FilterKey::Pinned => vec!["true".into(), "false".into()],
        k if k.is_date() => {
            let mut v = vec!["today".to_string(), "yesterday".to_string(), iso(today)];
            if let Some(w) = today.checked_sub_signed(Duration::days(7)) {
                v.push(iso(w));
            }
            v.push(format!("{:04}-{:02}", today.year(), today.month()));
            v.push(format!("{:04}", today.year()));
            v
        }
        _ => vec![],
    };
    list.into_iter()
        .filter(|s| s.starts_with(&p) && *s != p)
        .collect()
}

/// Replace the completion's token. Keys become `key:` (caret right after the
/// colon); values become `key:value ` (with a trailing space). Returns the
/// new text and caret byte offset.
pub fn apply_completion(input: &str, c: &Completion, replacement: &str) -> (String, usize) {
    let (start, end) = (c.start.min(input.len()), c.end.min(input.len()));
    let mut out = String::with_capacity(input.len() + replacement.len() + 1);
    out.push_str(&input[..start]);
    out.push_str(replacement);
    let mut caret = out.len();
    let rest = &input[end..];
    if !replacement.ends_with(':') {
        if !rest.starts_with(' ') {
            out.push(' ');
        }
        caret += 1;
    }
    out.push_str(rest);
    let caret = caret.min(out.len());
    (out, caret)
}

/// `key:value` text for a filter value (quoted when it has spaces).
pub fn filter_text(key: FilterKey, value: &str) -> String {
    format!("{}:{}", key.as_str(), quote_if_needed(value))
}

// ── results ────────────────────────────────────────────────────────────────

/// Words to highlight: free-text terms without quotes, operators or
/// exclusions, lower-cased.
pub fn highlight_terms(q: &ParsedQuery) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for t in &q.terms {
        if t.starts_with('-') {
            continue;
        }
        for w in t.split(|c: char| !c.is_alphanumeric()) {
            let w = w.to_lowercase();
            if w.is_empty() || w == "or" {
                continue;
            }
            if !out.contains(&w) {
                out.push(w);
            }
        }
    }
    out
}

/// Split `text` into runs, `true` for whole words equal to one of `terms`
/// (case-insensitive). Concatenating the runs gives back `text`.
pub fn highlight(text: &str, terms: &[String]) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = vec![];
    let mut push = |s: &str, hit: bool| {
        if s.is_empty() {
            return;
        }
        match out.last_mut() {
            Some((last, h)) if *h == hit => last.push_str(s),
            _ => out.push((s.to_string(), hit)),
        }
    };
    let mut word_start: Option<usize> = None;
    let mut plain_start = 0;
    let flush_word =
        |s: usize, e: usize, plain_start: &mut usize, push: &mut dyn FnMut(&str, bool)| {
            let w = &text[s..e];
            if terms.iter().any(|t| t == &w.to_lowercase()) {
                push(&text[*plain_start..s], false);
                push(w, true);
                *plain_start = e;
            }
        };
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() {
            if word_start.is_none() {
                word_start = Some(i);
            }
        } else if let Some(s) = word_start.take() {
            flush_word(s, i, &mut plain_start, &mut push);
        }
    }
    if let Some(s) = word_start {
        flush_word(s, text.len(), &mut plain_start, &mut push);
    }
    push(&text[plain_start..], false);
    out
}

/// Group consecutive items by channel, keeping order.
pub fn group_by_channel<T>(
    items: Vec<T>,
    channel: impl Fn(&T) -> ChannelId,
) -> Vec<(ChannelId, Vec<T>)> {
    let mut out: Vec<(ChannelId, Vec<T>)> = vec![];
    for it in items {
        let c = channel(&it);
        match out.last_mut() {
            Some((last, v)) if *last == c => v.push(it),
            _ => out.push((c, vec![it])),
        }
    }
    out
}

/// Number of result pages.
pub fn page_count(total: u32, per_page: u32) -> u32 {
    if per_page == 0 {
        return 0;
    }
    total.div_ceil(per_page)
}

/// A `<…>` token in message source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MentionToken<'a> {
    User(&'a str),
    Role(&'a str),
    Channel(&'a str),
    /// Custom emoji name.
    Emoji(&'a str),
}

/// Replace `<@id>`, `<@!id>`, `<@&id>`, `<#id>` and `<:name:id>` tokens with
/// readable text for previews (`lookup` returns e.g. `@alice`; unknown
/// tokens are left as typed).
pub fn readable_tokens(text: &str, lookup: impl Fn(MentionToken<'_>) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find('>') else {
            out.push_str(tail);
            return out;
        };
        let inner = &tail[1..end];
        let token = if let Some(id) = inner.strip_prefix("@&") {
            Some(MentionToken::Role(id))
        } else if let Some(id) = inner.strip_prefix('@') {
            Some(MentionToken::User(id.trim_start_matches('!')))
        } else if let Some(id) = inner.strip_prefix('#') {
            Some(MentionToken::Channel(id))
        } else {
            inner
                .strip_prefix("a:")
                .or_else(|| inner.strip_prefix(':'))
                .and_then(|e| e.split_once(':'))
                .map(|(name, _)| MentionToken::Emoji(name))
        };
        let replaced = match token {
            Some(MentionToken::Emoji(name)) => Some(format!(":{name}:")),
            Some(t) => lookup(t),
            None => None,
        };
        match replaced {
            Some(r) => {
                out.push_str(&r);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('<');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    #[test]
    fn readable_mention_tokens() {
        let lookup = |t: MentionToken<'_>| match t {
            MentionToken::User("u1") => Some("@alice".to_string()),
            MentionToken::Role("r1") => Some("@mods".to_string()),
            MentionToken::Channel("c1") => Some("#general".to_string()),
            _ => None,
        };
        assert_eq!(
            readable_tokens(
                "hi <@u1> and <@!u1>, ask <@&r1> in <#c1> <:crab:e1> <a:party:e2>",
                lookup
            ),
            "hi @alice and @alice, ask @mods in #general :crab: :party:"
        );
        assert_eq!(
            readable_tokens("a < b > c <@zz> <unclosed", lookup),
            "a < b > c <@zz> <unclosed"
        );
        assert_eq!(readable_tokens("", lookup), "");
    }

    struct Guild {
        users: Vec<(&'static str, UserId)>,
        channels: Vec<(&'static str, ChannelId)>,
    }

    impl Resolver for Guild {
        fn user(&self, name: &str) -> Option<UserId> {
            self.users
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, id)| *id)
        }
        fn channel(&self, name: &str) -> Option<ChannelId> {
            self.channels
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, id)| *id)
        }
    }

    impl Namer for Guild {
        fn user_name(&self, id: UserId) -> Option<String> {
            self.users
                .iter()
                .find(|(_, u)| *u == id)
                .map(|(n, _)| n.to_string())
        }
        fn channel_name(&self, id: ChannelId) -> Option<String> {
            self.channels
                .iter()
                .find(|(_, c)| *c == id)
                .map(|(n, _)| n.to_string())
        }
    }

    fn guild() -> Guild {
        Guild {
            users: vec![("alice", UserId::new()), ("bob", UserId::new())],
            channels: vec![
                ("general", ChannelId::new()),
                ("off topic", ChannelId::new()),
            ],
        }
    }

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    #[test]
    fn parses_filters_and_terms() {
        let q = parse(r#"hello from:alice in:"off topic" has:image "exact phrase" pinned:true"#);
        assert_eq!(q.terms, vec!["hello", "\"exact phrase\""]);
        assert_eq!(
            q.filters,
            vec![
                Filter {
                    key: FilterKey::From,
                    value: "alice".into()
                },
                Filter {
                    key: FilterKey::In,
                    value: "off topic".into()
                },
                Filter {
                    key: FilterKey::Has,
                    value: "image".into()
                },
                Filter {
                    key: FilterKey::Pinned,
                    value: "true".into()
                },
            ]
        );
        // unknown keys and urls are plain text
        let q = parse("https://example.com foo:bar");
        assert_eq!(q.terms, vec!["https://example.com", "foo:bar"]);
        assert!(q.filters.is_empty());
        assert!(parse("   ").is_empty());
        assert!(parse("from:").is_empty());
    }

    #[test]
    fn format_round_trips() {
        for input in [
            "from:alice hello",
            r#"in:"off topic" has:link "two words" rust"#,
            "during:2026-02 pinned:false",
            "",
        ] {
            let p = parse(input);
            assert_eq!(parse(&format(&p)), p, "{input}");
        }
        assert_eq!(format(&parse("rust from:alice")), "from:alice rust");
    }

    #[test]
    fn dates() {
        let today = day(2026, 11, 30);
        assert_eq!(
            parse_date("2026-03-02", today),
            Some(DateSpec::Day(day(2026, 3, 2)))
        );
        assert_eq!(
            parse_date("2026-3-2", today),
            Some(DateSpec::Day(day(2026, 3, 2)))
        );
        assert_eq!(parse_date("2026-02", today), Some(DateSpec::Month(2026, 2)));
        assert_eq!(parse_date("2025", today), Some(DateSpec::Year(2025)));
        assert_eq!(parse_date("Today", today), Some(DateSpec::Day(today)));
        assert_eq!(
            parse_date("yesterday", today),
            Some(DateSpec::Day(day(2026, 11, 29)))
        );
        for bad in [
            "2026-02-30",
            "2026-13",
            "26-01-01",
            "soon",
            "",
            "2026-01-01-01",
            "+2026",
        ] {
            assert_eq!(parse_date(bad, today), None, "{bad}");
        }
        assert_eq!(DateSpec::Month(2026, 12).end_exclusive(), day(2027, 1, 1));
        assert_eq!(DateSpec::Month(2024, 2).end_exclusive(), day(2024, 3, 1));
        assert_eq!(DateSpec::Year(2026).start(), day(2026, 1, 1));
        assert_eq!(
            DateSpec::Day(day(2026, 12, 31)).end_exclusive(),
            day(2027, 1, 1)
        );
    }

    #[test]
    fn resolves_to_search_query() {
        let g = guild();
        let today = day(2026, 11, 30);
        let q = to_search_query(
            &parse(r##"from:@Alice in:"#off topic" has:FILE mentions:bob pinned:yes hello world"##),
            &g,
            today,
            &utc(),
        )
        .unwrap();
        assert_eq!(q.author_id, Some(g.users[0].1));
        assert_eq!(q.mentions, Some(g.users[1].1));
        assert_eq!(q.channel_id, Some(g.channels[1].1));
        assert_eq!(q.has.as_deref(), Some("file"));
        assert_eq!(q.pinned, Some(true));
        assert_eq!(q.q.as_deref(), Some("hello world"));
        assert_eq!(q.before, None);
    }

    #[test]
    fn date_filters_respect_time_zone() {
        let g = guild();
        let today = day(2026, 11, 30);
        let plus2 = FixedOffset::east_opt(2 * 3600).unwrap();
        let q = to_search_query(&parse("before:2026-03-02"), &g, today, &plus2).unwrap();
        // local midnight at UTC+2 is 22:00 the previous day in UTC
        assert_eq!(q.before.unwrap().to_rfc3339(), "2026-03-01T22:00:00+00:00");
        let q = to_search_query(&parse("after:2026-03-02"), &g, today, &utc()).unwrap();
        // the server adds 1ms: "after the 2nd" means from midnight of the 3rd
        assert_eq!(
            (q.after.unwrap() + Duration::milliseconds(1)).to_rfc3339(),
            "2026-03-03T00:00:00+00:00"
        );
        let q = to_search_query(&parse("during:2026-02"), &g, today, &utc()).unwrap();
        assert_eq!(
            (q.after.unwrap() + Duration::milliseconds(1)).to_rfc3339(),
            "2026-02-01T00:00:00+00:00"
        );
        assert_eq!(q.before.unwrap().to_rfc3339(), "2026-03-01T00:00:00+00:00");
    }

    #[test]
    fn reports_errors() {
        let g = guild();
        let today = day(2026, 11, 30);
        let e = to_search_query(
            &parse("from:carol in:nope has:gif before:soon pinned:maybe"),
            &g,
            today,
            &utc(),
        )
        .unwrap_err();
        assert_eq!(
            e,
            vec![
                QueryError::UnknownUser("carol".into()),
                QueryError::UnknownChannel("nope".into()),
                QueryError::BadHas("gif".into()),
                QueryError::BadDate("soon".into()),
                QueryError::BadBool("maybe".into()),
            ]
        );
        assert!(e.iter().all(|e| !e.message().is_empty()));
        assert_eq!(
            to_search_query(&parse("from: "), &g, today, &utc()).unwrap_err(),
            vec![QueryError::Empty]
        );
    }

    #[test]
    fn search_query_round_trips() {
        let g = guild();
        let today = day(2026, 11, 30);
        let tz = FixedOffset::west_opt(5 * 3600).unwrap();
        for input in [
            "from:alice in:general has:link rust",
            r#"in:"off topic" mentions:bob pinned:true"#,
            "during:2026-03-02 hello",
            "before:2026-04-01 after:2026-01-15",
            "after:2026-01-15",
        ] {
            let p = parse(input);
            let wire = to_search_query(&p, &g, today, &tz).unwrap();
            let back = from_search_query(&wire, &g, &tz);
            assert_eq!(format(&back), format(&p), "{input}");
        }
    }

    #[test]
    fn autocomplete_tokens() {
        let s = "hello fr";
        let c = token_at(s, s.len());
        assert_eq!(c.key, None);
        assert_eq!(c.partial, "fr");
        assert_eq!(suggest_keys(&c.partial), vec![FilterKey::From]);
        let (text, caret) = apply_completion(s, &c, "from:");
        assert_eq!(text, "hello from:");
        assert_eq!(caret, text.len());

        let s = "from:al rust";
        let c = token_at(s, 7);
        assert_eq!(c.key, Some(FilterKey::From));
        assert_eq!(c.partial, "al");
        let (text, caret) = apply_completion(s, &c, "from:alice");
        assert_eq!(text, "from:alice rust");
        assert_eq!(&text[..caret], "from:alice ");

        let c = token_at("rust ", 5);
        assert_eq!((c.start, c.end, c.partial.as_str()), (5, 5, ""));
        assert_eq!(suggest_keys("").len(), FilterKey::ALL.len());
        assert!(suggest_keys("from").is_empty());

        let today = day(2026, 11, 30);
        assert_eq!(suggest_values(FilterKey::Has, "i", today), vec!["image"]);
        assert_eq!(
            suggest_values(FilterKey::Pinned, "", today),
            vec!["true", "false"]
        );
        assert!(
            suggest_values(FilterKey::Before, "2026-11", today).contains(&"2026-11-30".to_string())
        );
        assert!(suggest_values(FilterKey::From, "", today).is_empty());
        assert_eq!(filter_text(FilterKey::In, "off topic"), "in:\"off topic\"");
    }

    #[test]
    fn highlights_whole_words() {
        let terms = highlight_terms(&parse(r#"Rust "async await" -java or from:alice"#));
        assert_eq!(terms, vec!["rust", "async", "await"]);
        let runs = highlight("I love rust, RUST and rusty async!", &terms);
        assert_eq!(
            runs,
            vec![
                ("I love ".to_string(), false),
                ("rust".to_string(), true),
                (", ".to_string(), false),
                ("RUST".to_string(), true),
                (" and rusty ".to_string(), false),
                ("async".to_string(), true),
                ("!".to_string(), false),
            ]
        );
        let s = "héllo wörld";
        let joined: String = highlight(s, &["wörld".into()])
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        assert_eq!(joined, s);
        assert_eq!(highlight("", &terms), vec![]);
        assert_eq!(
            highlight("nothing here", &[]),
            vec![("nothing here".to_string(), false)]
        );
    }

    #[test]
    fn grouping_and_pages() {
        let (a, b) = (ChannelId::new(), ChannelId::new());
        let groups = group_by_channel(vec![(a, 1), (a, 2), (b, 3), (a, 4)], |x| x.0);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].1.len(), 2);
        assert_eq!(groups[2].0, a);
        assert_eq!(page_count(0, 25), 0);
        assert_eq!(page_count(25, 25), 1);
        assert_eq!(page_count(26, 25), 2);
        assert_eq!(page_count(10, 0), 0);
    }
}
