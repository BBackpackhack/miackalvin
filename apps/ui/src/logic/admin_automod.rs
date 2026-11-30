//! AutoMod rule editor model (admin workstream): a flat, form-friendly draft
//! that converts to / from the tagged `AutomodTrigger` / `AutomodAction`
//! wire types, with the server's limits checked up front.

use super::admin::split_list;
use miackalvin_proto::limits;
use miackalvin_proto::models::{AutomodAction, AutomodRule, AutomodTrigger};
use miackalvin_proto::rest::CreateAutomodRule;
use miackalvin_proto::{ChannelId, RoleId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerKind {
    Keyword,
    Regex,
    MentionSpam,
    Links,
    Flood,
}

pub const TRIGGERS: &[(TriggerKind, &str, &str)] = &[
    (
        TriggerKind::Keyword,
        "Keywords",
        "Block messages containing words or phrases. Use *wildcards*.",
    ),
    (
        TriggerKind::Regex,
        "Regex patterns",
        "Match messages against regular expressions (Rust syntax).",
    ),
    (
        TriggerKind::MentionSpam,
        "Mention spam",
        "Too many user or role mentions in one message.",
    ),
    (
        TriggerKind::Links,
        "Links",
        "Links to domains that aren't on your allow list.",
    ),
    (
        TriggerKind::Flood,
        "Flooding",
        "Too many messages from one member in a short window.",
    ),
];

pub fn trigger_label(k: TriggerKind) -> &'static str {
    TRIGGERS.iter().find(|t| t.0 == k).map_or("", |t| t.1)
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuleDraft {
    pub name: String,
    pub enabled: bool,
    pub kind: TriggerKind,
    /// One per line (or comma separated).
    pub keywords: String,
    pub allow: String,
    pub patterns: String,
    pub max_mentions: u32,
    pub domains: String,
    pub max_messages: u32,
    pub window_secs: u32,
    pub block: bool,
    pub block_message: String,
    pub alert: Option<ChannelId>,
    pub timeout_secs: Option<u32>,
    pub exempt_roles: Vec<RoleId>,
    pub exempt_channels: Vec<ChannelId>,
}

impl RuleDraft {
    pub fn new(kind: TriggerKind) -> Self {
        Self {
            name: trigger_label(kind).to_string(),
            enabled: true,
            kind,
            keywords: String::new(),
            allow: String::new(),
            patterns: String::new(),
            max_mentions: 5,
            domains: String::new(),
            max_messages: 6,
            window_secs: 5,
            block: true,
            block_message: String::new(),
            alert: None,
            timeout_secs: None,
            exempt_roles: vec![],
            exempt_channels: vec![],
        }
    }

    pub fn from_rule(r: &AutomodRule) -> Self {
        let mut d = Self::new(TriggerKind::Keyword);
        d.name = r.name.clone();
        d.enabled = r.enabled;
        d.block = false;
        match &r.trigger {
            AutomodTrigger::Keyword { keywords, allow } => {
                d.kind = TriggerKind::Keyword;
                d.keywords = keywords.join("\n");
                d.allow = allow.join("\n");
            }
            AutomodTrigger::Regex { patterns } => {
                d.kind = TriggerKind::Regex;
                d.patterns = patterns.join("\n");
            }
            AutomodTrigger::MentionSpam { max_mentions } => {
                d.kind = TriggerKind::MentionSpam;
                d.max_mentions = *max_mentions;
            }
            AutomodTrigger::Links { allowed_domains } => {
                d.kind = TriggerKind::Links;
                d.domains = allowed_domains.join("\n");
            }
            AutomodTrigger::Flood {
                max_messages,
                window_secs,
            } => {
                d.kind = TriggerKind::Flood;
                d.max_messages = *max_messages;
                d.window_secs = *window_secs;
            }
        }
        for a in &r.actions {
            match a {
                AutomodAction::Block { custom_message } => {
                    d.block = true;
                    d.block_message = custom_message.clone().unwrap_or_default();
                }
                AutomodAction::Alert { channel_id } => d.alert = Some(*channel_id),
                AutomodAction::Timeout { duration_secs } => d.timeout_secs = Some(*duration_secs),
            }
        }
        d.exempt_roles = r.exempt_roles.clone();
        d.exempt_channels = r.exempt_channels.clone();
        d
    }

    fn lines(s: &str) -> Vec<String> {
        split_list(s)
    }

    /// Build the request body, or explain what's wrong.
    pub fn to_request(&self) -> Result<CreateAutomodRule, String> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            return Err("Give the rule a name (up to 100 characters).".into());
        }
        let trigger = match self.kind {
            TriggerKind::Keyword => {
                let keywords = Self::lines(&self.keywords);
                if keywords.is_empty() {
                    return Err("Add at least one keyword.".into());
                }
                if keywords.len() > limits::AUTOMOD_KEYWORDS_MAX {
                    return Err(format!(
                        "At most {} keywords.",
                        limits::AUTOMOD_KEYWORDS_MAX
                    ));
                }
                AutomodTrigger::Keyword {
                    keywords,
                    allow: Self::lines(&self.allow),
                }
            }
            TriggerKind::Regex => {
                let patterns: Vec<String> = self
                    .patterns
                    .lines()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .collect();
                if patterns.is_empty() {
                    return Err("Add at least one pattern.".into());
                }
                if patterns.len() > limits::AUTOMOD_REGEXES_MAX {
                    return Err(format!("At most {} patterns.", limits::AUTOMOD_REGEXES_MAX));
                }
                if let Some(p) = patterns
                    .iter()
                    .find(|p| p.len() > limits::AUTOMOD_REGEX_MAX_LEN)
                {
                    return Err(format!(
                        "Pattern “{}…” is longer than {} characters.",
                        p.chars().take(20).collect::<String>(),
                        limits::AUTOMOD_REGEX_MAX_LEN
                    ));
                }
                AutomodTrigger::Regex { patterns }
            }
            TriggerKind::MentionSpam => {
                if !(1..=50).contains(&self.max_mentions) {
                    return Err("Mention limit must be between 1 and 50.".into());
                }
                AutomodTrigger::MentionSpam {
                    max_mentions: self.max_mentions,
                }
            }
            TriggerKind::Links => AutomodTrigger::Links {
                allowed_domains: Self::lines(&self.domains)
                    .into_iter()
                    .map(|d| {
                        d.trim_start_matches("https://")
                            .trim_start_matches("http://")
                            .trim_end_matches('/')
                            .to_lowercase()
                    })
                    .collect(),
            },
            TriggerKind::Flood => {
                if self.max_messages < 2 || self.window_secs == 0 || self.window_secs > 3_600 {
                    return Err(
                        "Flooding needs at least 2 messages within 1 – 3600 seconds.".into(),
                    );
                }
                AutomodTrigger::Flood {
                    max_messages: self.max_messages,
                    window_secs: self.window_secs,
                }
            }
        };
        let mut actions = vec![];
        if self.block {
            let m = self.block_message.trim();
            actions.push(AutomodAction::Block {
                custom_message: (!m.is_empty()).then(|| m.to_string()),
            });
        }
        if let Some(c) = self.alert {
            actions.push(AutomodAction::Alert { channel_id: c });
        }
        if let Some(s) = self.timeout_secs {
            actions.push(AutomodAction::Timeout { duration_secs: s });
        }
        if actions.is_empty() {
            return Err("Choose at least one action.".into());
        }
        Ok(CreateAutomodRule {
            name: name.to_string(),
            enabled: self.enabled,
            trigger,
            actions,
            exempt_roles: self.exempt_roles.clone(),
            exempt_channels: self.exempt_channels.clone(),
        })
    }
}

