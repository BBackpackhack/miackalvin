//! AutoMod: rule CRUD and message enforcement.
//!
//! Rules are compiled once per guild and cached ([`invalidate`] on change).
//! Regexes use the linear-time `regex` engine with explicit compiled-size
//! limits, so hostile patterns can neither backtrack nor blow up memory.
//! Members with `MANAGE_GUILD` / `ADMINISTRATOR` (and exempt roles/channels)
//! are never checked; private channels and E2EE content are out of scope.

use super::{Json, Path, no_content};
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::perms::ChannelAccess;
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch};
use dashmap::DashMap;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use regex::{Regex, RegexBuilder};
use sqlx::Row;
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

const REGEX_SIZE_LIMIT: usize = 1 << 20;
const KEYWORD_SIZE_LIMIT: usize = 8 << 20;
const KEYWORD_MAX_LEN: usize = 60;
const MAX_ACTIONS: usize = 5;
const DEFAULT_BLOCK_MESSAGE: &str = "Your message was blocked by this server's AutoMod rules.";

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::GUILD_AUTOMOD, get(list_rules).post(create_rule))
        .route(
            r::GUILD_AUTOMOD_RULE,
            patch(update_rule).delete(delete_rule),
        )
}

// ─── compiled rules ───────────────────────────────────────────────────────

enum Matcher {
    Keyword {
        re: Option<Regex>,
        allow: HashSet<String>,
    },
    Regex(Vec<Regex>),
    MentionSpam(u32),
    Links(Vec<String>),
    Flood {
        max: u32,
        window: Duration,
    },
}

struct Compiled {
    rule: AutomodRule,
    matcher: Matcher,
}

static CACHE: LazyLock<DashMap<GuildId, Arc<Vec<Compiled>>>> = LazyLock::new(DashMap::new);
/// Recent message times per (guild, user) for flood rules.
static FLOOD: LazyLock<DashMap<(GuildId, UserId), VecDeque<Instant>>> = LazyLock::new(DashMap::new);
const FLOOD_HISTORY: usize = 256;

/// Drop the cached rules of a guild (after any rule change).
pub fn invalidate(g: GuildId) {
    CACHE.remove(&g);
}

fn build_regex(p: &str, limit: usize) -> Result<Regex, regex::Error> {
    RegexBuilder::new(p)
        .case_insensitive(true)
        .size_limit(limit)
        .dfa_size_limit(limit)
        .build()
}

/// One keyword → regex fragment. `*` at either end is a wildcard; otherwise
/// the keyword must match whole words.
fn keyword_fragment(k: &str) -> Option<String> {
    let k = k.trim().to_lowercase();
    let lead = k.starts_with('*');
    let trail = k.ends_with('*');
    let core = k.trim_matches('*');
    if core.is_empty() {
        return None;
    }
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let pre = if lead {
        r"\w*"
    } else if is_word(core.chars().next()) {
        r"\b"
    } else {
        ""
    };
    let post = if trail {
        r"\w*"
    } else if is_word(core.chars().last()) {
        r"\b"
    } else {
        ""
    };
    Some(format!("{pre}{}{post}", regex::escape(core)))
}

fn compile_keywords(keywords: &[String]) -> Result<Option<Regex>, regex::Error> {
    let frags: Vec<String> = keywords
        .iter()
        .filter_map(|k| keyword_fragment(k))
        .collect();
    if frags.is_empty() {
        return Ok(None);
    }
    build_regex(&format!("(?:{})", frags.join("|")), KEYWORD_SIZE_LIMIT).map(Some)
}

fn compile(rule: AutomodRule) -> Result<Compiled, String> {
    let matcher = match &rule.trigger {
        AutomodTrigger::Keyword { keywords, allow } => Matcher::Keyword {
            re: compile_keywords(keywords).map_err(|e| e.to_string())?,
            allow: allow.iter().map(|a| a.trim().to_lowercase()).collect(),
        },
        AutomodTrigger::Regex { patterns } => Matcher::Regex(
            patterns
                .iter()
                .map(|p| build_regex(p, REGEX_SIZE_LIMIT).map_err(|e| e.to_string()))
                .collect::<Result<_, _>>()?,
        ),
        AutomodTrigger::MentionSpam { max_mentions } => Matcher::MentionSpam(*max_mentions),
        AutomodTrigger::Links { allowed_domains } => Matcher::Links(
            allowed_domains
                .iter()
                .map(|d| {
                    d.trim()
                        .trim_start_matches("*.")
                        .trim_end_matches('.')
                        .to_lowercase()
                })
                .filter(|d| !d.is_empty())
                .collect(),
        ),
        AutomodTrigger::Flood {
            max_messages,
            window_secs,
        } => Matcher::Flood {
            max: *max_messages,
            window: Duration::from_secs(*window_secs as u64),
        },
    };
    Ok(Compiled { rule, matcher })
}

static MENTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<@&?[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}>|@everyone|@here")
        .unwrap_or_else(|_| Regex::new("$^").unwrap_or_else(|_| unreachable!()))
});

static LINK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:https?|ftp)://([^\s/?#<>"'`]+)"#)
        .unwrap_or_else(|_| Regex::new("$^").unwrap_or_else(|_| unreachable!()))
});

fn count_mentions(content: &str) -> u32 {
    MENTION_RE.find_iter(content).count() as u32
}

/// Hosts of all links in `content` (userinfo and port stripped, lowercase).
fn link_hosts(content: &str) -> Vec<String> {
    LINK_RE
        .captures_iter(content)
        .filter_map(|c| c.get(1))
        .map(|m| {
            let auth = m.as_str();
            let host = auth.rsplit('@').next().unwrap_or(auth);
            let host = if host.starts_with('[') {
                host.split(']')
                    .next()
                    .unwrap_or(host)
                    .trim_start_matches('[')
            } else {
                host.split(':').next().unwrap_or(host)
            };
            host.trim_end_matches('.').to_lowercase()
        })
        .collect()
}

fn domain_allowed(host: &str, allowed: &[String]) -> bool {
    allowed
        .iter()
        .any(|d| host == d || host.ends_with(&format!(".{d}")))
}

/// Record a message for flood tracking; returns how many messages fall in `window`.
fn flood_count(key: (GuildId, UserId), window: Duration, record: bool) -> u32 {
    let now = Instant::now();
    let mut q = FLOOD.entry(key).or_default();
    if record {
        q.push_back(now);
        while q.len() > FLOOD_HISTORY {
            q.pop_front();
        }
    }
    q.iter()
        .filter(|t| now.duration_since(**t) <= window)
        .count() as u32
}

fn prune_flood() {
    if FLOOD.len() > 10_000 {
        let now = Instant::now();
        FLOOD.retain(|_, q| {
            q.back()
                .is_some_and(|t| now.duration_since(*t) < Duration::from_secs(3600))
        });
    }
}

/// What the rule matched, if anything (description for alerts/audit).
fn evaluate(c: &Compiled, content: &str, flood_n: u32) -> Option<String> {
    match &c.matcher {
        Matcher::Keyword { re, allow } => {
            let re = re.as_ref()?;
            re.find_iter(content)
                .map(|m| m.as_str().to_lowercase())
                .find(|m| !allow.contains(m))
        }
        Matcher::Regex(res) => res
            .iter()
            .find_map(|re| re.find(content).map(|m| m.as_str().to_string())),
        Matcher::MentionSpam(max) => {
            let n = count_mentions(content);
            (n > *max).then(|| format!("{n} mentions"))
        }
        Matcher::Links(allowed) => link_hosts(content)
            .into_iter()
            .find(|h| !domain_allowed(h, allowed)),
        Matcher::Flood { max, .. } => (flood_n > *max).then(|| format!("{flood_n} messages")),
    }
}

// ─── storage ──────────────────────────────────────────────────────────────

fn rule_from_row(r: &sqlx::postgres::PgRow) -> sqlx::Result<Option<AutomodRule>> {
    let trigger = serde_json::from_value(r.try_get("trigger")?).ok();
    let actions = serde_json::from_value(r.try_get("actions")?).ok();
    let (Some(trigger), Some(actions)) = (trigger, actions) else {
        return Ok(None);
    };
    let er: Vec<uuid::Uuid> = r.try_get("exempt_roles")?;
    let ec: Vec<uuid::Uuid> = r.try_get("exempt_channels")?;
    Ok(Some(AutomodRule {
        id: AutomodRuleId(r.try_get("id")?),
        guild_id: GuildId(r.try_get("guild_id")?),
        name: r.try_get("name")?,
        enabled: r.try_get("enabled")?,
        trigger,
        actions,
        exempt_roles: er.into_iter().map(RoleId).collect(),
        exempt_channels: ec.into_iter().map(ChannelId).collect(),
    }))
}

