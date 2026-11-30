//! Small pure helpers for the admin screens (guild/channel settings and the
//! instance admin panel): durations, preset lists, upload validation, name
//! sanitising and bot-invite links.

use miackalvin_proto::limits;
use miackalvin_proto::rest::UploadKind;

/// `90` → "1m 30s", `3600` → "1h", `604800` → "7d".
pub fn fmt_duration(secs: u64) -> String {
    if secs == 0 {
        return "0s".into();
    }
    let units = [(86_400, "d"), (3_600, "h"), (60, "m"), (1, "s")];
    let mut rest = secs;
    let mut parts = vec![];
    for (n, u) in units {
        if rest >= n {
            parts.push(format!("{}{u}", rest / n));
            rest %= n;
        }
        if parts.len() == 2 {
            break;
        }
    }
    parts.join(" ")
}

/// "in 6d 23h" for a future instant, "expired" for a past one.
pub fn fmt_until(t: chrono::DateTime<chrono::Utc>, now: chrono::DateTime<chrono::Utc>) -> String {
    let secs = (t - now).num_seconds();
    if secs <= 0 {
        "expired".into()
    } else {
        format!("in {}", fmt_duration(secs as u64))
    }
}

/// Timeout presets (label, seconds).
pub const TIMEOUT_PRESETS: &[(&str, u64)] = &[
    ("60 seconds", 60),
    ("5 minutes", 300),
    ("10 minutes", 600),
    ("1 hour", 3_600),
    ("1 day", 86_400),
    ("1 week", 604_800),
    ("28 days", limits::TIMEOUT_MAX_SECS),
];

/// Ban "delete message history" windows (label, seconds).
pub const BAN_DELETE_WINDOWS: &[(&str, u32)] = &[
    ("Don't delete any", 0),
    ("Previous hour", 3_600),
    ("Previous 6 hours", 21_600),
    ("Previous 12 hours", 43_200),
    ("Previous 24 hours", 86_400),
    ("Previous 3 days", 259_200),
    ("Previous 7 days", 604_800),
];

/// Invite expiry options (label, seconds; 0 = never).
pub const INVITE_EXPIRY: &[(&str, u32)] = &[
    ("30 minutes", 1_800),
    ("1 hour", 3_600),
    ("6 hours", 21_600),
    ("12 hours", 43_200),
    ("1 day", 86_400),
    ("7 days", 604_800),
    ("Never", 0),
];

/// Invite max-use options (0 = unlimited).
pub const INVITE_USES: &[u32] = &[0, 1, 5, 10, 25, 50, 100];

/// Slow mode presets in seconds.
pub const SLOWMODE_PRESETS: &[u32] = &[
    0, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1_800, 3_600, 7_200, 21_600,
];

/// AFK timeout presets in seconds.
pub const AFK_TIMEOUTS: &[u32] = &[60, 300, 900, 1_800, 3_600];

/// AutoMod timeout action presets in seconds.
pub const AUTOMOD_TIMEOUTS: &[u32] = &[60, 300, 600, 3_600, 86_400, 604_800];

pub fn uses_label(n: u32) -> String {
    if n == 0 {
        "No limit".into()
    } else if n == 1 {
        "1 use".into()
    } else {
        format!("{n} uses")
    }
}

/// Turn a file name into a valid emoji name (`[A-Za-z0-9_]{2,32}`).
pub fn emoji_name_from_file(filename: &str) -> String {
    let stem = filename.rsplit_once('.').map_or(filename, |(s, _)| s);
    let mut out: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    while out.contains("__") {
        out = out.replace("__", "_");
    }
    let mut out = out.trim_matches('_').to_string();
    out.truncate(limits::EMOJI_NAME_MAX);
    while out.len() < limits::EMOJI_NAME_MIN {
        out.push('_');
    }
    out
}

