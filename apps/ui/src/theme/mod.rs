//! Theming engine.
//!
//! All styling runs on CSS custom properties. `styles/tokens.css` defines
//! every token of [`miackalvin_proto::theme::TOKENS`] for the default theme;
//! switching themes writes [`Theme::to_css_vars`] (only validated values)
//! into the `style` attribute of `<html>`, plus a few appearance
//! variables/attributes (font scale, density, reduced motion, saturation).

pub mod builtin;
pub mod color;

use color::{Rgba, readable_on};
use miackalvin_proto::models::UserSettings;
use miackalvin_proto::theme::{TOKENS, Theme, ThemeBase, TokenKind, token_kind};

/// User-adjustable appearance (synced via `UserSettings`, cached locally).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Appearance {
    pub theme: Theme,
    /// Built-in theme id, or `None` for a custom/imported theme.
    pub theme_id: Option<String>,
    pub font_scale: f32,
    pub compact: bool,
    pub reduced_motion: bool,
    pub saturation: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: builtin::default_theme(),
            theme_id: Some("midnight".into()),
            font_scale: 1.0,
            compact: false,
            reduced_motion: false,
            saturation: 1.0,
        }
    }
}

pub const FONT_SCALE_MIN: f32 = 0.8;
pub const FONT_SCALE_MAX: f32 = 1.4;

impl Appearance {
    /// First run: honour `prefers-color-scheme` / `prefers-reduced-motion`.
    pub fn first_run(prefers_light: bool, prefers_reduced_motion: bool) -> Self {
        let id = if prefers_light {
            "daylight"
        } else {
            "midnight"
        };
        let theme = builtin::by_id(id)
            .map(|b| b.theme())
            .unwrap_or_else(builtin::default_theme);
        Self {
            theme,
            theme_id: Some(id.into()),
            reduced_motion: prefers_reduced_motion,
            ..Default::default()
        }
    }

    /// Read the synced settings blob.
    pub fn from_settings(s: &UserSettings) -> Option<Self> {
        let theme = s.theme.clone()?;
        let theme = complete(theme);
        let theme_id = s
            .extra
            .get("theme_id")
            .and_then(|v| v.as_str())
            .filter(|id| builtin::by_id(id).is_some())
            .map(str::to_string)
            .or_else(|| builtin::identify(&theme).map(str::to_string));
        Some(Self {
            theme,
            theme_id,
            font_scale: s
                .font_scale
                .unwrap_or(1.0)
                .clamp(FONT_SCALE_MIN, FONT_SCALE_MAX),
            compact: s.compact_mode,
            reduced_motion: s.reduced_motion,
            saturation: s
                .extra
                .get("saturation")
                .and_then(|v| v.as_f64())
                .map(|v| (v as f32).clamp(0.0, 2.0))
                .unwrap_or(1.0),
        })
    }

    /// Write into the synced settings blob.
    pub fn write_settings(&self, s: &mut UserSettings) {
        s.theme = Some(self.theme.clone());
        s.compact_mode = self.compact;
        s.font_scale = Some(self.font_scale);
        s.reduced_motion = self.reduced_motion;
        match &self.theme_id {
            Some(id) => {
                s.extra
                    .insert("theme_id".into(), serde_json::Value::String(id.clone()));
            }
            None => {
                s.extra.remove("theme_id");
            }
        }
        if let Some(n) = serde_json::Number::from_f64(self.saturation as f64) {
            s.extra
                .insert("saturation".into(), serde_json::Value::Number(n));
        }
    }

    /// Inline style for `<html>`: token values + appearance variables.
    pub fn root_style(&self) -> String {
        let mut css = self.theme.to_css_vars();
        css.push_str(&format!(
            "--font-scale:{:.3};--user-saturation:{:.2};",
            self.font_scale.clamp(FONT_SCALE_MIN, FONT_SCALE_MAX),
            self.saturation.clamp(0.0, 2.0)
        ));
        css
    }

