//! Audit log presentation (admin workstream): action labels and
//! human-readable change diffs from the server's `changes` JSON
//! (`{ field: { old, new } }`, plus a few special shapes such as
//! `{ "$add": [role ids], "$remove": [...] }` and `{ "positions": [...] }`).

use super::admin::fmt_duration;
use super::admin_perms;
use miackalvin_proto::models::AuditAction;
use miackalvin_proto::permissions::Permissions;
use serde_json::Value;

/// Every action, for the filter dropdown.
pub const ACTIONS: &[AuditAction] = &[
    AuditAction::GuildUpdate,
    AuditAction::ChannelCreate,
    AuditAction::ChannelUpdate,
    AuditAction::ChannelDelete,
    AuditAction::OverwriteUpdate,
    AuditAction::MemberKick,
    AuditAction::MemberBan,
    AuditAction::MemberUnban,
    AuditAction::MemberTimeout,
    AuditAction::MemberUpdate,
    AuditAction::MemberRoleUpdate,
    AuditAction::MemberMove,
    AuditAction::MemberDisconnect,
    AuditAction::MemberServerMute,
    AuditAction::RoleCreate,
    AuditAction::RoleUpdate,
    AuditAction::RoleDelete,
    AuditAction::InviteCreate,
    AuditAction::InviteDelete,
    AuditAction::WebhookCreate,
    AuditAction::WebhookUpdate,
    AuditAction::WebhookDelete,
    AuditAction::EmojiCreate,
    AuditAction::EmojiUpdate,
    AuditAction::EmojiDelete,
    AuditAction::StickerCreate,
    AuditAction::StickerDelete,
    AuditAction::SoundCreate,
    AuditAction::SoundDelete,
    AuditAction::MessageDelete,
    AuditAction::MessageBulkDelete,
    AuditAction::MessagePin,
    AuditAction::MessageUnpin,
    AuditAction::EventCreate,
    AuditAction::EventUpdate,
    AuditAction::EventDelete,
    AuditAction::ThreadCreate,
    AuditAction::ThreadUpdate,
    AuditAction::ThreadDelete,
    AuditAction::AutomodRuleCreate,
    AuditAction::AutomodRuleUpdate,
    AuditAction::AutomodRuleDelete,
    AuditAction::AutomodBlock,
    AuditAction::BotAdd,
    AuditAction::OnboardingUpdate,
];

/// Sentence fragment: "{actor} {verb} {target}".
pub fn action_verb(a: AuditAction) -> &'static str {
    use AuditAction::*;
    match a {
        GuildUpdate => "updated the server",
        ChannelCreate => "created channel",
        ChannelUpdate => "updated channel",
        ChannelDelete => "deleted channel",
        OverwriteUpdate => "changed permissions in",
        MemberKick => "kicked",
        MemberBan => "banned",
        MemberUnban => "unbanned",
        MemberTimeout => "changed the timeout of",
        MemberUpdate => "updated member",
        MemberRoleUpdate => "changed the roles of",
        MemberMove => "moved",
        MemberDisconnect => "disconnected",
        MemberServerMute => "changed voice state of",
        RoleCreate => "created role",
        RoleUpdate => "updated role",
        RoleDelete => "deleted role",
        InviteCreate => "created invite",
        InviteDelete => "deleted invite",
        WebhookCreate => "created webhook",
        WebhookUpdate => "updated webhook",
        WebhookDelete => "deleted webhook",
        EmojiCreate => "added emoji",
        EmojiUpdate => "updated emoji",
        EmojiDelete => "deleted emoji",
        StickerCreate => "added sticker",
        StickerDelete => "deleted sticker",
        SoundCreate => "added sound",
        SoundDelete => "deleted sound",
        MessageDelete => "deleted a message by",
        MessageBulkDelete => "bulk deleted messages in",
        MessagePin => "pinned a message in",
        MessageUnpin => "unpinned a message in",
        EventCreate => "created event",
        EventUpdate => "updated event",
        EventDelete => "deleted event",
        ThreadCreate => "created thread",
        ThreadUpdate => "updated thread",
        ThreadDelete => "deleted thread",
        AutomodRuleCreate => "created AutoMod rule",
        AutomodRuleUpdate => "updated AutoMod rule",
        AutomodRuleDelete => "deleted AutoMod rule",
        AutomodBlock => "AutoMod blocked a message from",
        BotAdd => "added bot",
        OnboardingUpdate => "updated onboarding",
    }
}

