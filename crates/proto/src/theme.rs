//! Theme files (`.mtheme`): a whitelisted set of design tokens. Themes can only
//! set token *values* that pass strict validation, so a shared theme can never
//! inject CSS, URLs or script into the client.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeBase {
    #[default]
    Dark,
    Light,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Theme {
    /// Must be 1 for now.
    pub format: u32,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub base: ThemeBase,
    /// Token name (without `--`) → value. See [`TOKENS`].
    pub tokens: BTreeMap<String, String>,
    /// Optional background image as an uploaded asset key (never a remote URL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_key: Option<String>,
}

/// What kind of value a token accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// `#rgb`, `#rrggbb`, `#rrggbbaa`
    Color,
    /// `<n>px` / `<n>rem` (0-64)
    Length,
    /// Unitless number 0-4
    Number,
    /// Font family from the bundled safe list.
    Font,
    /// `<n>ms` 0-2000
    Duration,
    /// `linear-gradient(<deg>deg, <color>, <color>[, <color>])`
    Gradient,
}

/// The complete list of themeable tokens. The client's default stylesheet
/// defines every one of these as a CSS custom property.
pub const TOKENS: &[(&str, TokenKind)] = &[
    // surfaces
    ("bg-app", TokenKind::Color),
    ("bg-rail", TokenKind::Color),
    ("bg-sidebar", TokenKind::Color),
    ("bg-chat", TokenKind::Color),
    ("bg-elevated", TokenKind::Color),
    ("bg-input", TokenKind::Color),
    ("bg-hover", TokenKind::Color),
    ("bg-active", TokenKind::Color),
    ("bg-overlay", TokenKind::Color),
    ("bg-gradient", TokenKind::Gradient),
    // text
    ("text-normal", TokenKind::Color),
    ("text-muted", TokenKind::Color),
    ("text-faint", TokenKind::Color),
    ("text-heading", TokenKind::Color),
    ("text-link", TokenKind::Color),
    ("text-on-accent", TokenKind::Color),
    // accents
    ("accent", TokenKind::Color),
    ("accent-hover", TokenKind::Color),
    ("accent-soft", TokenKind::Color),
    ("accent-gradient", TokenKind::Gradient),
    ("success", TokenKind::Color),
    ("warning", TokenKind::Color),
    ("danger", TokenKind::Color),
    ("mention-bg", TokenKind::Color),
    ("mention-border", TokenKind::Color),
    ("status-online", TokenKind::Color),
    ("status-idle", TokenKind::Color),
    ("status-dnd", TokenKind::Color),
    ("status-offline", TokenKind::Color),
    ("border", TokenKind::Color),
    ("scrollbar", TokenKind::Color),
    ("code-bg", TokenKind::Color),
    ("spoiler-bg", TokenKind::Color),
    // shape
    ("radius-sm", TokenKind::Length),
    ("radius-md", TokenKind::Length),
    ("radius-lg", TokenKind::Length),
    ("radius-avatar", TokenKind::Length),
    ("space-unit", TokenKind::Length),
    ("font-size-base", TokenKind::Length),
    ("message-gap", TokenKind::Length),
    ("shadow-strength", TokenKind::Number),
    ("blur-strength", TokenKind::Length),
    ("saturation", TokenKind::Number),
    // type
    ("font-body", TokenKind::Font),
    ("font-heading", TokenKind::Font),
    ("font-code", TokenKind::Font),
    // motion
    ("motion-fast", TokenKind::Duration),
    ("motion-normal", TokenKind::Duration),
];

/// Fonts a theme may reference (bundled with the client).
pub const SAFE_FONTS: &[&str] = &[
    "Inter",
    "system-ui",
    "Nunito",
    "JetBrains Mono",
    "Fira Code",
    "Atkinson Hyperlegible",
    "OpenDyslexic",
    "Space Grotesk",
    "Lexend",
    "serif",
    "sans-serif",
    "monospace",
];

pub fn token_kind(name: &str) -> Option<TokenKind> {
    TOKENS.iter().find(|(n, _)| *n == name).map(|(_, k)| *k)
}

fn is_hex_color(v: &str) -> bool {
    let Some(h) = v.strip_prefix('#') else {
        return false;
    };
    matches!(h.len(), 3 | 4 | 6 | 8) && h.chars().all(|c| c.is_ascii_hexdigit())
}