    /// Data attributes for `<html>`.
    pub fn root_attrs(&self) -> Vec<(&'static str, String)> {
        vec![
            (
                "data-theme-base",
                match self.theme.base {
                    ThemeBase::Dark => "dark".into(),
                    ThemeBase::Light => "light".into(),
                },
            ),
            (
                "data-density",
                if self.compact { "compact" } else { "cozy" }.into(),
            ),
            (
                "data-reduced-motion",
                if self.reduced_motion { "true" } else { "false" }.into(),
            ),
            (
                "data-saturation",
                if (self.saturation - 1.0).abs() < 0.01 {
                    "normal".into()
                } else {
                    "custom".into()
                },
            ),
        ]
    }
}

/// Fill tokens missing from an imported theme from the matching base theme,
/// and drop invalid values.
pub fn complete(mut theme: Theme) -> Theme {
    let base = match theme.base {
        ThemeBase::Dark => builtin::default_theme(),
        ThemeBase::Light => builtin::by_id("daylight")
            .map(|b| b.theme())
            .unwrap_or_else(builtin::default_theme),
    };
    theme
        .tokens
        .retain(|k, v| miackalvin_proto::theme::validate_token(k, v).is_ok());
    for (k, v) in base.tokens {
        theme.tokens.entry(k).or_insert(v);
    }
    theme
}

/// Parse and validate a `.mtheme` file.
pub fn import(json: &str) -> Result<Theme, Vec<String>> {
    Theme::from_json(json).map(complete)
}

/// Serialise for download as `.mtheme`.
pub fn export(theme: &Theme) -> String {
    serde_json::to_string_pretty(theme).unwrap_or_default()
}

/// File name for an exported theme.
pub fn export_filename(theme: &Theme) -> String {
    let slug: String = theme
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    format!("{}.mtheme", if slug.is_empty() { "theme" } else { &slug })
}

/// Recolour the accent family from one colour (quick picker).
pub fn with_accent(theme: &Theme, hex: &str) -> Option<Theme> {
    let a = Rgba::parse(hex)?.with_alpha(255);
    let white = Rgba::parse("#ffffff")?;
    let black = Rgba::parse("#000000")?;
    let hover = if theme.base == ThemeBase::Dark {
        a.mix(white, 0.15)
    } else {
        a.mix(black, 0.12)
    };
    let mut t = theme.clone();
    let set = |t: &mut Theme, k: &str, v: String| {
        t.tokens.insert(k.to_string(), v);
    };
    set(&mut t, "accent", a.to_hex6());
    set(&mut t, "accent-hover", hover.to_hex6());
    set(&mut t, "accent-soft", a.with_alpha(0x2e).to_hex());
    set(
        &mut t,
        "accent-gradient",
        format!(
            "linear-gradient(135deg, {}, {})",
            a.to_hex6(),
            hover.mix(white, 0.1).to_hex6()
        ),
    );
    set(&mut t, "text-on-accent", readable_on(a).to_hex6());
    Some(t)
}

/// Accent presets for the quick picker.
pub const ACCENT_PRESETS: &[&str] = &[
    "#7565ff", "#3b82f6", "#06b6d4", "#10b981", "#84cc16", "#f59e0b", "#f97316", "#ef4444",
    "#ec4899", "#a855f7",
];

