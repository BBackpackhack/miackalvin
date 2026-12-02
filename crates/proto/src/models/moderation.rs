//! Moderation, audit log, automod, reports, webhooks and bot applications.

use super::{Asset, Timestamp, User};
use crate::ids::*;
use crate::permissions::Permissions;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ban {
    pub user: User,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub moderator_id: UserId,
    pub created_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditAction {
    GuildUpdate,
    ChannelCreate,
    ChannelUpdate,
    ChannelDelete,
    OverwriteUpdate,
    MemberKick,
    MemberBan,
    MemberUnban,
    MemberTimeout,
    MemberUpdate,
    MemberRoleUpdate,
    MemberMove,
    MemberDisconnect,
    MemberServerMute,
    RoleCreate,
    RoleUpdate,
    RoleDelete,
    InviteCreate,
    InviteDelete,
    WebhookCreate,
    WebhookUpdate,
    WebhookDelete,
    EmojiCreate,
    EmojiUpdate,
    EmojiDelete,
    StickerCreate,
    StickerDelete,
    SoundCreate,
    SoundDelete,
    MessageDelete,
    MessageBulkDelete,
    MessagePin,
    MessageUnpin,
    EventCreate,
    EventUpdate,
    EventDelete,
    ThreadCreate,
    ThreadUpdate,
    ThreadDelete,
    AutomodRuleCreate,
    AutomodRuleUpdate,
    AutomodRuleDelete,
    AutomodBlock,
    BotAdd,
    OnboardingUpdate,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: AuditLogId,
    pub guild_id: GuildId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<UserId>,
    pub action: AuditAction,
    /// Id of whatever was affected (user, channel, role…), as a string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    /// `{ "field": { "old": …, "new": … } }`
    #[serde(default)]
    pub changes: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub created_at: Timestamp,
}

// ─── automod ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AutomodTrigger {
    /// Case-insensitive whole-word / wildcard (`*foo*`) keywords.
    Keyword {
        keywords: Vec<String>,
        #[serde(default)]
        allow: Vec<String>,
    },
    /// Rust `regex` syntax, size-limited server-side.
    Regex {
        patterns: Vec<String>,
    },
    MentionSpam {
        max_mentions: u32,
    },
    /// Links to domains not in the allow list.
    Links {
        allowed_domains: Vec<String>,
    },
    /// Too many messages in a window.
    Flood {
        max_messages: u32,
        window_secs: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AutomodAction {
    Block {
        #[serde(default)]
        custom_message: Option<String>,
    },
    Alert {
        channel_id: ChannelId,
    },
    Timeout {
        duration_secs: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomodRule {
    pub id: AutomodRuleId,
    pub guild_id: GuildId,
    pub name: String,
    pub enabled: bool,
    pub trigger: AutomodTrigger,
    pub actions: Vec<AutomodAction>,
    #[serde(default)]
    pub exempt_roles: Vec<RoleId>,
    #[serde(default)]
    pub exempt_channels: Vec<ChannelId>,
}

// ─── reports ──────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    Open,
    Resolved,
    Dismissed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReportTarget {
    Message {
        channel_id: ChannelId,
        message_id: MessageId,
    },
    User {
        user_id: UserId,
    },
    Guild {
        guild_id: GuildId,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub id: ReportId,
    pub reporter_id: UserId,
    pub target: ReportTarget,
    /// Guild moderators see reports for their guild; instance admins see all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<GuildId>,
    pub reason: String,
    pub status: ReportStatus,
    pub created_at: Timestamp,
}

// ─── webhooks & bots ──────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Webhook {
    pub id: WebhookId,
    pub guild_id: GuildId,
    pub channel_id: ChannelId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Asset>,
    pub creator_id: UserId,
    /// Only returned once, on creation / reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotApplication {
    pub id: UserId,
    pub owner_id: UserId,
    pub user: User,
    #[serde(default)]
    pub description: String,
    pub public: bool,
    /// Only returned on creation / reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Default permissions requested when added to a guild.
    pub permissions: Permissions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactions_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandOptionKind {
    String,
    Integer,
    Number,
    Boolean,
    User,
    Channel,
    Role,
    Attachment,
    SubCommand,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandOption {
    pub kind: CommandOptionKind,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<CommandChoice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<CommandOption>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandChoice {
    pub name: String,
    pub value: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApplicationCommand {
    pub id: CommandId,
    pub application_id: UserId,
    /// `None` = global (all guilds the bot is in).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<GuildId>,
    /// `[a-z0-9_-]{1,32}`
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub options: Vec<CommandOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_member_permissions: Option<Permissions>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InteractionOptionValue {
    pub name: String,
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<InteractionOptionValue>,
}

/// Delivered to the bot via gateway `INTERACTION_CREATE` (or HTTP POST to `interactions_url`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Interaction {
    pub id: InteractionId,
    pub application_id: UserId,
    /// One-shot token used to respond (valid 15 minutes).
    pub token: String,
    pub command_id: CommandId,
    pub command_name: String,
    pub options: Vec<InteractionOptionValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<GuildId>,
    pub channel_id: ChannelId,
    pub user: User,
    pub created_at: Timestamp,
}

/// Instance-wide settings (admin panel).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstanceInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    pub protocol_version: u32,
    pub registration: RegistrationMode,
    pub max_upload_bytes: u64,
    pub gif_provider_enabled: bool,
    pub voice_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Asset>,
    pub captcha_required: bool,
    pub webauthn_rp_id: String,
    #[serde(default)]
    pub expression_limits: ExpressionLimits,
}

/// How many custom expressions a guild (or GIF library) may hold on this
/// instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExpressionLimits {
    pub emojis_per_guild: u32,
    pub stickers_per_guild: u32,
    pub sounds_per_guild: u32,
    pub gifs_per_library: u32,
}

impl Default for ExpressionLimits {
    fn default() -> Self {
        use crate::limits::*;
        Self {
            emojis_per_guild: MAX_EMOJIS_PER_GUILD as u32,
            stickers_per_guild: MAX_STICKERS_PER_GUILD as u32,
            sounds_per_guild: MAX_SOUNDS_PER_GUILD as u32,
            gifs_per_library: MAX_GIFS_PER_LIBRARY as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistrationMode {
    Open,
    #[default]
    InviteOnly,
    /// Accounts need admin approval before they can log in.
    Approval,
    Closed,
}

/// Instance admin's view of server stats.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InstanceStats {
    pub users: u64,
    pub guilds: u64,
    pub messages: u64,
    pub storage_bytes: u64,
    pub online_sessions: u64,
    pub voice_users: u64,
}
