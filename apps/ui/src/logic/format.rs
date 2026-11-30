//! Small formatting helpers shared by components.

use miackalvin_proto::models::{ColorStyle, NameEffect, NameStyle};

/// "512 B", "1.5 KB", "3.2 MB", "1.1 GB".
pub fn file_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", UNITS[unit])
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

/// Up to two initials for avatar fallbacks ("Rust Guild" → "RG").
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '.')
        .filter(|w| !w.is_empty())
        .collect();
    let mut out = String::new();
    for w in words.iter().take(2) {
        if let Some(c) = w.chars().next() {
            out.extend(c.to_uppercase());
        }
    }
    if out.is_empty() {
        out.push('?');
    }
    out
}

/// Stable hue (0-359) derived from an id, for placeholder avatars.
pub fn hue_of(id: &uuid::Uuid) -> u16 {
    let b = id.as_bytes();
    // the random tail of a UUIDv7
    let v = u16::from_be_bytes([b[14], b[15]]) ^ u16::from(b[10]);
    v % 360
}

/// CSS for a solid or two-stop gradient colour, as a `background`.
pub fn color_style_bg(c: &ColorStyle) -> String {
    match c.secondary {
        Some(s) => format!(
            "linear-gradient(135deg, {}, {})",
            c.primary.to_css(),
            s.to_css()
        ),
        None => c.primary.to_css(),
    }
}

/// Inline style + extra class for a display name with `NameStyle`
/// (role colour is the fallback colour).
pub fn name_style(style: &NameStyle, role: Option<&ColorStyle>) -> (String, String) {
    let color = style.color.as_ref().or(role);
    let mut css = String::new();
    let mut class = "";
    if let Some(c) = color {
        match c.secondary {
            Some(_) => {
                css.push_str(&format!("--name-gradient:{};", color_style_bg(c)));
                class = "name-gradient";
            }
            None => css.push_str(&format!("color:{};", c.primary.to_css())),
        }
    }
    let effect = match style.effect {
        NameEffect::None => "",
        NameEffect::Shimmer => " name-fx-shimmer",
        NameEffect::Glow => " name-fx-glow",
        NameEffect::Rainbow => " name-fx-rainbow",
        NameEffect::Pulse => " name-fx-pulse",
    };
    let font = match style.font.as_deref() {
        Some("rounded") => " name-font-rounded",
        Some("serif") => " name-font-serif",
        Some("mono") => " name-font-mono",
        Some("display") => " name-font-display",
        Some("handwritten") => " name-font-hand",
        Some("pixel") => " name-font-pixel",
        _ => "",
    };
    let cls = format!("{class}{effect}{font}").trim().to_string();
    (css, cls)
}

/// Truncate to `max` chars with an ellipsis.
pub fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_proto::models::Color;

    #[test]
    fn sizes() {
        assert_eq!(file_size(0), "0 B");
        assert_eq!(file_size(1023), "1023 B");
        assert_eq!(file_size(1536), "1.5 KB");
        assert_eq!(file_size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(file_size(150 * 1024 * 1024), "150 MB");
    }

    #[test]
    fn initials_and_hue() {
        assert_eq!(initials("Rust Guild"), "RG");
        assert_eq!(initials("alice"), "A");
        assert_eq!(initials("the-cool_club rocks"), "TC");
        assert_eq!(initials("  "), "?");
        assert_eq!(initials("élan vital"), "ÉV");
        let id = uuid::Uuid::now_v7();
        assert!(hue_of(&id) < 360);
        assert_eq!(hue_of(&id), hue_of(&id));
    }

    #[test]
    fn name_styles() {
        let solid = ColorStyle {
            primary: Color(0xff0000),
            secondary: None,
        };
        let (css, cls) = name_style(&NameStyle::default(), Some(&solid));
        assert_eq!(css, "color:#ff0000;");
        assert_eq!(cls, "");
        let style = NameStyle {
            color: Some(ColorStyle {
                primary: Color(0x112233),
                secondary: Some(Color(0x445566)),
            }),
            effect: NameEffect::Glow,
            font: Some("mono".into()),
        };
        let (css, cls) = name_style(&style, Some(&solid));
        assert!(css.contains("linear-gradient(135deg, #112233, #445566)"));
        assert_eq!(cls, "name-gradient name-fx-glow name-font-mono");
        assert_eq!(ellipsize("abcdef", 4), "abc…");
        assert_eq!(ellipsize("abc", 4), "abc");
    }
}