/// Token groups for the theme editor.
pub const GROUPS: &[(&str, &[&str])] = &[
    (
        "Surfaces",
        &[
            "bg-app",
            "bg-rail",
            "bg-sidebar",
            "bg-chat",
            "bg-elevated",
            "bg-input",
            "bg-hover",
            "bg-active",
            "bg-overlay",
            "bg-gradient",
        ],
    ),
    (
        "Text",
        &[
            "text-normal",
            "text-muted",
            "text-faint",
            "text-heading",
            "text-link",
            "text-on-accent",
        ],
    ),
    (
        "Accent",
        &[
            "accent",
            "accent-hover",
            "accent-soft",
            "accent-gradient",
            "mention-bg",
            "mention-border",
        ],
    ),
    (
        "Status",
        &[
            "success",
            "warning",
            "danger",
            "status-online",
            "status-idle",
            "status-dnd",
            "status-offline",
        ],
    ),
    ("Details", &["border", "scrollbar", "code-bg", "spoiler-bg"]),
    (
        "Shape & spacing",
        &[
            "radius-sm",
            "radius-md",
            "radius-lg",
            "radius-avatar",
            "space-unit",
            "font-size-base",
            "message-gap",
            "shadow-strength",
            "blur-strength",
            "saturation",
        ],
    ),
    ("Typography", &["font-body", "font-heading", "font-code"]),
    ("Motion", &["motion-fast", "motion-normal"]),
];

/// Human label for a token.
pub fn token_label(name: &str) -> String {
    let fixed = match name {
        "bg-app" => "App background",
        "bg-rail" => "Server rail",
        "bg-sidebar" => "Sidebar",
        "bg-chat" => "Chat background",
        "bg-elevated" => "Elevated surfaces",
        "bg-input" => "Inputs",
        "bg-hover" => "Hover",
        "bg-active" => "Selected",
        "bg-overlay" => "Modal backdrop",
        "bg-gradient" => "Chat gradient",
        "text-on-accent" => "Text on accent",
        "accent-soft" => "Accent (soft)",
        "accent-gradient" => "Accent gradient",
        "mention-bg" => "Mention highlight",
        "mention-border" => "Mention bar",
        "code-bg" => "Code blocks",
        "spoiler-bg" => "Spoilers",
        "radius-avatar" => "Avatar roundness",
        "space-unit" => "Spacing unit",
        "font-size-base" => "Base font size",
        "message-gap" => "Gap between messages",
        "shadow-strength" => "Shadow strength",
        "blur-strength" => "Glass blur",
        "font-body" => "Body font",
        "font-heading" => "Heading font",
        "font-code" => "Code font",
        "motion-fast" => "Fast transitions",
        "motion-normal" => "Normal transitions",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.into();
    }
    let mut s: String = name.replace('-', " ");
    if let Some(f) = s.get_mut(0..1) {
        f.make_ascii_uppercase();
    }
    s
}

/// Slider bounds (min, max, step, unit) for numeric token kinds.
pub fn numeric_range(name: &str) -> Option<(f32, f32, f32, &'static str)> {
    let kind = token_kind(name)?;
    Some(match kind {
        TokenKind::Length => match name {
            "font-size-base" => (12.0, 20.0, 1.0, "px"),
            "space-unit" => (2.0, 8.0, 1.0, "px"),
            "radius-avatar" => (0.0, 64.0, 1.0, "px"),
            "blur-strength" => (0.0, 40.0, 1.0, "px"),
            "message-gap" => (0.0, 32.0, 1.0, "px"),
            _ => (0.0, 32.0, 1.0, "px"),
        },
        TokenKind::Number => match name {
            "saturation" => (0.0, 2.0, 0.05, ""),
            _ => (0.0, 2.0, 0.05, ""),
        },
        TokenKind::Duration => (0.0, 600.0, 10.0, "ms"),
        _ => return None,
    })
}

/// Parse the numeric part of a token value ("12px" → 12).
pub fn numeric_value(value: &str) -> Option<f32> {
    let v = value.trim();
    let n = v
        .trim_end_matches("px")
        .trim_end_matches("rem")
        .trim_end_matches("ms");
    n.parse().ok()
}

/// Gradient stops `(angle, colours)` from a gradient token.
pub fn parse_gradient(value: &str) -> Option<(f32, Vec<String>)> {
    let inner = value
        .trim()
        .strip_prefix("linear-gradient(")?
        .strip_suffix(')')?;
    let mut parts = inner.split(',').map(str::trim);
    let angle = parts.next()?.strip_suffix("deg")?.parse().ok()?;
    let colors: Vec<String> = parts.map(str::to_string).collect();
    (2..=3).contains(&colors.len()).then_some((angle, colors))
}

