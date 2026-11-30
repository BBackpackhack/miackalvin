//! Slash commands: matching `/name` against the guild's commands and turning
//! the option form into `InteractionOptionValue`s for `POST /interactions`.

use miackalvin_proto::models::{
    ApplicationCommand, CommandOption, CommandOptionKind, InteractionOptionValue,
};
use serde_json::Value;
use std::collections::HashMap;

/// Commands whose name matches the typed prefix, best first.
pub fn matching<'a>(
    commands: &'a [ApplicationCommand],
    query: &str,
    limit: usize,
) -> Vec<&'a ApplicationCommand> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<(u8, &ApplicationCommand)> = commands
        .iter()
        .filter_map(|c| {
            let n = c.name.to_lowercase();
            if n == q {
                Some((0, c))
            } else if n.starts_with(&q) {
                Some((1, c))
            } else if n.contains(&q) || c.description.to_lowercase().contains(&q) {
                Some((2, c))
            } else {
                None
            }
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.name.cmp(&b.1.name)));
    out.into_iter().take(limit).map(|(_, c)| c).collect()
}

/// The sub-commands of a command (empty for plain commands).
pub fn subcommands(cmd: &ApplicationCommand) -> Vec<&CommandOption> {
    cmd.options
        .iter()
        .filter(|o| o.kind == CommandOptionKind::SubCommand)
        .collect()
}

/// The option fields to show for `cmd` (inside `sub` when given).
pub fn fields<'a>(cmd: &'a ApplicationCommand, sub: Option<&str>) -> Vec<&'a CommandOption> {
    match sub {
        Some(s) => cmd
            .options
            .iter()
            .find(|o| o.kind == CommandOptionKind::SubCommand && o.name == s)
            .map(|o| o.options.iter().collect())
            .unwrap_or_default(),
        None => cmd
            .options
            .iter()
            .filter(|o| o.kind != CommandOptionKind::SubCommand)
            .collect(),
    }
}

fn convert(opt: &CommandOption, raw: &str) -> Result<Option<Value>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return if opt.required {
            Err("required".into())
        } else {
            Ok(None)
        };
    }
    if !opt.choices.is_empty() {
        // The form stores the choice value's JSON encoding.
        let v: Value = serde_json::from_str(raw).unwrap_or(Value::String(raw.to_string()));
        return if opt.choices.iter().any(|c| c.value == v) {
            Ok(Some(v))
        } else {
            Err("pick one of the choices".into())
        };
    }
    let v = match opt.kind {
        CommandOptionKind::String => {
            if raw.chars().count() > 6000 {
                return Err("too long".into());
            }
            Value::String(raw.to_string())
        }
        CommandOptionKind::Integer => raw
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| "must be a whole number".to_string())?,
        CommandOptionKind::Number => {
            let n: f64 = raw.parse().map_err(|_| "must be a number".to_string())?;
            serde_json::Number::from_f64(n)
                .map(Value::Number)
                .ok_or_else(|| "must be a finite number".to_string())?
        }
        CommandOptionKind::Boolean => match raw {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return Err("must be true or false".into()),
        },
        CommandOptionKind::User
        | CommandOptionKind::Channel
        | CommandOptionKind::Role
        | CommandOptionKind::Attachment => {
            let id: uuid::Uuid = raw.parse().map_err(|_| "pick a value".to_string())?;
            Value::String(id.to_string())
        }
        CommandOptionKind::SubCommand => return Ok(None),
    };
    Ok(Some(v))
}