/// Short label for filter menus ("Channel create").
pub fn action_label(a: AuditAction) -> String {
    let raw = serde_json::to_value(a)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    humanize_key(&raw)
}

/// Wire name of an action (`channel_create`).
pub fn action_key(a: AuditAction) -> String {
    serde_json::to_value(a)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

pub fn action_from_key(k: &str) -> Option<AuditAction> {
    serde_json::from_value(Value::String(k.to_string())).ok()
}

/// Rough category used for the row icon / colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Create,
    Update,
    Delete,
}

pub fn action_tone(a: AuditAction) -> Tone {
    let k = action_key(a);
    if k.ends_with("_create") || k.ends_with("_add") || k == "member_unban" || k == "message_pin" {
        Tone::Create
    } else if k.ends_with("_delete")
        || matches!(
            a,
            AuditAction::MemberKick
                | AuditAction::MemberBan
                | AuditAction::MemberDisconnect
                | AuditAction::AutomodBlock
                | AuditAction::MessageBulkDelete
                | AuditAction::MessageUnpin
        )
    {
        Tone::Delete
    } else {
        Tone::Update
    }
}

/// `afk_timeout_secs` → "AFK timeout", `system_channel_id` → "System channel".
pub fn humanize_key(k: &str) -> String {
    let known = match k {
        "afk_timeout_secs" => Some("AFK timeout"),
        "afk_channel_id" => Some("AFK channel"),
        "slowmode_secs" => Some("Slow mode"),
        "nsfw" => Some("Age-restricted"),
        "e2ee" => Some("End-to-end encryption"),
        "vanity_code" => Some("Vanity URL"),
        "max_age_secs" => Some("Expires after"),
        "delete_message_secs" => Some("Deleted messages from the last"),
        "duration_secs" => Some("Duration"),
        "timeout_until" => Some("Timed out until"),
        "unicode_emoji" => Some("Role emoji"),
        "user_limit" => Some("User limit"),
        _ => None,
    };
    if let Some(s) = known {
        return s.to_string();
    }
    let k = k.trim_end_matches("_id").trim_end_matches("_secs");
    let mut s = k.replace('_', " ");
    if let Some(first) = s.get(..1) {
        s = first.to_uppercase() + &s[1..];
    }
    s
}

/// Resolves ids found in change values to display names.
pub trait Names {
    /// Role, channel, user (or anything else) by id string.
    fn name_of(&self, id: &str) -> Option<String>;
}

impl<F: Fn(&str) -> Option<String>> Names for F {
    fn name_of(&self, id: &str) -> Option<String> {
        self(id)
    }
}

fn is_uuid(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok() && s.len() == 36
}

fn short_id(s: &str) -> String {
    format!("…{}", &s[s.len().saturating_sub(6)..])
}

fn is_perm_field(key: &str) -> bool {
    matches!(
        key,
        "permissions" | "allow" | "deny" | "default_member_permissions"
    )
}

fn perms_of(v: &Value) -> Option<Permissions> {
    match v {
        Value::String(s) => s.parse::<u64>().ok().map(Permissions::from_bits_truncate),
        Value::Number(n) => n.as_u64().map(Permissions::from_bits_truncate),
        _ => None,
    }
}

