//! Built-in themes. Every theme defines every token in
//! [`miackalvin_proto::theme::TOKENS`]; `styles/tokens.css` mirrors
//! [`MIDNIGHT`] as the CSS default so the first paint matches.
//!
//! The built-ins are deliberately flat: their `bg-gradient` and
//! `accent-gradient` tokens use identical stops (the token format requires a
//! `linear-gradient(..)`), so only user themes add real gradients.

use miackalvin_proto::theme::{Theme, ThemeBase};

pub struct BuiltinTheme {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub base: ThemeBase,
    /// Base token set this theme starts from (then `tokens` override it).
    pub parent: Option<&'static [(&'static str, &'static str)]>,
    pub tokens: &'static [(&'static str, &'static str)],
}

impl BuiltinTheme {
    pub fn theme(&self) -> Theme {
        let mut map = std::collections::BTreeMap::new();
        if let Some(p) = self.parent {
            for (k, v) in p {
                map.insert((*k).to_string(), (*v).to_string());
            }
        }
        for (k, v) in self.tokens {
            map.insert((*k).to_string(), (*v).to_string());
        }
        Theme {
            format: 1,
            name: self.name.to_string(),
            author: "Miackalvin".into(),
            base: self.base,
            tokens: map,
            background_key: None,
        }
    }
}

/// The default dark theme: deep ink-blue surfaces, violet accent.
pub const MIDNIGHT: &[(&str, &str)] = &[
    ("bg-app", "#0a0c13"),
    ("bg-rail", "#0d1018"),
    ("bg-sidebar", "#11151f"),
    ("bg-chat", "#151a25"),
    ("bg-elevated", "#1b2130"),
    ("bg-input", "#1e2433"),
    ("bg-hover", "#222939"),
    ("bg-active", "#2a3246"),
    ("bg-overlay", "#05070cb8"),
    ("bg-gradient", "linear-gradient(160deg, #151a25, #151a25)"),
    ("text-normal", "#dde2ee"),
    ("text-muted", "#9aa3b9"),
    ("text-faint", "#6f788e"),
    ("text-heading", "#f4f6fb"),
    ("text-link", "#7cc4ff"),
    ("text-on-accent", "#ffffff"),
    ("accent", "#7565ff"),
    ("accent-hover", "#8a7cff"),
    ("accent-soft", "#7565ff2e"),
    (
        "accent-gradient",
        "linear-gradient(135deg, #7565ff, #7565ff)",
    ),
    ("success", "#3ecf8e"),
    ("warning", "#f5b84a"),
    ("danger", "#f2545b"),
    ("mention-bg", "#f5b84a1c"),
    ("mention-border", "#f5b84a"),
    ("status-online", "#3ecf8e"),
    ("status-idle", "#f5b84a"),
    ("status-dnd", "#f2545b"),
    ("status-offline", "#6f788e"),
    ("border", "#ffffff14"),
    ("scrollbar", "#ffffff22"),
    ("code-bg", "#0e121b"),
    ("spoiler-bg", "#2a3246"),
    ("radius-sm", "6px"),
    ("radius-md", "10px"),
    ("radius-lg", "16px"),
    ("radius-avatar", "64px"),
    ("space-unit", "4px"),
    ("font-size-base", "15px"),
    ("message-gap", "14px"),
    ("shadow-strength", "1"),
    ("blur-strength", "18px"),
    ("saturation", "1"),
    ("font-body", "Inter"),
    ("font-heading", "Inter"),
    ("font-code", "JetBrains Mono"),
    ("motion-fast", "120ms"),
    ("motion-normal", "200ms"),
];