/// Client-side pre-check of an upload before sending it.
pub fn check_upload(kind: UploadKind, size: u64, mime: &str) -> Result<(), String> {
    let (cap, family): (u64, &str) = match kind {
        UploadKind::Emoji => (limits::EMOJI_MAX_BYTES as u64, "image/"),
        UploadKind::Sticker => (limits::STICKER_MAX_BYTES as u64, "image/"),
        UploadKind::Sound => (limits::SOUND_MAX_BYTES as u64, "audio/"),
        UploadKind::GuildIcon
        | UploadKind::RoleIcon
        | UploadKind::Avatar
        | UploadKind::Cosmetic => (limits::AVATAR_MAX_BYTES as u64, "image/"),
        UploadKind::GuildBanner | UploadKind::GuildSplash | UploadKind::Banner => {
            (limits::BANNER_MAX_BYTES as u64, "image/")
        }
        _ => (limits::DEFAULT_MAX_UPLOAD_BYTES, ""),
    };
    // Browsers sometimes report an empty type (e.g. .opus); let the server sniff.
    if !family.is_empty() && !mime.is_empty() && !mime.starts_with(family) {
        let what = if family == "audio/" {
            "an audio file"
        } else {
            "an image"
        };
        return Err(format!("That file isn't {what}."));
    }
    if family == "image/" && kind == UploadKind::Sticker && !mime.is_empty() {
        let ok = matches!(
            mime,
            "image/png" | "image/apng" | "image/webp" | "image/gif"
        );
        if !ok {
            return Err("Stickers must be PNG, APNG, WebP or GIF.".into());
        }
    }
    if size == 0 {
        return Err("That file is empty.".into());
    }
    if size > cap {
        return Err(format!(
            "That file is {} — the limit is {}.",
            crate::logic::format::file_size(size),
            crate::logic::format::file_size(cap)
        ));
    }
    Ok(())
}

/// `https://host/api/v1/webhooks/{id}/{token}`.
pub fn webhook_url(origin: &str, id: &str, token: &str) -> String {
    format!(
        "{}{}",
        origin.trim_end_matches('/'),
        miackalvin_proto::routes::path(miackalvin_proto::routes::WEBHOOK_EXECUTE, &[&id, &token])
    )
}

/// Name a webhook gets by default ("Captain Hook" style, but our own).
pub const DEFAULT_WEBHOOK_NAME: &str = "Webhook";

/// Parse a slash-command / option name typed by the user into the allowed
/// `[a-z0-9_-]{1,32}` form.
pub fn command_name(input: &str) -> String {
    let mut out: String = input
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    out.truncate(32);
    out
}

/// Parse a comma/newline separated list, trimming and dropping empties.
pub fn split_list(s: &str) -> Vec<String> {
    s.split([',', '\n'])
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
        .collect()
}

// ── slash command editor ─────────────────────────────────────────────────

use miackalvin_proto::models::{CommandChoice, CommandOption, CommandOptionKind};
use miackalvin_proto::rest::NewCommand;

pub const OPTION_KINDS: &[(CommandOptionKind, &str)] = &[
    (CommandOptionKind::String, "Text"),
    (CommandOptionKind::Integer, "Integer"),
    (CommandOptionKind::Number, "Number"),
    (CommandOptionKind::Boolean, "True / false"),
    (CommandOptionKind::User, "User"),
    (CommandOptionKind::Channel, "Channel"),
    (CommandOptionKind::Role, "Role"),
    (CommandOptionKind::Attachment, "Attachment"),
    (CommandOptionKind::SubCommand, "Subcommand"),
];

/// Kinds that accept predefined choices.
pub fn has_choices(k: CommandOptionKind) -> bool {
    matches!(
        k,
        CommandOptionKind::String | CommandOptionKind::Integer | CommandOptionKind::Number
    )
}