/// Render one JSON value for humans.
pub fn fmt_value(key: &str, v: &Value, names: &dyn Names) -> String {
    match v {
        Value::Null => "none".into(),
        Value::Bool(b) => if *b { "on" } else { "off" }.into(),
        Value::Number(n) => {
            if key.ends_with("_secs") {
                n.as_u64()
                    .map(|s| {
                        if s == 0 {
                            "never / off".to_string()
                        } else {
                            fmt_duration(s)
                        }
                    })
                    .unwrap_or_else(|| n.to_string())
            } else if is_perm_field(key) {
                perms_of(v)
                    .map(fmt_perm_list)
                    .unwrap_or_else(|| n.to_string())
            } else {
                n.to_string()
            }
        }
        Value::String(s) => {
            if is_perm_field(key)
                && let Some(p) = perms_of(v)
            {
                return fmt_perm_list(p);
            }
            if is_uuid(s) {
                return names.name_of(s).unwrap_or_else(|| short_id(s));
            }
            if let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) {
                return t
                    .with_timezone(&chrono::Utc)
                    .format("%Y-%m-%d %H:%M UTC")
                    .to_string();
            }
            if s.is_empty() {
                return "(empty)".into();
            }
            format!("\u{201c}{s}\u{201d}")
        }
        Value::Array(items) => {
            if items.is_empty() {
                return "none".into();
            }
            items
                .iter()
                .map(|i| fmt_value(key, i, names))
                .collect::<Vec<_>>()
                .join(", ")
        }
        Value::Object(map) => {
            // Colour style `{ primary, secondary? }`.
            if let Some(p) = map.get("primary").and_then(Value::as_u64) {
                let mut s = format!("#{:06x}", p & 0xFF_FFFF);
                if let Some(sec) = map.get("secondary").and_then(Value::as_u64) {
                    s.push_str(&format!(" → #{:06x}", sec & 0xFF_FFFF));
                }
                return s;
            }
            // Overwrite target `{ type, id }`.
            if let (Some(t), Some(id)) = (map.get("type").and_then(Value::as_str), map.get("id")) {
                return format!("{t} {}", fmt_value("id", id, names));
            }
            // Theme or other blobs: summarise.
            if let Some(n) = map.get("name").and_then(Value::as_str) {
                return format!("\u{201c}{n}\u{201d}");
            }
            let s = v.to_string();
            if s.chars().count() > 80 {
                format!("{}…", s.chars().take(80).collect::<String>())
            } else {
                s
            }
        }
    }
}

fn fmt_perm_list(p: Permissions) -> String {
    let n = admin_perms::names(p);
    if n.is_empty() {
        "none".into()
    } else {
        n.join(", ")
    }
}

/// Permission diff: "granted X, Y; revoked Z".
pub fn perm_diff(old: Permissions, new: Permissions) -> String {
    let granted = admin_perms::names(new - old);
    let revoked = admin_perms::names(old - new);
    let mut parts = vec![];
    if !granted.is_empty() {
        parts.push(format!("granted {}", granted.join(", ")));
    }
    if !revoked.is_empty() {
        parts.push(format!("revoked {}", revoked.join(", ")));
    }
    if parts.is_empty() {
        "no change".into()
    } else {
        parts.join("; ")
    }
}

