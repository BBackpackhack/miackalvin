//! Emoji data for the picker and `:shortcode:` autocomplete.
//!
//! The Unicode set (names, GitHub shortcodes, CLDR groups, skin tones) comes
//! from the `emojis` crate. Recents, favourites and the preferred skin tone
//! are persisted in `UserSettings.extra` under the keys below, as lists of
//! [`ReactionEmoji::key`] strings (`"👍"` or `"name:uuid"` for custom emoji).

use miackalvin_proto::models::ReactionEmoji;
use miackalvin_proto::{EmojiId, GuildId, RoleId};
use serde_json::{Map, Value};
use std::sync::OnceLock;

pub const RECENTS_KEY: &str = "emoji_recents";
pub const FAVORITES_KEY: &str = "emoji_favorites";
pub const SKIN_TONE_KEY: &str = "emoji_skin_tone";
pub const MAX_RECENTS: usize = 32;
pub const MAX_FAVORITES: usize = 100;

/// Newest emoji version shown (newer ones often render as tofu).
const MAX_EMOJI_VERSION: (u32, u32) = (15, 1);

/// A Unicode category tab.
pub struct Category {
    pub id: &'static str,
    pub label: &'static str,
    /// Emoji used as the tab icon.
    pub icon: &'static str,
    pub group: emojis::Group,
}

pub const CATEGORIES: [Category; 9] = [
    Category {
        id: "people",
        label: "Smileys & Emotion",
        icon: "😀",
        group: emojis::Group::SmileysAndEmotion,
    },
    Category {
        id: "body",
        label: "People & Body",
        icon: "👋",
        group: emojis::Group::PeopleAndBody,
    },
    Category {
        id: "nature",
        label: "Animals & Nature",
        icon: "🐻",
        group: emojis::Group::AnimalsAndNature,
    },
    Category {
        id: "food",
        label: "Food & Drink",
        icon: "🍔",
        group: emojis::Group::FoodAndDrink,
    },
    Category {
        id: "travel",
        label: "Travel & Places",
        icon: "✈️",
        group: emojis::Group::TravelAndPlaces,
    },
    Category {
        id: "activities",
        label: "Activities",
        icon: "⚽",
        group: emojis::Group::Activities,
    },
    Category {
        id: "objects",
        label: "Objects",
        icon: "💡",
        group: emojis::Group::Objects,
    },
    Category {
        id: "symbols",
        label: "Symbols",
        icon: "💟",
        group: emojis::Group::Symbols,
    },
    Category {
        id: "flags",
        label: "Flags",
        icon: "🏁",
        group: emojis::Group::Flags,
    },
];

/// One Unicode emoji (default skin tone).
pub struct Entry {
    pub glyph: &'static str,
    pub name: &'static str,
    pub shortcodes: Vec<&'static str>,
    /// Index into [`CATEGORIES`].
    pub category: usize,
    /// Has skin tone variants.
    pub tones: bool,
}

impl Entry {
    /// The shortcode best matching `query` (prefix match first), else the primary one.
    pub fn shortcode_for(&self, query: &str) -> String {
        let q = query.trim().trim_matches(':').to_lowercase();
        self.shortcodes
            .iter()
            .find(|s| !q.is_empty() && s.starts_with(&q))
            .or_else(|| {
                self.shortcodes
                    .iter()
                    .find(|s| !q.is_empty() && s.contains(&q))
            })
            .map(|s| (*s).to_string())
            .unwrap_or_else(|| self.shortcode())
    }

    /// Primary `:shortcode:` (falls back to a slug of the name).
    pub fn shortcode(&self) -> String {
        self.shortcodes
            .first()
            .map(|s| (*s).to_string())
            .unwrap_or_else(|| slug(self.name))
    }
}

fn slug(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

fn version_ok(e: &emojis::Emoji) -> bool {
    let v = e.emoji_version();
    (v.major(), v.minor()) <= MAX_EMOJI_VERSION
}

/// The Unicode index, in CLDR order, grouped by category.
pub fn index() -> &'static [Entry] {
    static INDEX: OnceLock<Vec<Entry>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut out = Vec::with_capacity(1900);
        for (ci, cat) in CATEGORIES.iter().enumerate() {
            for e in cat.group.emojis().filter(|e| version_ok(e)) {
                out.push(Entry {
                    glyph: e.as_str(),
                    name: e.name(),
                    shortcodes: e.shortcodes().collect(),
                    category: ci,
                    tones: e.skin_tones().is_some(),
                });
            }
        }
        out
    })
}