/// Build the interaction options from the form (`values` keyed by option
/// name). Errors are `(option name, message)`.
pub fn build(
    cmd: &ApplicationCommand,
    sub: Option<&str>,
    values: &HashMap<String, String>,
) -> Result<Vec<InteractionOptionValue>, Vec<(String, String)>> {
    if !subcommands(cmd).is_empty() && sub.is_none() {
        return Err(vec![("subcommand".into(), "pick a sub-command".into())]);
    }
    let mut errors = vec![];
    let mut out = vec![];
    for opt in fields(cmd, sub) {
        let raw = values.get(&opt.name).map(String::as_str).unwrap_or("");
        match convert(opt, raw) {
            Ok(Some(value)) => out.push(InteractionOptionValue {
                name: opt.name.clone(),
                value,
                options: vec![],
            }),
            Ok(None) => {}
            Err(e) => errors.push((opt.name.clone(), e)),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(match sub {
        Some(s) => vec![InteractionOptionValue {
            name: s.to_string(),
            value: Value::Null,
            options: out,
        }],
        None => out,
    })
}

/// Typed text `"/name"` (no arguments yet) → the command name prefix.
pub fn typed_name(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('/')?;
    (!rest.contains(char::is_whitespace)).then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_proto::models::CommandChoice;

    fn opt(kind: CommandOptionKind, name: &str, required: bool) -> CommandOption {
        CommandOption {
            kind,
            name: name.into(),
            description: String::new(),
            required,
            choices: vec![],
            options: vec![],
        }
    }

    fn cmd(name: &str, options: Vec<CommandOption>) -> ApplicationCommand {
        ApplicationCommand {
            id: miackalvin_proto::CommandId(uuid::Uuid::from_u128(name.len() as u128)),
            application_id: miackalvin_proto::UserId(uuid::Uuid::from_u128(9)),
            guild_id: None,
            name: name.into(),
            description: format!("{name} things"),
            options,
            default_member_permissions: None,
        }
    }

    #[test]
    fn matching_and_typed() {
        let cmds = vec![
            cmd("roll", vec![]),
            cmd("remind", vec![]),
            cmd("poll", vec![]),
        ];
        let m: Vec<&str> = matching(&cmds, "r", 5)
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(m, vec!["remind", "roll"]);
        assert_eq!(matching(&cmds, "roll", 5)[0].name, "roll");
        assert_eq!(matching(&cmds, "oll", 5).len(), 2);
        assert_eq!(typed_name("/ro"), Some("ro"));
        assert_eq!(typed_name("/"), Some(""));
        assert_eq!(typed_name("/roll 2"), None);
        assert_eq!(typed_name("roll"), None);
    }

    #[test]
    fn builds_typed_values() {
        let c = cmd(
            "roll",
            vec![
                opt(CommandOptionKind::Integer, "sides", true),
                opt(CommandOptionKind::Number, "bias", false),
                opt(CommandOptionKind::Boolean, "secret", false),
                opt(CommandOptionKind::String, "label", false),
                opt(CommandOptionKind::User, "for", false),
            ],
        );
        let mut v = HashMap::new();
        v.insert("sides".to_string(), "20".to_string());
        v.insert("bias".to_string(), "0.5".to_string());
        v.insert("secret".to_string(), "true".to_string());
        v.insert("label".to_string(), "  hi ".to_string());
        let uid = uuid::Uuid::from_u128(77);
        v.insert("for".to_string(), uid.to_string());
        let out = build(&c, None, &v).unwrap();
        let vals: Vec<(&str, Value)> = out
            .iter()
            .map(|o| (o.name.as_str(), o.value.clone()))
            .collect();
        assert_eq!(
            vals,
            vec![
                ("sides", Value::from(20)),
                ("bias", serde_json::json!(0.5)),
                ("secret", Value::Bool(true)),
                ("label", Value::String("hi".into())),
                ("for", Value::String(uid.to_string())),
            ]
        );
    }

    #[test]
    fn validation_errors() {
        let c = cmd(
            "x",
            vec![
                opt(CommandOptionKind::Integer, "n", true),
                opt(CommandOptionKind::Channel, "where", false),
            ],
        );
        let mut v = HashMap::new();
        assert_eq!(build(&c, None, &v).unwrap_err()[0].0, "n");
        v.insert("n".into(), "1.5".into());
        v.insert("where".into(), "general".into());
        let errs = build(&c, None, &v).unwrap_err();
        assert_eq!(errs.len(), 2);
        v.insert("n".into(), "2".into());
        v.insert("where".into(), String::new());
        assert_eq!(
            build(&c, None, &v).unwrap().len(),
            1,
            "optional empty skipped"
        );
    }

    #[test]
    fn choices_and_subcommands() {
        let mut color = opt(CommandOptionKind::String, "color", true);
        color.choices = vec![
            CommandChoice {
                name: "Red".into(),
                value: Value::String("red".into()),
            },
            CommandChoice {
                name: "Ten".into(),
                value: Value::from(10),
            },
        ];
        let mut sub = opt(CommandOptionKind::SubCommand, "paint", false);
        sub.options = vec![color];
        let c = cmd(
            "art",
            vec![sub, opt(CommandOptionKind::SubCommand, "erase", false)],
        );
        assert_eq!(subcommands(&c).len(), 2);
        assert!(build(&c, None, &HashMap::new()).is_err());
        let mut v = HashMap::new();
        v.insert("color".into(), "\"red\"".into());
        let out = build(&c, Some("paint"), &v).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "paint");
        assert_eq!(out[0].options[0].value, Value::String("red".into()));
        v.insert("color".into(), "10".into());
        assert_eq!(
            build(&c, Some("paint"), &v).unwrap()[0].options[0].value,
            Value::from(10)
        );
        v.insert("color".into(), "\"blue\"".into());
        assert!(build(&c, Some("paint"), &v).is_err());
        assert!(
            build(&c, Some("erase"), &HashMap::new()).unwrap()[0]
                .options
                .is_empty()
        );
        assert_eq!(fields(&c, Some("paint")).len(), 1);
        assert!(fields(&c, None).is_empty());
    }
}