/// Human-readable lines describing `changes`.
pub fn describe_changes(changes: &Value, names: &dyn Names) -> Vec<String> {
    let Value::Object(map) = changes else {
        return vec![];
    };
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    let mut out = vec![];
    for k in keys {
        let v = &map[k];
        match k.as_str() {
            "$add" | "$remove" => {
                let verb = if k == "$add" { "Added" } else { "Removed" };
                let list = fmt_value("roles", v, names);
                if list != "none" {
                    out.push(format!(
                        "{verb} role{}: {list}",
                        if v.as_array().is_some_and(|a| a.len() > 1) {
                            "s"
                        } else {
                            ""
                        }
                    ));
                }
            }
            "positions" => {
                let n = v.as_array().map_or(0, Vec::len);
                out.push(format!(
                    "Reordered {n} item{}",
                    if n == 1 { "" } else { "s" }
                ));
            }
            "deleted" if v.as_bool() == Some(true) => out.push("Removed the overwrite".into()),
            _ => {
                let label = humanize_key(k);
                match v {
                    Value::Object(o) if o.contains_key("old") || o.contains_key("new") => {
                        let old = o.get("old").unwrap_or(&Value::Null);
                        let new = o.get("new").unwrap_or(&Value::Null);
                        if is_perm_field(k)
                            && let (Some(a), Some(b)) = (perms_of(old), perms_of(new))
                        {
                            out.push(format!("{label}: {}", perm_diff(a, b)));
                            continue;
                        }
                        let has_old = o.contains_key("old") && !old.is_null();
                        let line = match (has_old, new.is_null()) {
                            (true, false) => format!(
                                "{label}: {} → {}",
                                fmt_value(k, old, names),
                                fmt_value(k, new, names)
                            ),
                            (false, false) => format!("{label}: {}", fmt_value(k, new, names)),
                            (true, true) => format!("{label}: {} → none", fmt_value(k, old, names)),
                            (false, true) => format!("{label} cleared"),
                        };
                        out.push(line);
                    }
                    _ => out.push(format!("{label}: {}", fmt_value(k, v, names))),
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(id: &str) -> Option<String> {
        (id == "019ab697-e800-7000-8000-0000000000e0").then(|| "@Moderators".to_string())
    }

    #[test]
    fn labels_cover_all_actions() {
        for a in ACTIONS {
            assert!(!action_verb(*a).is_empty());
            assert_eq!(action_from_key(&action_key(*a)), Some(*a));
        }
        assert_eq!(action_label(AuditAction::ChannelCreate), "Channel create");
        assert_eq!(action_tone(AuditAction::RoleDelete), Tone::Delete);
        assert_eq!(action_tone(AuditAction::RoleCreate), Tone::Create);
        assert_eq!(action_tone(AuditAction::GuildUpdate), Tone::Update);
        assert_eq!(humanize_key("system_channel_id"), "System channel");
        assert_eq!(humanize_key("afk_timeout_secs"), "AFK timeout");
    }

    #[test]
    fn old_new_diffs() {
        let lines = describe_changes(
            &json!({
                "name": { "old": "general", "new": "lobby" },
                "slowmode_secs": { "old": 0, "new": 300 },
                "nsfw": { "old": false, "new": true },
                "topic": { "old": "hi", "new": null },
                "description": { "new": "A place" },
            }),
            &names,
        );
        assert_eq!(
            lines,
            vec![
                "Description: “A place”",
                "Name: “general” → “lobby”",
                "Age-restricted: off → on",
                "Slow mode: never / off → 5m",
                "Topic: “hi” → none",
            ]
        );
    }

    #[test]
    fn permission_and_role_diffs() {
        let old = Permissions::SEND_MESSAGES | Permissions::SPEAK;
        let new = Permissions::SEND_MESSAGES | Permissions::KICK_MEMBERS;
        let lines = describe_changes(
            &json!({ "permissions": { "old": old.bits().to_string(), "new": new.bits().to_string() } }),
            &names,
        );
        assert_eq!(
            lines,
            vec!["Permissions: granted Kick members; revoked Speak"]
        );
        let lines = describe_changes(
            &json!({ "$add": ["019ab697-e800-7000-8000-0000000000e0"], "$remove": [] }),
            &names,
        );
        assert_eq!(lines, vec!["Added role: @Moderators"]);
        let lines = describe_changes(&json!({ "positions": [1, 2, 3] }), &names);
        assert_eq!(lines, vec!["Reordered 3 items"]);
        // Unknown ids are shortened, colours rendered as hex.
        let lines = describe_changes(
            &json!({ "color": { "old": null, "new": { "primary": 16711680 } }, "afk_channel_id": { "old": "019ab697-e800-7000-8000-0000000000ff", "new": null } }),
            &names,
        );
        assert_eq!(lines, vec!["AFK channel: …0000ff → none", "Color: #ff0000"]);
        assert_eq!(
            fmt_value("timeout_until", &json!("2026-11-30T14:05:00Z"), &names),
            "2026-11-30 14:05 UTC"
        );
        assert!(describe_changes(&json!(null), &names).is_empty());
    }
}