/// Entries of one category.
pub fn category(ci: usize) -> impl Iterator<Item = &'static Entry> {
    index().iter().filter(move |e| e.category == ci)
}

/// Search by shortcode and name (`"thu"` → 👍, `"heart eyes"` → 😍).
pub fn search(query: &str, limit: usize) -> Vec<&'static Entry> {
    let q = query
        .trim()
        .trim_matches(':')
        .to_lowercase()
        .replace([' ', '-'], "_");
    if q.is_empty() {
        return vec![];
    }
    let words: Vec<&str> = q.split('_').filter(|w| !w.is_empty()).collect();
    let mut scored: Vec<(u8, usize, &'static Entry)> = index()
        .iter()
        .enumerate()
        .filter_map(|(i, e)| score(e, &q, &words).map(|s| (s, i, e)))
        .collect();
    scored.sort_by_key(|(s, i, _)| (*s, *i));
    scored.into_iter().take(limit).map(|(_, _, e)| e).collect()
}

fn score(e: &Entry, q: &str, words: &[&str]) -> Option<u8> {
    if e.shortcodes.contains(&q) {
        return Some(0);
    }
    if e.shortcodes.iter().any(|s| s.starts_with(q)) {
        return Some(1);
    }
    let name = slug(e.name);
    let name_words: Vec<&str> = name.split('_').collect();
    if words
        .iter()
        .all(|w| name_words.iter().any(|n| n.starts_with(w)))
    {
        return Some(2);
    }
    if e.shortcodes.iter().any(|s| s.contains(q)) {
        return Some(3);
    }
    name.contains(q).then_some(4)
}

/// Unicode emoji for a `:shortcode:` (without colons).
pub fn by_shortcode(code: &str) -> Option<&'static str> {
    emojis::get_by_shortcode(code).map(|e| e.as_str())
}

/// Skin tone choices: (stored index, swatch shown in the selector).
pub const SKIN_TONES: [(u8, &str); 6] = [
    (0, "✋"),
    (1, "✋🏻"),
    (2, "✋🏼"),
    (3, "✋🏽"),
    (4, "✋🏾"),
    (5, "✋🏿"),
];

fn tone_of(i: u8) -> emojis::SkinTone {
    match i {
        1 => emojis::SkinTone::Light,
        2 => emojis::SkinTone::MediumLight,
        3 => emojis::SkinTone::Medium,
        4 => emojis::SkinTone::MediumDark,
        5 => emojis::SkinTone::Dark,
        _ => emojis::SkinTone::Default,
    }
}

/// `glyph` in the given skin tone (unchanged when it has no variants).
pub fn with_tone(glyph: &str, tone: u8) -> String {
    if tone == 0 {
        return glyph.to_string();
    }
    emojis::get(glyph)
        .and_then(|e| e.with_skin_tone(tone_of(tone)))
        .map_or_else(|| glyph.to_string(), |e| e.as_str().to_string())
}

/// Display name of a Unicode emoji (any skin tone).
pub fn name_of(glyph: &str) -> Option<&'static str> {
    emojis::get(glyph).map(|e| e.name())
}

/// Primary shortcode of a Unicode emoji (any skin tone).
pub fn shortcode_of(glyph: &str) -> Option<&'static str> {
    emojis::get(glyph).and_then(|e| {
        e.shortcode().or_else(|| {
            e.skin_tones()
                .and_then(|mut t| t.next())
                .and_then(|base| base.shortcode())
        })
    })
}

// ── picked emoji ──────────────────────────────────────────────────────────

/// What the picker hands back.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Picked {
    Unicode(String),
    Custom {
        id: EmojiId,
        name: String,
        animated: bool,
    },
}

impl Picked {
    /// Storage key (same format as [`ReactionEmoji::key`]).
    pub fn key(&self) -> String {
        self.to_reaction().key()
    }

    /// Markdown to insert into a message.
    pub fn markdown(&self) -> String {
        match self {
            Picked::Unicode(v) => v.clone(),
            Picked::Custom { id, name, animated } => {
                format!("<{}:{name}:{id}>", if *animated { "a" } else { "" })
            }
        }
    }