const DAYLIGHT: &[(&str, &str)] = &[
    ("bg-app", "#e9edf5"),
    ("bg-rail", "#dfe4ee"),
    ("bg-sidebar", "#f1f3f8"),
    ("bg-chat", "#ffffff"),
    ("bg-elevated", "#ffffff"),
    ("bg-input", "#eceff6"),
    ("bg-hover", "#e6eaf3"),
    ("bg-active", "#d9dfec"),
    ("bg-overlay", "#0b0d1466"),
    ("bg-gradient", "linear-gradient(160deg, #ffffff, #ffffff)"),
    ("text-normal", "#1d2433"),
    ("text-muted", "#566075"),
    ("text-faint", "#7f889b"),
    ("text-heading", "#0d1220"),
    ("text-link", "#1f5fd6"),
    ("text-on-accent", "#ffffff"),
    ("accent", "#5443f0"),
    ("accent-hover", "#4434dc"),
    ("accent-soft", "#5443f01f"),
    (
        "accent-gradient",
        "linear-gradient(135deg, #5443f0, #5443f0)",
    ),
    ("success", "#0f8f5d"),
    ("warning", "#a86f00"),
    ("danger", "#cc2f3f"),
    ("mention-bg", "#f5b84a33"),
    ("mention-border", "#c98a0c"),
    ("status-online", "#14a46c"),
    ("status-idle", "#d39a12"),
    ("status-dnd", "#d93848"),
    ("status-offline", "#8a93a6"),
    ("border", "#0d122017"),
    ("scrollbar", "#0d122029"),
    ("code-bg", "#f1f3f8"),
    ("spoiler-bg", "#cfd6e4"),
    ("shadow-strength", "0.55"),
];

const AMOLED: &[(&str, &str)] = &[
    ("bg-app", "#000000"),
    ("bg-rail", "#000000"),
    ("bg-sidebar", "#050506"),
    ("bg-chat", "#000000"),
    ("bg-elevated", "#0e0e10"),
    ("bg-input", "#111114"),
    ("bg-hover", "#141417"),
    ("bg-active", "#1e1e23"),
    ("bg-overlay", "#000000cc"),
    ("bg-gradient", "linear-gradient(180deg, #000000, #000000)"),
    ("text-normal", "#e7e7ea"),
    ("text-muted", "#a2a2aa"),
    ("text-faint", "#6e6e78"),
    ("text-heading", "#ffffff"),
    ("accent", "#8b7dff"),
    ("accent-hover", "#7f70f5"),
    ("accent-soft", "#8b7dff2b"),
    (
        "accent-gradient",
        "linear-gradient(135deg, #8b7dff, #8b7dff)",
    ),
    ("border", "#ffffff12"),
    ("code-bg", "#0a0a0c"),
    ("spoiler-bg", "#1e1e23"),
    ("shadow-strength", "0.4"),
];

const HIGH_CONTRAST: &[(&str, &str)] = &[
    ("bg-app", "#000000"),
    ("bg-rail", "#000000"),
    ("bg-sidebar", "#000000"),
    ("bg-chat", "#000000"),
    ("bg-elevated", "#0a0a0a"),
    ("bg-input", "#000000"),
    ("bg-hover", "#1f1f1f"),
    ("bg-active", "#333333"),
    ("bg-overlay", "#000000e6"),
    ("bg-gradient", "linear-gradient(180deg, #000000, #000000)"),
    ("text-normal", "#ffffff"),
    ("text-muted", "#e6e6e6"),
    ("text-faint", "#cccccc"),
    ("text-heading", "#ffffff"),
    ("text-link", "#66d9ff"),
    ("text-on-accent", "#000000"),
    ("accent", "#ffd60a"),
    ("accent-hover", "#ffe34d"),
    ("accent-soft", "#ffd60a33"),
    (
        "accent-gradient",
        "linear-gradient(135deg, #ffd60a, #ffd60a)",
    ),
    ("success", "#3dff9a"),
    ("warning", "#ffd60a"),
    ("danger", "#ff6b6b"),
    ("mention-bg", "#ffd60a26"),
    ("mention-border", "#ffd60a"),
    ("status-online", "#3dff9a"),
    ("status-idle", "#ffd60a"),
    ("status-dnd", "#ff6b6b"),
    ("status-offline", "#cccccc"),
    ("border", "#ffffff"),
    ("scrollbar", "#ffffff99"),
    ("code-bg", "#111111"),
    ("spoiler-bg", "#444444"),
    ("shadow-strength", "0"),
    ("blur-strength", "0px"),
];

