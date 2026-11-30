use super::{Asset, Channel, ColorStyle, Emoji, Sound, Sticker, Timestamp, User};
use crate::ids::*;
use crate::permissions::Permissions;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Guild {
    pub id: GuildId,
    pub name: String,
    pub owner_id: UserId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<Asset>,
    /// Background shown on invite pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vanity_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub afk_channel_id: Option<ChannelId>,
    #[serde(default = "default_afk_timeout")]
    pub afk_timeout_secs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_channel_id: Option<ChannelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules_channel_id: Option<ChannelId>,
    /// Listed in the instance's discovery page.
    #[serde(default)]
    pub discoverable: bool,
    /// Optional accent theme members see in this guild.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<crate::theme::Theme>,
    #[serde(default)]
    pub verification_level: VerificationLevel,
    #[serde(default)]
    pub explicit_content_filter: bool,
    pub member_count: u32,
    pub created_at: Timestamp,
}

const fn default_afk_timeout() -> u32 {
    300
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationLevel {
    #[default]
    None,
    /// Must have verified email.
    Low,
    /// Account older than 5 minutes.
    Medium,
    /// Member for more than 10 minutes.
    High,
}

/// Full guild state sent on READY / GUILD_CREATE.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GuildFull {
    pub guild: Guild,
    pub roles: Vec<Role>,
    pub channels: Vec<Channel>,
    pub emojis: Vec<Emoji>,
    pub stickers: Vec<Sticker>,
    pub sounds: Vec<Sound>,
    /// The current user's member object.
    pub me: Member,
    /// Voice states of everyone currently in voice.
    #[serde(default)]
    pub voice_states: Vec<super::VoiceState>,
    #[serde(default)]
    pub scheduled_events: Vec<ScheduledEvent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Role {
    pub id: RoleId,
    pub guild_id: GuildId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unicode_emoji: Option<String>,
    /// Higher = more powerful. `@everyone` is always 0.
    pub position: i32,
    pub permissions: Permissions,
    /// Shown separately in the member list.
    pub hoist: bool,
    pub mentionable: bool,
    /// Managed by a bot integration; cannot be assigned manually.
    #[serde(default)]
    pub managed: bool,
    /// Self-assignable through onboarding.
    #[serde(default)]
    pub self_assignable: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub user: User,
    pub guild_id: GuildId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bio: Option<String>,
    pub roles: Vec<RoleId>,
    pub joined_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_until: Option<Timestamp>,
    /// Hasn't completed rules screening / onboarding yet.
    #[serde(default)]
    pub pending: bool,
}

impl Member {
    pub fn shown_name(&self) -> &str {
        self.nickname
            .as_deref()
            .unwrap_or_else(|| self.user.shown_name())
    }
    pub fn is_timed_out(&self, now: Timestamp) -> bool {
        self.timeout_until.is_some_and(|t| t > now)
    }
}

/// Lightweight guild info for invite previews and discovery.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GuildPreview {
    pub id: GuildId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub member_count: u32,
    pub online_count: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Invite {
    pub code: String,
    pub guild: GuildPreview,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<ChannelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inviter: Option<User>,
    pub uses: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

// ─── onboarding ───────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Onboarding {
    pub enabled: bool,
    /// Markdown shown on the welcome screen.
    #[serde(default)]
    pub welcome_message: String,
    /// Rules the member must accept before they stop being `pending`.
    #[serde(default)]
    pub rules: Vec<String>,
    #[serde(default)]
    pub prompts: Vec<OnboardingPrompt>,
    /// Channels highlighted on the welcome screen.
    #[serde(default)]
    pub featured_channels: Vec<WelcomeChannel>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OnboardingPrompt {
    pub id: u32,
    pub title: String,
    pub single_select: bool,
    pub required: bool,
    pub options: Vec<OnboardingOption>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OnboardingOption {
    pub id: u32,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<super::ReactionEmoji>,
    pub role_ids: Vec<RoleId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WelcomeChannel {
    pub channel_id: ChannelId,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<super::ReactionEmoji>,
}

// ─── scheduled events ─────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventStatus {
    Scheduled,
    Active,
    Completed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventLocation {
    Voice { channel_id: ChannelId },
    Stage { channel_id: ChannelId },
    External { location: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScheduledEvent {
    pub id: EventId,
    pub guild_id: GuildId,
    pub creator_id: UserId,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub location: EventLocation,
    pub start_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_at: Option<Timestamp>,
    pub status: EventStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Asset>,
    pub interested_count: u32,
    /// Whether the current user marked interest.
    #[serde(default)]
    pub me_interested: bool,
}