pub async fn load_rules(db: &sqlx::PgPool, g: GuildId) -> sqlx::Result<Vec<AutomodRule>> {
    let rows = sqlx::query(
        "SELECT id, guild_id, name, enabled, trigger, actions, exempt_roles, exempt_channels
         FROM automod_rules WHERE guild_id = $1 ORDER BY id",
    )
    .bind(g.0)
    .fetch_all(db)
    .await?;
    let mut out = vec![];
    for r in &rows {
        if let Some(rule) = rule_from_row(r)? {
            out.push(rule);
        }
    }
    Ok(out)
}

async fn compiled_rules(state: &AppState, g: GuildId) -> ApiResult<Arc<Vec<Compiled>>> {
    if let Some(c) = CACHE.get(&g) {
        return Ok(c.clone());
    }
    let rules = load_rules(&state.db, g).await?;
    let compiled: Vec<Compiled> = rules
        .into_iter()
        .filter(|r| r.enabled)
        .filter_map(|r| match compile(r) {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::warn!(guild = %g, error = %e, "skipping uncompilable automod rule");
                None
            }
        })
        .collect();
    let arc = Arc::new(compiled);
    CACHE.insert(g, arc.clone());
    Ok(arc)
}

// ─── enforcement ──────────────────────────────────────────────────────────