/// `Label = value` per line → choices (numbers for numeric kinds).
pub fn parse_choices(kind: CommandOptionKind, text: &str) -> Result<Vec<CommandChoice>, String> {
    let mut out = vec![];
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (name, value) = match line.split_once('=') {
            Some((n, v)) => (n.trim(), v.trim()),
            None => (line, line),
        };
        if name.is_empty() || name.chars().count() > 100 {
            return Err(format!(
                "Choice “{line}” needs a label of 1–100 characters."
            ));
        }
        let value = match kind {
            CommandOptionKind::Integer => serde_json::Value::from(
                value
                    .parse::<i64>()
                    .map_err(|_| format!("“{value}” isn't an integer."))?,
            ),
            CommandOptionKind::Number => value
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(serde_json::Value::Number)
                .ok_or_else(|| format!("“{value}” isn't a number."))?,
            _ => serde_json::Value::String(value.to_string()),
        };
        out.push(CommandChoice {
            name: name.to_string(),
            value,
        });
    }
    if out.len() > 25 {
        return Err("At most 25 choices.".into());
    }
    Ok(out)
}

pub fn choices_text(choices: &[CommandChoice]) -> String {
    choices
        .iter()
        .map(|c| match &c.value {
            serde_json::Value::String(s) if *s == c.name => c.name.clone(),
            serde_json::Value::String(s) => format!("{} = {s}", c.name),
            v => format!("{} = {v}", c.name),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn check_option(o: &CommandOption, depth: usize) -> Result<(), String> {
    miackalvin_proto::validate::command_name(&o.name)
        .map_err(|e| format!("Option “{}”: name {e}.", o.name))?;
    if o.description.trim().is_empty() || o.description.chars().count() > 100 {
        return Err(format!(
            "Option “{}” needs a description (1–100 characters).",
            o.name
        ));
    }
    if o.kind == CommandOptionKind::SubCommand {
        if depth > 0 {
            return Err("Subcommands can't be nested.".into());
        }
        for s in &o.options {
            check_option(s, depth + 1)?;
        }
    } else if !o.options.is_empty() {
        return Err(format!(
            "Only subcommands can have nested options (“{}”).",
            o.name
        ));
    }
    Ok(())
}

/// Client-side validation of a command set before `PUT`.
pub fn validate_commands(cmds: &[NewCommand]) -> Result<(), String> {
    if cmds.len() > 100 {
        return Err("At most 100 commands.".into());
    }
    let mut names = std::collections::HashSet::new();
    for c in cmds {
        miackalvin_proto::validate::command_name(&c.name)
            .map_err(|e| format!("Command “/{}”: name {e}.", c.name))?;
        if !names.insert(c.name.clone()) {
            return Err(format!("Duplicate command “/{}”.", c.name));
        }
        if c.description.trim().is_empty() || c.description.chars().count() > 100 {
            return Err(format!(
                "“/{}” needs a description (1–100 characters).",
                c.name
            ));
        }
        if c.options.len() > 25 {
            return Err(format!("“/{}” has more than 25 options.", c.name));
        }
        let mut seen = std::collections::HashSet::new();
        let mut optional_seen = false;
        for o in &c.options {
            check_option(o, 0)?;
            if !seen.insert(o.name.clone()) {
                return Err(format!("“/{}” has two options named “{}”.", c.name, o.name));
            }
            if o.required && optional_seen && o.kind != CommandOptionKind::SubCommand {
                return Err(format!(
                    "“/{}”: required options must come before optional ones.",
                    c.name
                ));
            }
            optional_seen |= !o.required;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_choices_and_validation() {
        let c = parse_choices(CommandOptionKind::Integer, "One = 1\nTwo=2\n\n").unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].value, serde_json::json!(2));
        assert!(parse_choices(CommandOptionKind::Integer, "x = nope").is_err());
        let s = parse_choices(CommandOptionKind::String, "Red\nBlue = blue").unwrap();
        assert_eq!(choices_text(&s), "Red\nBlue = blue");
        let n = parse_choices(CommandOptionKind::Number, "Half = 0.5").unwrap();
        assert_eq!(n[0].value, serde_json::json!(0.5));

        let opt = |name: &str, required: bool| CommandOption {
            kind: CommandOptionKind::String,
            name: name.into(),
            description: "d".into(),
            required,
            choices: vec![],
            options: vec![],
        };
        let mut cmd = NewCommand {
            name: "roll".into(),
            description: "Roll dice".into(),
            options: vec![opt("sides", true), opt("count", false)],
            default_member_permissions: None,
        };
        assert!(validate_commands(std::slice::from_ref(&cmd)).is_ok());
        cmd.options.push(opt("late", true));
        assert!(
            validate_commands(std::slice::from_ref(&cmd)).is_err(),
            "required after optional"
        );
        cmd.options.pop();
        cmd.name = "Bad Name".into();
        assert!(validate_commands(std::slice::from_ref(&cmd)).is_err());
        cmd.name = "roll".into();
        assert!(
            validate_commands(&[cmd.clone(), cmd.clone()]).is_err(),
            "duplicates"
        );
        let mut sub = opt("add", false);
        sub.kind = CommandOptionKind::SubCommand;
        sub.options = vec![opt("item", true)];
        cmd.options = vec![sub.clone()];
        assert!(validate_commands(std::slice::from_ref(&cmd)).is_ok());
        let mut nested = sub.clone();
        nested.options = vec![sub];
        cmd.options = vec![nested];
        assert!(validate_commands(&[cmd]).is_err(), "nested subcommands");
    }

    #[test]
    fn durations() {
        assert_eq!(fmt_duration(0), "0s");
        assert_eq!(fmt_duration(45), "45s");
        assert_eq!(fmt_duration(90), "1m 30s");
        assert_eq!(fmt_duration(3_600), "1h");
        assert_eq!(fmt_duration(5_400), "1h 30m");
        assert_eq!(fmt_duration(604_800), "7d");
        assert_eq!(fmt_duration(90_061), "1d 1h");
        let now = chrono::Utc::now();
        assert_eq!(
            fmt_until(now + chrono::Duration::seconds(604_790), now),
            "in 6d 23h"
        );
        assert_eq!(
            fmt_until(now - chrono::Duration::seconds(5), now),
            "expired"
        );
    }

    #[test]
    fn emoji_names() {
        assert_eq!(emoji_name_from_file("party parrot!.gif"), "party_parrot");
        assert_eq!(emoji_name_from_file("x.png"), "x_");
        assert_eq!(emoji_name_from_file("ü.png"), "__");
        let long = format!("{}.png", "a".repeat(50));
        assert_eq!(emoji_name_from_file(&long).len(), 32);
        assert!(
            miackalvin_proto::validate::emoji_name(&emoji_name_from_file("party parrot!.gif"))
                .is_ok()
        );
    }

    #[test]
    fn upload_checks() {
        assert!(check_upload(UploadKind::Emoji, 1000, "image/png").is_ok());
        assert!(check_upload(UploadKind::Emoji, 10_000_000, "image/png").is_err());
        assert!(check_upload(UploadKind::Emoji, 100, "audio/wav").is_err());
        assert!(check_upload(UploadKind::Sound, 100, "audio/ogg").is_ok());
        assert!(
            check_upload(UploadKind::Sound, 100, "").is_ok(),
            "unknown type: server sniffs"
        );
        assert!(check_upload(UploadKind::Sticker, 100, "image/jpeg").is_err());
        assert!(check_upload(UploadKind::Sticker, 0, "image/png").is_err());
    }

    #[test]
    fn misc() {
        assert_eq!(
            webhook_url("https://chat.example/", "abc", "tok"),
            "https://chat.example/api/v1/webhooks/abc/tok"
        );
        assert_eq!(command_name(" Roll Dice! "), "roll-dice");
        assert_eq!(split_list("a, b,\n,c "), vec!["a", "b", "c"]);
        assert_eq!(uses_label(0), "No limit");
        assert_eq!(uses_label(5), "5 uses");
    }
}