    pub fn to_reaction(&self) -> ReactionEmoji {
        match self {
            Picked::Unicode(v) => ReactionEmoji::Unicode { value: v.clone() },
            Picked::Custom { id, name, animated } => ReactionEmoji::Custom {
                id: *id,
                name: name.clone(),
                animated: *animated,
            },
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Some(match ReactionEmoji::parse_key(key)? {
            ReactionEmoji::Unicode { value } => Picked::Unicode(value),
            ReactionEmoji::Custom { id, name, animated } => Picked::Custom { id, name, animated },
        })
    }
}

// ── persisted lists ───────────────────────────────────────────────────────

/// Read a string list from settings extras (deduplicated, capped).
pub fn read_list(extra: &Map<String, Value>, key: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(Value::Array(items)) = extra.get(key) {
        for v in items {
            if let Some(s) = v.as_str()
                && !s.is_empty()
                && s.len() <= 80
                && !out.iter().any(|o| o == s)
            {
                out.push(s.to_string());
            }
            if out.len() >= MAX_FAVORITES {
                break;
            }
        }
    }
    out
}

pub fn write_list(extra: &mut Map<String, Value>, key: &str, list: &[String]) {
    extra.insert(
        key.to_string(),
        Value::Array(list.iter().cloned().map(Value::String).collect()),
    );
}

/// Move `key` to the front of the recents list.
pub fn push_recent(list: &mut Vec<String>, key: &str) {
    list.retain(|k| k != key);
    list.insert(0, key.to_string());
    list.truncate(MAX_RECENTS);
}

/// Toggle membership; returns whether `key` is now in the list.
pub fn toggle(list: &mut Vec<String>, key: &str) -> bool {
    if list.iter().any(|k| k == key) {
        list.retain(|k| k != key);
        false
    } else {
        list.push(key.to_string());
        list.truncate(MAX_FAVORITES);
        true
    }
}

pub fn read_tone(extra: &Map<String, Value>) -> u8 {
    extra
        .get(SKIN_TONE_KEY)
        .and_then(Value::as_u64)
        .filter(|t| *t <= 5)
        .unwrap_or(0) as u8
}

// ── custom emoji rules ────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Usable {
    Yes,
    /// From another server and the channel lacks `USE_EXTERNAL_EMOJIS`.
    External,
    /// Restricted to roles the user doesn't have.
    Roles,
}