/// One-line summary for the rule list.
pub fn summary(r: &AutomodRule) -> String {
    let what = match &r.trigger {
        AutomodTrigger::Keyword { keywords, .. } => format!(
            "{} keyword{}",
            keywords.len(),
            if keywords.len() == 1 { "" } else { "s" }
        ),
        AutomodTrigger::Regex { patterns } => format!(
            "{} pattern{}",
            patterns.len(),
            if patterns.len() == 1 { "" } else { "s" }
        ),
        AutomodTrigger::MentionSpam { max_mentions } => {
            format!("more than {max_mentions} mentions")
        }
        AutomodTrigger::Links { allowed_domains } => {
            format!("links outside {} allowed domain(s)", allowed_domains.len())
        }
        AutomodTrigger::Flood {
            max_messages,
            window_secs,
        } => format!("{max_messages} messages in {window_secs}s"),
    };
    let acts: Vec<String> = r
        .actions
        .iter()
        .map(|a| match a {
            AutomodAction::Block { .. } => "block".to_string(),
            AutomodAction::Alert { .. } => "alert".to_string(),
            AutomodAction::Timeout { duration_secs } => format!(
                "timeout {}",
                super::admin::fmt_duration(*duration_secs as u64)
            ),
        })
        .collect();
    format!("{what} → {}", acts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_proto::{AutomodRuleId, GuildId};

    #[test]
    fn round_trips_every_trigger_and_action() {
        let alert = ChannelId::new();
        for (kind, _, _) in TRIGGERS {
            let mut d = RuleDraft::new(*kind);
            d.keywords = "spam, *scam*\neggs".into();
            d.patterns = "^buy\\s+now$\nfree\\s+nitro".into();
            d.domains = "https://example.com/\nRust-lang.org".into();
            d.alert = Some(alert);
            d.timeout_secs = Some(600);
            d.block_message = "Not here".into();
            d.exempt_roles = vec![RoleId::new()];
            let req = d.to_request().unwrap();
            let rule = AutomodRule {
                id: AutomodRuleId::new(),
                guild_id: GuildId::new(),
                name: req.name.clone(),
                enabled: req.enabled,
                trigger: req.trigger.clone(),
                actions: req.actions.clone(),
                exempt_roles: req.exempt_roles.clone(),
                exempt_channels: req.exempt_channels.clone(),
            };
            let back = RuleDraft::from_rule(&rule).to_request().unwrap();
            assert_eq!(back, req, "{kind:?}");
            assert_eq!(req.actions.len(), 3);
            assert!(!summary(&rule).is_empty());
        }
        let d = RuleDraft::new(TriggerKind::Links);
        let mut d2 = d.clone();
        d2.domains = "https://example.com/".into();
        match d2.to_request().unwrap().trigger {
            AutomodTrigger::Links { allowed_domains } => {
                assert_eq!(allowed_domains, vec!["example.com"])
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn rejects_invalid_drafts() {
        assert!(
            RuleDraft::new(TriggerKind::Keyword).to_request().is_err(),
            "no keywords"
        );
        let mut d = RuleDraft::new(TriggerKind::MentionSpam);
        d.block = false;
        assert!(d.to_request().is_err(), "no actions");
        let mut d = RuleDraft::new(TriggerKind::Regex);
        d.patterns = "a".repeat(limits::AUTOMOD_REGEX_MAX_LEN + 1);
        assert!(d.to_request().is_err());
        let mut d = RuleDraft::new(TriggerKind::Flood);
        d.max_messages = 1;
        assert!(d.to_request().is_err());
        let mut d = RuleDraft::new(TriggerKind::MentionSpam);
        d.name = "  ".into();
        assert!(d.to_request().is_err());
    }
}