fn number_with_unit(v: &str, unit: &str, max: f32) -> bool {
    v.strip_suffix(unit)
        .and_then(|n| n.parse::<f32>().ok())
        .is_some_and(|n| n.is_finite() && (0.0..=max).contains(&n))
}

fn is_gradient(v: &str) -> bool {
    let Some(inner) = v
        .strip_prefix("linear-gradient(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if !(3..=4).contains(&parts.len()) {
        return false;
    }
    number_with_unit(parts[0], "deg", 360.0) && parts[1..].iter().all(|c| is_hex_color(c))
}

/// Validate a single token value.
pub fn validate_token(name: &str, value: &str) -> Result<(), String> {
    let kind = token_kind(name).ok_or_else(|| format!("unknown token `{name}`"))?;
    let v = value.trim();
    let ok = match kind {
        TokenKind::Color => is_hex_color(v),
        TokenKind::Length => number_with_unit(v, "px", 64.0) || number_with_unit(v, "rem", 4.0),
        TokenKind::Number => v
            .parse::<f32>()
            .is_ok_and(|n| n.is_finite() && (0.0..=4.0).contains(&n)),
        TokenKind::Font => SAFE_FONTS.contains(&v),
        TokenKind::Duration => number_with_unit(v, "ms", 2000.0),
        TokenKind::Gradient => is_gradient(v),
    };
    if ok {
        Ok(())
    } else {
        Err(format!("invalid value for `{name}`: {kind:?} expected"))
    }
}

impl Theme {
    pub const MAX_JSON_BYTES: usize = 16 * 1024;

    /// Validate every token; returns all problems found.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();
        if self.format != 1 {
            errs.push("unsupported theme format".into());
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 64 {
            errs.push("name must be 1-64 characters".into());
        }
        if self.author.chars().count() > 64 {
            errs.push("author must be at most 64 characters".into());
        }
        if self.tokens.len() > TOKENS.len() {
            errs.push("too many tokens".into());
        }
        for (k, v) in &self.tokens {
            if let Err(e) = validate_token(k, v) {
                errs.push(e);
            }
        }
        if let Some(k) = &self.background_key
            && !crate::validate::is_safe_storage_key(k)
        {
            errs.push("invalid background key".into());
        }
        if errs.is_empty() { Ok(()) } else { Err(errs) }
    }

    /// Parse a `.mtheme` file and validate it.
    pub fn from_json(s: &str) -> Result<Self, Vec<String>> {
        if s.len() > Self::MAX_JSON_BYTES {
            return Err(vec!["theme file too large".into()]);
        }
        let t: Theme = serde_json::from_str(s).map_err(|e| vec![e.to_string()])?;
        t.validate()?;
        Ok(t)
    }

    /// Render as CSS custom property declarations (`--name: value;`). Only
    /// validated tokens are emitted, so the output is safe to inject into a
    /// `style` attribute.
    pub fn to_css_vars(&self) -> String {
        let mut out = String::new();
        for (k, v) in &self.tokens {
            if validate_token(k, v).is_ok() {
                out.push_str("--");
                out.push_str(k);
                out.push(':');
                out.push_str(v.trim());
                out.push(';');
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(tokens: &[(&str, &str)]) -> Theme {
        Theme {
            format: 1,
            name: "Test".into(),
            author: String::new(),
            base: ThemeBase::Dark,
            tokens: tokens
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
            background_key: None,
        }
    }

    #[test]
    fn accepts_valid_tokens() {
        let t = theme(&[
            ("accent", "#ff00aa"),
            ("radius-md", "8px"),
            ("font-body", "Inter"),
            ("motion-fast", "120ms"),
            (
                "bg-gradient",
                "linear-gradient(135deg, #111, #222222, #333333ff)",
            ),
            ("saturation", "1.2"),
        ]);
        assert!(t.validate().is_ok());
        assert!(t.to_css_vars().contains("--accent:#ff00aa;"));
    }

    #[test]
    fn rejects_injection() {
        for (k, v) in [
            ("accent", "red;} body{display:none"),
            ("accent", "url(https://evil)"),
            ("font-body", "Comic Sans'; @import"),
            ("bg-gradient", "linear-gradient(1deg, #fff, url(x))"),
            ("radius-md", "expression(alert(1))"),
            ("nope", "#fff"),
        ] {
            assert!(validate_token(k, v).is_err(), "{k}={v} should fail");
        }
        let t = theme(&[("accent", "#fff;x:y")]);
        assert!(t.validate().is_err());
        assert_eq!(t.to_css_vars(), "");
    }
}