pub fn format_gradient(angle: f32, colors: &[String]) -> String {
    format!(
        "linear-gradient({}deg, {})",
        angle.round(),
        colors.join(", ")
    )
}

/// All token names (editor iteration order follows [`GROUPS`]).
pub fn all_tokens() -> impl Iterator<Item = &'static str> {
    TOKENS.iter().map(|(n, _)| *n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_cover_every_token_once() {
        let mut seen: Vec<&str> = GROUPS.iter().flat_map(|(_, t)| t.iter().copied()).collect();
        seen.sort();
        let mut all: Vec<&str> = all_tokens().collect();
        all.sort();
        assert_eq!(seen, all);
    }

    #[test]
    fn root_style_is_validated_css() {
        let mut a = Appearance {
            font_scale: 9.0,
            ..Default::default()
        };
        a.theme
            .tokens
            .insert("accent".into(), "red;}body{display:none".into());
        let css = a.root_style();
        assert!(!css.contains("display:none"), "invalid token dropped");
        assert!(css.contains("--font-scale:1.400;"), "clamped");
        assert!(css.contains("--bg-chat:#151a25;"));
        let attrs = a.root_attrs();
        assert!(attrs.contains(&("data-density", "cozy".to_string())));
    }

    #[test]
    fn settings_roundtrip() {
        let mut a = Appearance::first_run(true, true);
        assert_eq!(a.theme_id.as_deref(), Some("daylight"));
        assert!(a.reduced_motion);
        a.compact = true;
        a.saturation = 0.5;
        let mut s = UserSettings::default();
        a.write_settings(&mut s);
        let back = Appearance::from_settings(&s).unwrap();
        assert_eq!(back, a);
        assert!(Appearance::from_settings(&UserSettings::default()).is_none());
    }

    #[test]
    fn import_export_and_partial_themes() {
        let t = builtin::by_id("aurora").unwrap().theme();
        let json = export(&t);
        assert_eq!(import(&json).unwrap(), t);
        assert_eq!(export_filename(&t), "aurora.mtheme");
        // partial theme is completed from its base
        let partial =
            r##"{"format":1,"name":"Mine","base":"light","tokens":{"accent":"#ff0066"}}"##;
        let p = import(partial).unwrap();
        assert_eq!(p.tokens.len(), TOKENS.len());
        assert_eq!(p.tokens["accent"], "#ff0066");
        assert_eq!(p.tokens["bg-chat"], "#ffffff", "from Daylight");
        // injection attempts are rejected
        let evil = r##"{"format":1,"name":"x","tokens":{"accent":"url(https://x)"}}"##;
        assert!(import(evil).is_err());
        assert!(import("not json").is_err());
    }

    #[test]
    fn accent_quick_pick() {
        let t = with_accent(&builtin::default_theme(), "#ffd60a").unwrap();
        assert_eq!(t.tokens["accent"], "#ffd60a");
        assert_eq!(t.tokens["text-on-accent"], "#0a0c12", "dark text on yellow");
        assert!(t.validate().is_ok());
        assert!(with_accent(&t, "nope").is_none());
    }

    #[test]
    fn token_helpers() {
        assert_eq!(token_label("bg-chat"), "Chat background");
        assert_eq!(token_label("danger"), "Danger");
        assert_eq!(numeric_value("12px"), Some(12.0));
        assert_eq!(numeric_value("120ms"), Some(120.0));
        assert!(numeric_range("radius-md").is_some());
        assert!(numeric_range("accent").is_none());
        let (a, c) = parse_gradient("linear-gradient(135deg, #111, #222)").unwrap();
        assert_eq!(a, 135.0);
        assert_eq!(c, vec!["#111", "#222"]);
        assert_eq!(
            format_gradient(90.4, &c),
            "linear-gradient(90deg, #111, #222)"
        );
    }
}