/// Called by message create/edit before persisting. Returns `AutomodBlocked`
/// to reject; may also apply side effects (alerts, timeouts).
pub async fn check_message(
    state: &AppState,
    access: &ChannelAccess,
    author: UserId,
    content: &str,
) -> ApiResult<()> {
    let Some(g) = access.guild_id else {
        return Ok(());
    };
    if access.kind.is_private() || access.e2ee {
        return Ok(());
    }
    let rules = compiled_rules(state, g).await?;
    if rules.is_empty() {
        return Ok(());
    }
    let guild_access = state.perms.guild(author, g).await?;
    if guild_access
        .perms
        .intersects(Permissions::MANAGE_GUILD | Permissions::ADMINISTRATOR)
    {
        return Ok(());
    }
    let has_flood = rules
        .iter()
        .any(|c| matches!(c.matcher, Matcher::Flood { .. }));
    let mut recorded = false;
    let mut blocked: Option<String> = None;
    for c in rules.iter() {
        let rule = &c.rule;
        if rule
            .exempt_channels
            .iter()
            .any(|ch| *ch == access.channel_id || Some(*ch) == access.parent_id)
        {
            continue;
        }
        if rule
            .exempt_roles
            .iter()
            .any(|r| guild_access.member.roles.contains(r))
        {
            continue;
        }
        let flood_n = match c.matcher {
            Matcher::Flood { window, .. } => {
                let n = flood_count((g, author), window, has_flood && !recorded);
                recorded = true;
                n
            }
            _ => 0,
        };
        let Some(hit) = evaluate(c, content, flood_n) else {
            continue;
        };
        let blocks = rule
            .actions
            .iter()
            .any(|a| matches!(a, AutomodAction::Block { .. }));
        for action in &rule.actions {
            match action {
                AutomodAction::Block { custom_message } => {
                    if blocked.is_none() {
                        blocked = Some(
                            custom_message
                                .clone()
                                .filter(|m| !m.trim().is_empty())
                                .unwrap_or_else(|| DEFAULT_BLOCK_MESSAGE.into()),
                        );
                    }
                }
                AutomodAction::Alert { channel_id } => {
                    send_alert(
                        state,
                        g,
                        *channel_id,
                        access.channel_id,
                        author,
                        rule,
                        &hit,
                        content,
                        blocks,
                    )
                    .await;
                }
                AutomodAction::Timeout { duration_secs } => {
                    apply_timeout(state, g, author, *duration_secs, rule).await;
                }
            }
        }
        if blocks {
            let _ = db::audit(
                &state.db,
                g,
                None,
                AuditAction::AutomodBlock,
                Some(author.to_string()),
                serde_json::json!({
                    "rule_id": rule.id, "rule_name": rule.name,
                    "channel_id": access.channel_id, "matched": hit.chars().take(100).collect::<String>(),
                }),
                None,
            )
            .await;
        }
    }
    // Recorded messages still count towards flood windows even when blocked.
    if has_flood && !recorded {
        flood_count((g, author), Duration::ZERO, true);
    }
    prune_flood();
    match blocked {
        Some(msg) => Err(ApiError::new(ErrorCode::AutomodBlocked, msg)),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_alert(
    state: &AppState,
    g: GuildId,
    alert_channel: ChannelId,
    channel: ChannelId,
    author: UserId,
    rule: &AutomodRule,
    hit: &str,
    content: &str,
    blocked: bool,
) {
    let embed = Embed {
        kind: EmbedKind::Rich,
        title: Some(
            format!("AutoMod: {}", rule.name)
                .chars()
                .take(256)
                .collect(),
        ),
        description: Some(content.chars().take(1000).collect()),
        color: Some(Color(0xE7_4C_3C)),
        fields: vec![
            EmbedField {
                name: "User".into(),
                value: format!("<@{author}>"),
                inline: true,
            },
            EmbedField {
                name: "Channel".into(),
                value: format!("<#{channel}>"),
                inline: true,
            },
            EmbedField {
                name: "Matched".into(),
                value: hit.chars().take(100).collect(),
                inline: true,
            },
            EmbedField {
                name: "Action".into(),
                value: if blocked { "blocked" } else { "flagged" }.into(),
                inline: true,
            },
        ],
        footer: Some("AutoMod".into()),
        timestamp: Some(chrono::Utc::now()),
        ..Default::default()
    };
    let r = crate::api::messages::insert_message(
        state,
        crate::api::messages::NewMessage {
            channel_id: alert_channel,
            guild_id: Some(g),
            author_id: author,
            kind: MessageKind::Default,
            flags: MessageFlags::SUPPRESS_NOTIFY | MessageFlags::SUPPRESS_EMBEDS,
            embeds: vec![embed],
            ..Default::default()
        },
    )
    .await;
    if let Err(e) = r {
        tracing::warn!(guild = %g, error = %e, "automod alert failed");
    }
}

async fn apply_timeout(state: &AppState, g: GuildId, user: UserId, secs: u32, rule: &AutomodRule) {
    let secs = (secs as u64).min(limits::TIMEOUT_MAX_SECS) as f64;
    let r = sqlx::query(
        "UPDATE members SET timeout_until = GREATEST(COALESCE(timeout_until, now()), now() + make_interval(secs => $3))
         WHERE guild_id = $1 AND user_id = $2 AND user_id <> (SELECT owner_id FROM guilds WHERE id = $1)",
    )
    .bind(g.0)
    .bind(user.0)
    .bind(secs)
    .execute(&state.db)
    .await;
    if !matches!(r, Ok(ref x) if x.rows_affected() > 0) {
        return;
    }
    state.perms.invalidate_member(g, user);
    let _ = db::audit(
        &state.db,
        g,
        None,
        AuditAction::MemberTimeout,
        Some(user.to_string()),
        serde_json::json!({ "duration_secs": secs, "automod_rule": rule.id }),
        Some(format!("AutoMod: {}", rule.name)),
    )
    .await;
    if let Ok(Some(m)) = db::load_member(&state.db, g, user).await {
        state
            .dispatch(Target::Guild(g), Event::MemberUpdate(m))
            .await;
    }
}

// ─── CRUD ─────────────────────────────────────────────────────────────────

async fn validate_rule(state: &AppState, g: GuildId, req: &CreateAutomodRule) -> ApiResult<()> {
    let mut v = Validator::new();
    v.check("name", validate::display_text(&req.name, 1, 100));
    match &req.trigger {
        AutomodTrigger::Keyword { keywords, allow } => {
            if keywords.is_empty() || keywords.len() > limits::AUTOMOD_KEYWORDS_MAX {
                v.fail("trigger.keywords", "1-1000 keywords");
            }
            if allow.len() > limits::AUTOMOD_KEYWORDS_MAX {
                v.fail("trigger.allow", "too many allowed words");
            }
            for k in keywords.iter().chain(allow) {
                if k.trim().is_empty()
                    || k.chars().count() > KEYWORD_MAX_LEN
                    || k.chars().any(validate::is_forbidden_char)
                {
                    v.fail("trigger.keywords", "keywords must be 1-60 characters");
                    break;
                }
            }
            if keywords.iter().all(|k| keyword_fragment(k).is_none()) {
                v.fail("trigger.keywords", "keywords can't be only wildcards");
            } else if compile_keywords(keywords).is_err() {
                v.fail("trigger.keywords", "keyword list is too large");
            }
        }
        AutomodTrigger::Regex { patterns } => {
            if patterns.is_empty() || patterns.len() > limits::AUTOMOD_REGEXES_MAX {
                v.fail("trigger.patterns", "1-10 patterns");
            }
            for p in patterns {
                if p.is_empty() || p.chars().count() > limits::AUTOMOD_REGEX_MAX_LEN {
                    v.fail("trigger.patterns", "patterns must be 1-260 characters");
                } else if let Err(e) = build_regex(p, REGEX_SIZE_LIMIT) {
                    let msg: String = e
                        .to_string()
                        .lines()
                        .last()
                        .unwrap_or("invalid")
                        .chars()
                        .take(120)
                        .collect();
                    v.fail("trigger.patterns", format!("invalid pattern: {msg}"));
                }
            }
        }
        AutomodTrigger::MentionSpam { max_mentions } => {
            if !(1..=limits::MAX_MENTIONS_PER_MESSAGE as u32).contains(max_mentions) {
                v.fail("trigger.max_mentions", "1-50");
            }
        }
        AutomodTrigger::Links { allowed_domains } => {
            if allowed_domains.len() > 100 {
                v.fail("trigger.allowed_domains", "at most 100 domains");
            }
            for d in allowed_domains {
                let d = d.trim();
                if d.is_empty()
                    || d.len() > 253
                    || !d
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'*'))
                {
                    v.fail("trigger.allowed_domains", "invalid domain");
                    break;
                }
            }
        }
        AutomodTrigger::Flood {
            max_messages,
            window_secs,
        } => {
            if !(1..=100).contains(max_messages) {
                v.fail("trigger.max_messages", "1-100");
            }
            if !(1..=300).contains(window_secs) {
                v.fail("trigger.window_secs", "1-300 seconds");
            }
        }
    }
    if req.actions.is_empty() || req.actions.len() > MAX_ACTIONS {
        v.fail("actions", "1-5 actions");
    }
    for a in &req.actions {
        match a {
            AutomodAction::Block { custom_message } => {
                if let Some(m) = custom_message {
                    v.check("actions.custom_message", validate::content_text(m, 150));
                }
            }
            AutomodAction::Alert { channel_id } => {
                let ok: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM channels WHERE id = $1 AND guild_id = $2 AND kind IN ('text','announcement') AND NOT e2ee)",
                )
                .bind(channel_id.0)
                .bind(g.0)
                .fetch_one(&state.db)
                .await?;
                if !ok {
                    v.fail(
                        "actions.channel_id",
                        "alert channel must be a text channel in this guild",
                    );
                }
            }
            AutomodAction::Timeout { duration_secs } => {
                if *duration_secs == 0 || *duration_secs as u64 > limits::TIMEOUT_MAX_SECS {
                    v.fail("actions.duration_secs", "invalid timeout duration");
                }
            }
        }
    }
    if req.exempt_roles.len() > 20 || req.exempt_channels.len() > 50 {
        v.fail("exempt_roles", "too many exemptions");
    }
    v.finish()?;
    let roles: Vec<uuid::Uuid> = req.exempt_roles.iter().map(|r| r.0).collect();
    let n: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT id) FROM roles WHERE guild_id = $1 AND id = ANY($2)",
    )
    .bind(g.0)
    .bind(&roles)
    .fetch_one(&state.db)
    .await?;
    if n as usize != roles.iter().collect::<HashSet<_>>().len() {
        return Err(ApiError::field("exempt_roles", "unknown role"));
    }
    let chans: Vec<uuid::Uuid> = req.exempt_channels.iter().map(|c| c.0).collect();
    let n: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT id) FROM channels WHERE guild_id = $1 AND id = ANY($2)",
    )
    .bind(g.0)
    .bind(&chans)
    .fetch_one(&state.db)
    .await?;
    if n as usize != chans.iter().collect::<HashSet<_>>().len() {
        return Err(ApiError::field("exempt_channels", "unknown channel"));
    }
    Ok(())
}