const AURORA: &[(&str, &str)] = &[
    ("bg-app", "#051115"),
    ("bg-rail", "#06161b"),
    ("bg-sidebar", "#091d23"),
    ("bg-chat", "#0b232a"),
    ("bg-elevated", "#0f2e37"),
    ("bg-input", "#11333d"),
    ("bg-hover", "#133843"),
    ("bg-active", "#194653"),
    ("bg-overlay", "#02080acc"),
    ("bg-gradient", "linear-gradient(170deg, #0b232a, #0b232a)"),
    ("text-normal", "#dcf3f0"),
    ("text-muted", "#94bdb8"),
    ("text-faint", "#668e8a"),
    ("text-heading", "#f0fffc"),
    ("text-link", "#6ef0d2"),
    ("text-on-accent", "#032018"),
    ("accent", "#2ee6a8"),
    ("accent-hover", "#5cf0bf"),
    ("accent-soft", "#2ee6a826"),
    (
        "accent-gradient",
        "linear-gradient(120deg, #2ee6a8, #2ee6a8)",
    ),
    ("mention-bg", "#7c5cff26"),
    ("mention-border", "#a48bff"),
    ("border", "#bffff014"),
    ("code-bg", "#071a1f"),
    ("spoiler-bg", "#194653"),
    ("radius-lg", "18px"),
];

const SAKURA: &[(&str, &str)] = &[
    ("bg-app", "#f8e9ef"),
    ("bg-rail", "#f2dbe4"),
    ("bg-sidebar", "#fcf2f6"),
    ("bg-chat", "#fffafc"),
    ("bg-elevated", "#ffffff"),
    ("bg-input", "#f8e7ee"),
    ("bg-hover", "#f6e1ea"),
    ("bg-active", "#efd0dd"),
    ("bg-overlay", "#2a142066"),
    ("bg-gradient", "linear-gradient(160deg, #fffafc, #fffafc)"),
    ("text-normal", "#3a2530"),
    ("text-muted", "#77586a"),
    ("text-faint", "#9e8090"),
    ("text-heading", "#2a1720"),
    ("text-link", "#b02f68"),
    ("text-on-accent", "#ffffff"),
    ("accent", "#c2417a"),
    ("accent-hover", "#ab3369"),
    ("accent-soft", "#c2417a1f"),
    (
        "accent-gradient",
        "linear-gradient(135deg, #c2417a, #c2417a)",
    ),
    ("success", "#1f8a5b"),
    ("warning", "#a66a00"),
    ("danger", "#c92a4a"),
    ("mention-bg", "#ffb3cf40"),
    ("mention-border", "#e0669a"),
    ("status-online", "#2aa46e"),
    ("status-idle", "#d4930f"),
    ("status-dnd", "#d63b5b"),
    ("status-offline", "#a8909c"),
    ("border", "#5a1f3a17"),
    ("scrollbar", "#5a1f3a26"),
    ("code-bg", "#f8ecf2"),
    ("spoiler-bg", "#e9c7d6"),
    ("radius-md", "12px"),
    ("radius-lg", "20px"),
    ("shadow-strength", "0.5"),
    ("font-heading", "Nunito"),
];

const TERMINAL: &[(&str, &str)] = &[
    ("bg-app", "#030603"),
    ("bg-rail", "#020402"),
    ("bg-sidebar", "#060a06"),
    ("bg-chat", "#080d08"),
    ("bg-elevated", "#0d150d"),
    ("bg-input", "#0b120b"),
    ("bg-hover", "#101c10"),
    ("bg-active", "#162a16"),
    ("bg-overlay", "#000000cc"),
    ("bg-gradient", "linear-gradient(180deg, #080d08, #080d08)"),
    ("text-normal", "#b4f2b4"),
    ("text-muted", "#74c274"),
    ("text-faint", "#4f8f4f"),
    ("text-heading", "#d6ffd6"),
    ("text-link", "#7dffb2"),
    ("text-on-accent", "#001a08"),
    ("accent", "#39ff88"),
    ("accent-hover", "#7dffb2"),
    ("accent-soft", "#39ff8822"),
    (
        "accent-gradient",
        "linear-gradient(90deg, #39ff88, #39ff88)",
    ),
    ("success", "#39ff88"),
    ("warning", "#ffd24d"),
    ("danger", "#ff5f56"),
    ("mention-bg", "#39ff8818"),
    ("mention-border", "#39ff88"),
    ("status-online", "#39ff88"),
    ("status-idle", "#ffd24d"),
    ("status-dnd", "#ff5f56"),
    ("status-offline", "#4f8f4f"),
    ("border", "#39ff8830"),
    ("scrollbar", "#39ff8840"),
    ("code-bg", "#020402"),
    ("spoiler-bg", "#162a16"),
    ("radius-sm", "2px"),
    ("radius-md", "3px"),
    ("radius-lg", "4px"),
    ("radius-avatar", "4px"),
    ("shadow-strength", "0.2"),
    ("blur-strength", "0px"),
    ("font-body", "JetBrains Mono"),
    ("font-heading", "JetBrains Mono"),
    ("font-size-base", "14px"),
];

