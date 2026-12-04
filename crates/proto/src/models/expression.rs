//! Emoji, stickers, GIFs, soundboard sounds and profile cosmetics.

use super::{Asset, Timestamp};
use crate::ids::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Emoji {
    pub id: EmojiId,
    pub guild_id: GuildId,
    /// `[A-Za-z0-9_]{2,32}`
    pub name: String,
    pub animated: bool,
    /// Storage key of the image.
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_id: Option<UserId>,
    /// Empty = everyone may use it; otherwise restricted to these roles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<RoleId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StickerFormat {
    Png,
    Apng,
    Webp,
    Gif,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sticker {
    pub id: StickerId,
    pub guild_id: GuildId,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Related unicode emoji used for autocomplete suggestions.
    #[serde(default)]
    pub tags: String,
    pub format: StickerFormat,
    pub key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum GifOwner {
    User(UserId),
    Guild(GuildId),
}

/// A GIF in a user's or guild's library. Uploaded GIFs are transcoded to an
/// MP4 (`key`) plus a static/animated WebP preview.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gif {
    pub id: GifId,
    pub owner: GifOwner,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Main playable media (mp4/webm/gif).
    pub key: String,
    pub preview_key: String,
    pub width: u32,
    pub height: u32,
    pub created_at: Timestamp,
}

/// Result from the instance's external GIF provider proxy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExternalGif {
    pub provider_id: String,
    pub title: String,
    /// Already-proxied URL path on this instance (`/gifs/proxy/...`).
    pub url: String,
    pub preview_url: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sound {
    pub id: SoundId,
    /// `None` for instance-wide default sounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<GuildId>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<super::ReactionEmoji>,
    /// 0.0 - 1.0 default playback volume.
    pub volume: f32,
    /// Normalised Opus/Ogg clip.
    pub key: String,
    pub duration_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_id: Option<UserId>,
}

// ─── profile cosmetics ────────────────────────────────────────────────────

/// How a profile effect / decoration is rendered. All renderers are bundled in
/// the client; packs only supply parameters + images, never code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "renderer", rename_all = "snake_case")]
pub enum EffectRenderer {
    /// Particle system drawn on a canvas overlay.
    Particles {
        /// Particle sprite (optional; falls back to soft circles).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sprite: Option<Asset>,
        colors: Vec<super::Color>,
        /// Particles per second.
        rate: f32,
        /// "rise" | "fall" | "orbit" | "burst" | "drift" | "sway" | "float" |
        /// "twinkle" | "swirl"
        motion: String,
        #[serde(default = "one")]
        size: f32,
        /// Sprite drawn when there's no `sprite`: "circle" (default) | "star" |
        /// "sparkle" | "petal" | "heart" | "snowflake" | "spark" | "confetti" |
        /// "bubble" | "orb" | "leaf".
        #[serde(default, skip_serializing_if = "String::is_empty")]
        shape: String,
        /// Soft light around each particle.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        glow: bool,
        /// Max spin, radians per second.
        #[serde(default, skip_serializing_if = "is_zero")]
        spin: f32,
    },
    /// Animated gradient sweep / aurora behind the profile card.
    Gradient {
        colors: Vec<super::Color>,
        speed: f32,
        angle: f32,
    },
    /// Looping animated image (APNG/WebP) overlay.
    Overlay { image: Asset },
}

fn one() -> f32 {
    1.0
}

fn is_zero(x: &f32) -> bool {
    *x == 0.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileEffect {
    pub id: EffectId,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub renderer: EffectRenderer,
    /// Static preview thumbnail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Asset>,
    /// Pack name for grouping in the shop/picker.
    #[serde(default)]
    pub pack: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AvatarDecoration {
    pub id: DecorationId,
    pub name: String,
    /// Animated ring/frame drawn around the avatar (square, transparent).
    pub image: Asset,
    #[serde(default)]
    pub pack: String,
}

/// Instance catalogue of cosmetics (`GET /cosmetics`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CosmeticsCatalog {
    pub effects: Vec<ProfileEffect>,
    pub decorations: Vec<AvatarDecoration>,
}