async fn list_rules(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<AutomodRule>>> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_GUILD)
        .await?;
    Ok(axum::Json(load_rules(&state.db, g).await?))
}

fn rule_json(req: &CreateAutomodRule) -> (serde_json::Value, serde_json::Value) {
    (
        serde_json::to_value(&req.trigger).unwrap_or_default(),
        serde_json::to_value(&req.actions).unwrap_or_default(),
    )
}

async fn create_rule(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<CreateAutomodRule>,
) -> ApiResult<axum::Json<AutomodRule>> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_GUILD)
        .await?;
    state
        .ratelimit
        .enforce(&format!("automod:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    validate_rule(&state, g, &req).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT id FROM guilds WHERE id = $1 FOR UPDATE")
        .bind(g.0)
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM automod_rules WHERE guild_id = $1")
        .bind(g.0)
        .fetch_one(&mut *tx)
        .await?;
    if count as usize >= limits::AUTOMOD_RULES_MAX {
        return Err(ApiError::bad_request(
            "maximum number of AutoMod rules reached",
        ));
    }
    let id = AutomodRuleId::new();
    let (trigger, actions) = rule_json(&req);
    sqlx::query(
        "INSERT INTO automod_rules (id, guild_id, name, enabled, trigger, actions, exempt_roles, exempt_channels)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(id.0)
    .bind(g.0)
    .bind(req.name.trim())
    .bind(req.enabled)
    .bind(trigger)
    .bind(actions)
    .bind(req.exempt_roles.iter().map(|r| r.0).collect::<Vec<_>>())
    .bind(req.exempt_channels.iter().map(|c| c.0).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::AutomodRuleCreate,
        Some(id.to_string()),
        serde_json::json!({ "name": { "new": req.name.trim() } }),
        None,
    )
    .await?;
    tx.commit().await?;
    invalidate(g);
    Ok(axum::Json(AutomodRule {
        id,
        guild_id: g,
        name: req.name.trim().to_string(),
        enabled: req.enabled,
        trigger: req.trigger,
        actions: req.actions,
        exempt_roles: req.exempt_roles,
        exempt_channels: req.exempt_channels,
    }))
}

async fn update_rule(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, AutomodRuleId)>,
    Json(req): Json<CreateAutomodRule>,
) -> ApiResult<axum::Json<AutomodRule>> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_GUILD)
        .await?;
    validate_rule(&state, g, &req).await?;
    let (trigger, actions) = rule_json(&req);
    let mut tx = state.db.begin().await?;
    let n = sqlx::query(
        "UPDATE automod_rules SET name = $3, enabled = $4, trigger = $5, actions = $6, exempt_roles = $7, exempt_channels = $8
         WHERE id = $1 AND guild_id = $2",
    )
    .bind(id.0)
    .bind(g.0)
    .bind(req.name.trim())
    .bind(req.enabled)
    .bind(trigger)
    .bind(actions)
    .bind(req.exempt_roles.iter().map(|r| r.0).collect::<Vec<_>>())
    .bind(req.exempt_channels.iter().map(|c| c.0).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("automod rule"));
    }
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::AutomodRuleUpdate,
        Some(id.to_string()),
        serde_json::json!({ "enabled": { "new": req.enabled } }),
        None,
    )
    .await?;
    tx.commit().await?;
    invalidate(g);
    Ok(axum::Json(AutomodRule {
        id,
        guild_id: g,
        name: req.name.trim().to_string(),
        enabled: req.enabled,
        trigger: req.trigger,
        actions: req.actions,
        exempt_roles: req.exempt_roles,
        exempt_channels: req.exempt_channels,
    }))
}