const EMBER: &[(&str, &str)] = &[
    ("bg-app", "#110a08"),
    ("bg-rail", "#140c0a"),
    ("bg-sidebar", "#1a110e"),
    ("bg-chat", "#201511"),
    ("bg-elevated", "#291b16"),
    ("bg-input", "#2d1e18"),
    ("bg-hover", "#32221b"),
    ("bg-active", "#3c2920"),
    ("bg-overlay", "#080403cc"),
    ("bg-gradient", "linear-gradient(160deg, #201511, #201511)"),
    ("text-normal", "#f2e2d9"),
    ("text-muted", "#c09f8f"),
    ("text-faint", "#8d7062"),
    ("text-heading", "#fff3ec"),
    ("text-link", "#ffb27a"),
    ("text-on-accent", "#1f0a02"),
    ("accent", "#ff7a3d"),
    ("accent-hover", "#ff925e"),
    ("accent-soft", "#ff7a3d26"),
    (
        "accent-gradient",
        "linear-gradient(135deg, #ff7a3d, #ff7a3d)",
    ),
    ("mention-bg", "#ff7a3d1f"),
    ("mention-border", "#ff7a3d"),
    ("border", "#ffd9c414"),
    ("code-bg", "#160d0b"),
    ("spoiler-bg", "#3c2920"),
];

pub const BUILTIN: &[BuiltinTheme] = &[
    BuiltinTheme {
        id: "midnight",
        name: "Midnight",
        description: "Deep ink surfaces with a violet-to-teal glow. The default.",
        base: ThemeBase::Dark,
        parent: None,
        tokens: MIDNIGHT,
    },
    BuiltinTheme {
        id: "daylight",
        name: "Daylight",
        description: "Crisp, airy and bright for sunny rooms.",
        base: ThemeBase::Light,
        parent: Some(MIDNIGHT),
        tokens: DAYLIGHT,
    },
    BuiltinTheme {
        id: "amoled",
        name: "AMOLED",
        description: "True black to save battery on OLED displays.",
        base: ThemeBase::Dark,
        parent: Some(MIDNIGHT),
        tokens: AMOLED,
    },
    BuiltinTheme {
        id: "high-contrast",
        name: "High Contrast",
        description: "Maximum legibility with solid borders and bold accents.",
        base: ThemeBase::Dark,
        parent: Some(MIDNIGHT),
        tokens: HIGH_CONTRAST,
    },
    BuiltinTheme {
        id: "aurora",
        name: "Aurora",
        description: "Polar night with drifting green and violet light.",
        base: ThemeBase::Dark,
        parent: Some(MIDNIGHT),
        tokens: AURORA,
    },
    BuiltinTheme {
        id: "sakura",
        name: "Sakura",
        description: "Soft blossom pinks with rounded corners.",
        base: ThemeBase::Light,
        parent: Some(MIDNIGHT),
        tokens: SAKURA,
    },
    BuiltinTheme {
        id: "terminal",
        name: "Terminal",
        description: "Phosphor green, monospace everything, square edges.",
        base: ThemeBase::Dark,
        parent: Some(MIDNIGHT),
        tokens: TERMINAL,
    },
    BuiltinTheme {
        id: "ember",
        name: "Ember",
        description: "Warm charcoal lit by glowing coals.",
        base: ThemeBase::Dark,
        parent: Some(MIDNIGHT),
        tokens: EMBER,
    },
];

