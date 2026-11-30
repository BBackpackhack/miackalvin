use super::{Asset, ColorStyle, Timestamp};
use crate::ids::*;
use serde::{Deserialize, Serialize};

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct UserFlags: u32 {
        const INSTANCE_ADMIN = 1 << 0;
        const BOT            = 1 << 1;
        const SYSTEM         = 1 << 2;
        const VERIFIED_EMAIL = 1 << 3;
        const DISABLED       = 1 << 4;
        const EARLY_SUPPORTER = 1 << 5;
    }
}

/// How a display name renders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameEffect {
    #[default]
    None,
    Shimmer,
    Glow,
    Rainbow,
    Pulse,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NameStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorStyle>,
    #[serde(default)]
    pub effect: NameEffect,
    /// One of the font ids from the client's bundled display-font list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
}

/// Public view of a user, visible to anyone who shares a guild/DM with them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub id: UserId,
    /// Unique handle, lowercase `[a-z0-9_.]{2,32}`.
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Asset>,
    #[serde(default)]
    pub flags: UserFlags,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_decoration: Option<DecorationId>,
    #[serde(default)]
    pub name_style: NameStyle,
}

impl User {
    pub fn shown_name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.username)
    }
    pub fn is_bot(&self) -> bool {
        self.flags.contains(UserFlags::BOT)
    }
}

/// Extended profile, fetched on demand (popouts / profile pages).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserProfile {
    pub user: User,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<ColorStyle>,
    /// Markdown.
    #[serde(default)]
    pub bio: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pronouns: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_effect: Option<EffectId>,
    /// Theme colours shown on the profile card (two stops).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_colors: Option<ColorStyle>,
    pub created_at: Timestamp,
    /// Guilds shared with the viewer.
    #[serde(default)]
    pub mutual_guilds: Vec<GuildId>,
    /// Per-guild overrides when fetched in a guild context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_member: Option<super::Member>,
}

/// The authenticated user, including private fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurrentUser {
    #[serde(flatten)]
    pub profile: UserProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub mfa_totp: bool,
    pub passkeys: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Online,
    Idle,
    Dnd,
    Invisible,
    #[default]
    Offline,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<super::ReactionEmoji>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Playing,
    Listening,
    Watching,
    Streaming,
    Competing,
}

/// Rich presence activity (set by the client or a bot).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub kind: ActivityKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Presence {
    pub user_id: UserId,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_status: Option<CustomStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activities: Vec<Activity>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipKind {
    Friend,
    Blocked,
    IncomingRequest,
    OutgoingRequest,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Relationship {
    pub user: User,
    pub kind: RelationshipKind,
    pub since: Timestamp,
}

/// A logged-in session (one per device/browser).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: SessionId,
    pub device_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<DeviceId>,
    pub created_at: Timestamp,
    pub last_seen_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip_hint: Option<String>,
    pub current: bool,
}

/// Synced client settings blob (theme, notification prefs, etc.).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UserSettings {
    #[serde(default)]
    pub theme: Option<crate::theme::Theme>,
    #[serde(default)]
    pub compact_mode: bool,
    #[serde(default)]
    pub font_scale: Option<f32>,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default)]
    pub autoplay_gifs: Option<bool>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub developer_mode: bool,
    #[serde(default)]
    pub guild_order: Vec<GuildId>,
    #[serde(default)]
    pub guild_folders: Vec<GuildFolder>,
    #[serde(default)]
    pub show_guild_themes: Option<bool>,
    /// Free-form forward-compatible extras.
    #[serde(default)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GuildFolder {
    pub name: String,
    #[serde(default)]
    pub color: Option<super::Color>,
    pub guilds: Vec<GuildId>,
}