async fn delete_rule(
    State(state): State<AppState>,
    auth: Auth,
    Path((g, id)): Path<(GuildId, AutomodRuleId)>,
) -> ApiResult<StatusCode> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_GUILD)
        .await?;
    let mut tx = state.db.begin().await?;
    let n = sqlx::query("DELETE FROM automod_rules WHERE id = $1 AND guild_id = $2")
        .bind(id.0)
        .bind(g.0)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("automod rule"));
    }
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::AutomodRuleDelete,
        Some(id.to_string()),
        serde_json::json!({}),
        None,
    )
    .await?;
    tx.commit().await?;
    invalidate(g);
    Ok(no_content())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(trigger: AutomodTrigger) -> Compiled {
        compile(AutomodRule {
            id: AutomodRuleId::new(),
            guild_id: GuildId::new(),
            name: "t".into(),
            enabled: true,
            trigger,
            actions: vec![],
            exempt_roles: vec![],
            exempt_channels: vec![],
        })
        .unwrap()
    }

    #[test]
    fn keywords_respect_boundaries_wildcards_and_allow_list() {
        let c = rule(AutomodTrigger::Keyword {
            keywords: vec![
                "darn".into(),
                "*heck*".into(),
                "spoon*".into(),
                "#bad".into(),
            ],
            allow: vec!["spoonful".into()],
        });
        let hit = |s: &str| evaluate(&c, s, 0);
        assert_eq!(hit("well DARN it").as_deref(), Some("darn"));
        assert_eq!(hit("darnation"), None, "whole words only");
        assert_eq!(hit("what the heckin"), Some("heckin".into()));
        assert_eq!(hit("oh flipping-hecks").as_deref(), Some("hecks"));
        assert_eq!(hit("spoons!").as_deref(), Some("spoons"));
        assert_eq!(hit("a spoonful of sugar"), None, "allow-listed");
        assert_eq!(hit("so #bad"), Some("#bad".into()));
        assert_eq!(hit("perfectly fine"), None);
        assert!(keyword_fragment("***").is_none());
        // regex metacharacters are literal
        let c = rule(AutomodTrigger::Keyword {
            keywords: vec!["a.b".into()],
            allow: vec![],
        });
        assert!(evaluate(&c, "axb", 0).is_none());
        assert!(evaluate(&c, "a.b", 0).is_some());
    }

    #[test]
    fn regex_size_limits() {
        assert!(build_regex(r"(?:a{100}){100}{100}", REGEX_SIZE_LIMIT).is_err());
        assert!(build_regex(r"\b(?:free|cheap)\s+nitro\b", REGEX_SIZE_LIMIT).is_ok());
        let c = rule(AutomodTrigger::Regex {
            patterns: vec![r"discord\.gg/\w+".into()],
        });
        assert!(evaluate(&c, "join discord.gg/abc", 0).is_some());
        // linear-time engine: pathological input is fine
        let c = rule(AutomodTrigger::Regex {
            patterns: vec![r"(a+)+$".into()],
        });
        let s = format!("{}!", "a".repeat(50_000));
        let t = Instant::now();
        let _ = evaluate(&c, &s, 0);
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn mentions_and_links() {
        let u = uuid::Uuid::now_v7();
        let c = rule(AutomodTrigger::MentionSpam { max_mentions: 2 });
        assert!(evaluate(&c, &format!("<@{u}> <@&{u}>"), 0).is_none());
        assert!(evaluate(&c, &format!("<@{u}> <@{u}> @everyone"), 0).is_some());
        let c = rule(AutomodTrigger::Links {
            allowed_domains: vec!["example.com".into(), "*.rust-lang.org".into()],
        });
        assert!(
            evaluate(
                &c,
                "see https://example.com/x and https://docs.rust-lang.org",
                0
            )
            .is_none()
        );
        assert!(evaluate(&c, "HTTPS://WWW.EXAMPLE.COM.", 0).is_none());
        assert_eq!(
            evaluate(&c, "https://example.com@evil.net/", 0).as_deref(),
            Some("evil.net")
        );
        assert_eq!(
            evaluate(&c, "http://notexample.com", 0).as_deref(),
            Some("notexample.com")
        );
        assert_eq!(
            evaluate(&c, "x http://evil.io:8080/p", 0).as_deref(),
            Some("evil.io")
        );
        assert!(evaluate(&c, "no links here example.com", 0).is_none());
    }

    #[test]
    fn flood_window() {
        let key = (GuildId::new(), UserId::new());
        let w = Duration::from_secs(10);
        assert_eq!(flood_count(key, w, true), 1);
        assert_eq!(flood_count(key, w, true), 2);
        assert_eq!(flood_count(key, w, false), 2);
        let c = rule(AutomodTrigger::Flood {
            max_messages: 2,
            window_secs: 10,
        });
        assert!(evaluate(&c, "x", 2).is_none());
        assert!(evaluate(&c, "x", 3).is_some());
    }
}