/// Can the user use a custom emoji of `emoji_guild` here?
/// `here` is the channel's guild (`None` in DMs), `can_external` whether
/// the channel grants `USE_EXTERNAL_EMOJIS`.
pub fn custom_usable(
    emoji_guild: GuildId,
    emoji_roles: &[RoleId],
    my_roles: &[RoleId],
    here: Option<GuildId>,
    can_external: bool,
) -> Usable {
    let everyone = RoleId(emoji_guild.0);
    if !emoji_roles.is_empty()
        && !emoji_roles
            .iter()
            .any(|r| *r == everyone || my_roles.contains(r))
    {
        return Usable::Roles;
    }
    if here != Some(emoji_guild) && !can_external {
        return Usable::External;
    }
    Usable::Yes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_is_complete_and_grouped() {
        let idx = index();
        assert!(idx.len() > 1500, "full unicode set, got {}", idx.len());
        for (i, _) in CATEGORIES.iter().enumerate() {
            assert!(category(i).count() > 0);
        }
        assert!(idx.iter().any(|e| e.glyph == "🦀"));
        assert!(
            idx.iter()
                .find(|e| e.glyph == "👍")
                .is_some_and(|e| e.tones)
        );
        assert!(
            idx.iter()
                .find(|e| e.glyph == "😎")
                .is_some_and(|e| !e.tones)
        );
    }

    #[test]
    fn search_ranks_shortcodes_first() {
        let r = search("thumbsup", 5);
        assert_eq!(r.first().map(|e| e.glyph), Some("👍"));
        let r = search(":smile", 10);
        assert_eq!(r.first().map(|e| e.glyph), Some("😄"));
        let r = search("heart eyes", 10);
        assert!(r.iter().any(|e| e.glyph == "😍"), "name word prefixes");
        assert!(search("   ", 5).is_empty());
        assert!(search("zzzzqqq", 5).is_empty());
        assert!(search("cr", 50).iter().any(|e| e.glyph == "🦀"));
    }

    #[test]
    fn shortcodes_and_tones() {
        assert_eq!(by_shortcode("rocket"), Some("🚀"));
        assert_eq!(by_shortcode("nope_nope"), None);
        assert_eq!(with_tone("👍", 3), "👍🏽");
        assert_eq!(with_tone("👍", 0), "👍");
        assert_eq!(with_tone("😎", 3), "😎");
        assert_eq!(shortcode_of("👍🏽"), Some("+1"));
        assert_eq!(name_of("🦀"), Some("crab"));
        let e = index()
            .iter()
            .find(|e| e.glyph == "🦀")
            .map(Entry::shortcode);
        assert_eq!(e.as_deref(), Some("crab"));
        let up = index().iter().find(|e| e.glyph == "👍").unwrap();
        assert_eq!(up.shortcode(), "+1");
        assert_eq!(up.shortcode_for("thumbsu"), "thumbsup");
        assert_eq!(up.shortcode_for(""), "+1");
    }

    #[test]
    fn picked_keys_roundtrip() {
        let id: EmojiId = "0190f1b2-3c4d-7e8f-9a0b-1c2d3e4f5a6b".parse().unwrap();
        let c = Picked::Custom {
            id,
            name: "party".into(),
            animated: true,
        };
        assert_eq!(c.markdown(), format!("<a:party:{id}>"));
        assert_eq!(c.key(), format!("party:{id}"));
        assert!(
            matches!(Picked::from_key(&c.key()), Some(Picked::Custom { name, .. }) if name == "party")
        );
        let u = Picked::Unicode("🎉".into());
        assert_eq!(u.markdown(), "🎉");
        assert_eq!(Picked::from_key("🎉"), Some(u));
    }

    #[test]
    fn recents_and_favourites() {
        let mut extra = Map::new();
        assert!(read_list(&extra, RECENTS_KEY).is_empty());
        let mut r = vec![];
        for k in ["a", "b", "a", "c"] {
            push_recent(&mut r, k);
        }
        assert_eq!(r, vec!["c", "a", "b"]);
        for i in 0..50 {
            push_recent(&mut r, &i.to_string());
        }
        assert_eq!(r.len(), MAX_RECENTS);
        assert_eq!(r[0], "49");
        write_list(&mut extra, RECENTS_KEY, &r);
        assert_eq!(read_list(&extra, RECENTS_KEY), r);
        let mut f = vec![];
        assert!(toggle(&mut f, "x"));
        assert!(!toggle(&mut f, "x"));
        assert!(f.is_empty());
        extra.insert(
            FAVORITES_KEY.into(),
            serde_json::json!(["x", 3, "x", "", "y"]),
        );
        assert_eq!(read_list(&extra, FAVORITES_KEY), vec!["x", "y"]);
        extra.insert(SKIN_TONE_KEY.into(), serde_json::json!(4));
        assert_eq!(read_tone(&extra), 4);
        extra.insert(SKIN_TONE_KEY.into(), serde_json::json!(9));
        assert_eq!(read_tone(&extra), 0);
    }

    #[test]
    fn custom_emoji_rules() {
        let g = GuildId(uuid::Uuid::from_u128(1));
        let other = GuildId(uuid::Uuid::from_u128(2));
        let r1 = RoleId(uuid::Uuid::from_u128(10));
        let r2 = RoleId(uuid::Uuid::from_u128(11));
        assert_eq!(custom_usable(g, &[], &[], Some(g), false), Usable::Yes);
        assert_eq!(
            custom_usable(g, &[], &[], Some(other), false),
            Usable::External
        );
        assert_eq!(custom_usable(g, &[], &[], Some(other), true), Usable::Yes);
        assert_eq!(
            custom_usable(g, &[], &[], None, true),
            Usable::Yes,
            "DMs allow external"
        );
        assert_eq!(custom_usable(g, &[r1], &[r2], Some(g), true), Usable::Roles);
        assert_eq!(custom_usable(g, &[r1], &[r1], Some(g), false), Usable::Yes);
        assert_eq!(
            custom_usable(g, &[RoleId(g.0)], &[], Some(g), false),
            Usable::Yes,
            "@everyone role"
        );
    }
}