pub fn by_id(id: &str) -> Option<&'static BuiltinTheme> {
    BUILTIN.iter().find(|t| t.id == id)
}

pub fn default_theme() -> Theme {
    BUILTIN[0].theme()
}

/// Which built-in theme (if any) a theme is identical to.
pub fn identify(theme: &Theme) -> Option<&'static str> {
    BUILTIN
        .iter()
        .find(|b| b.theme().tokens == theme.tokens)
        .map(|b| b.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::color::{Rgba, contrast};
    use miackalvin_proto::theme::TOKENS;

    fn tok<'a>(t: &'a Theme, k: &str) -> &'a str {
        t.tokens.get(k).map(String::as_str).unwrap_or_default()
    }

    #[test]
    fn every_builtin_is_complete_and_valid() {
        for b in BUILTIN {
            let t = b.theme();
            assert!(t.validate().is_ok(), "{}: {:?}", b.id, t.validate());
            for (name, _) in TOKENS {
                assert!(t.tokens.contains_key(*name), "{} misses {name}", b.id);
            }
            assert_eq!(t.tokens.len(), TOKENS.len(), "{}", b.id);
            // Survives an export/import round trip.
            let json = serde_json::to_string(&t).unwrap();
            assert_eq!(Theme::from_json(&json).unwrap(), t);
        }
        assert_eq!(BUILTIN.len(), 8);
    }

    #[test]
    fn builtin_themes_have_readable_text() {
        for b in BUILTIN {
            let t = b.theme();
            let c = |k: &str| Rgba::parse(tok(&t, k)).unwrap();
            let min_body = if b.id == "high-contrast" { 7.0 } else { 4.5 };
            for bg in ["bg-chat", "bg-sidebar", "bg-elevated"] {
                let ratio = contrast(c("text-normal"), c(bg));
                assert!(
                    ratio >= min_body,
                    "{}: text-normal on {bg} = {ratio:.2}",
                    b.id
                );
                let muted = contrast(c("text-muted"), c(bg));
                assert!(muted >= 4.5, "{}: text-muted on {bg} = {muted:.2}", b.id);
            }
            let on_accent = contrast(c("text-on-accent"), c("accent"));
            assert!(on_accent >= 3.0, "{}: on-accent = {on_accent:.2}", b.id);
            // Primary buttons are solid `accent`, hovered `accent-hover`.
            let on_hover = contrast(c("text-on-accent"), c("accent-hover"));
            assert!(on_hover >= 3.0, "{}: on-accent-hover = {on_hover:.2}", b.id);
            let link = contrast(c("text-link"), c("bg-chat"));
            assert!(link >= 4.5, "{}: link = {link:.2}", b.id);
        }
    }

    #[test]
    fn builtin_gradient_tokens_are_flat() {
        for b in BUILTIN {
            let t = b.theme();
            for k in ["bg-gradient", "accent-gradient"] {
                let (_, stops) = crate::theme::parse_gradient(tok(&t, k)).unwrap();
                assert!(
                    stops.windows(2).all(|w| w[0] == w[1]),
                    "{}: {k} should be flat, got {stops:?}",
                    b.id
                );
            }
            let (_, accent) = crate::theme::parse_gradient(tok(&t, "accent-gradient")).unwrap();
            assert_eq!(accent[0], tok(&t, "accent"), "{}", b.id);
            let (_, bg) = crate::theme::parse_gradient(tok(&t, "bg-gradient")).unwrap();
            assert_eq!(bg[0], tok(&t, "bg-chat"), "{}", b.id);
        }
    }

    #[test]
    fn identifies_builtins() {
        assert_eq!(identify(&default_theme()), Some("midnight"));
        let mut t = by_id("ember").unwrap().theme();
        assert_eq!(identify(&t), Some("ember"));
        t.tokens.insert("accent".into(), "#123456".into());
        assert_eq!(identify(&t), None);
    }
}
