use super::{Color, EncryptedPayload, Sticker, Timestamp, User};
use crate::ids::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    #[default]
    Default,
    Reply,
    MemberJoin,
    ChannelPinned,
    ThreadCreated,
    CallStarted,
    GuildEventStarted,
    PollResult,
    /// Response to a slash command.
    ChatInput,
    /// Re-posted from a followed announcement channel.
    Crosspost,
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct MessageFlags: u32 {
        const SUPPRESS_EMBEDS     = 1 << 0;
        const SUPPRESS_NOTIFY     = 1 << 1;
        /// Visible only to the invoking user (command responses).
        const EPHEMERAL           = 1 << 2;
        const VOICE_MESSAGE       = 1 << 3;
        const CROSSPOSTED         = 1 << 4;
        const HAS_THREAD          = 1 << 5;
        const FORWARDED           = 1 << 6;
        const SILENT              = 1 << 7;
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub channel_id: ChannelId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<GuildId>,
    pub author: User,
    #[serde(default)]
    pub kind: MessageKind,
    /// Markdown source. Empty for encrypted messages (see `encrypted`).
    #[serde(default)]
    pub content: String,
    /// Present iff the channel is end-to-end encrypted. The server never sees
    /// plaintext for these: content/attachments/embeds live inside the ciphertext.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted: Option<EncryptedPayload>,
    #[serde(default)]
    pub flags: MessageFlags,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<MessageId>,
    /// Snapshot of the replied/forwarded message (one level deep).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referenced: Option<Box<Message>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<UserId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mention_roles: Vec<RoleId>,
    #[serde(default)]
    pub mention_everyone: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub embeds: Vec<Embed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<ReactionSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stickers: Vec<Sticker>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ChannelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<Poll>,
    /// Set when sent through a webhook (author is a synthetic user).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_id: Option<WebhookId>,
    /// Slash-command metadata for bot replies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interaction: Option<MessageInteraction>,
    /// Client-chosen dedupe token echoed back in MESSAGE_CREATE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
}

impl Message {
    pub fn created_at(&self) -> Timestamp {
        crate::ids_time::timestamp_of(self.id.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageInteraction {
    pub id: InteractionId,
    pub command_name: String,
    pub user: User,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: AttachmentId,
    pub filename: String,
    pub content_type: String,
    pub size: u64,
    /// Storage key; fetch from `/media/{key}`.
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Preview/thumbnail storage key (images & video).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_key: Option<String>,
    /// Audio/video duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f32>,
    /// Voice-message waveform: up to 256 amplitude samples 0-255.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform: Option<crate::bytes::Bytes>,
    #[serde(default)]
    pub spoiler: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbedKind {
    #[default]
    Rich,
    Link,
    Image,
    Video,
    Gifv,
    Article,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Embed {
    #[serde(default)]
    pub kind: EmbedKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<EmbedAuthor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<EmbedMedia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<EmbedMedia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<EmbedMedia>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<EmbedField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbedAuthor {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Media proxied through the instance (`/media/{key}`) so clients never hit
/// third-party hosts directly (privacy + SSRF/tracking protection).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbedMedia {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbedField {
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub inline: bool,
}

/// An emoji used as a reaction, status, tag, etc.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReactionEmoji {
    Unicode {
        value: String,
    },
    Custom {
        id: EmojiId,
        name: String,
        #[serde(default)]
        animated: bool,
    },
}

impl ReactionEmoji {
    /// Stable string key used in URLs: the unicode value, or `name:id`.
    pub fn key(&self) -> String {
        match self {
            Self::Unicode { value } => value.clone(),
            Self::Custom { id, name, .. } => format!("{name}:{id}"),
        }
    }
    pub fn parse_key(s: &str) -> Option<Self> {
        if let Some((name, id)) = s.rsplit_once(':')
            && let Ok(id) = id.parse::<EmojiId>()
        {
            return Some(Self::Custom {
                id,
                name: name.to_string(),
                animated: false,
            });
        }
        if s.is_empty() || s.chars().count() > 16 {
            return None;
        }
        Some(Self::Unicode {
            value: s.to_string(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReactionSummary {
    pub emoji: ReactionEmoji,
    pub count: u32,
    /// Whether the current user reacted.
    pub me: bool,
    /// "Super"/burst reactions with particle effect.
    #[serde(default)]
    pub burst_count: u32,
    #[serde(default)]
    pub me_burst: bool,
}

// ─── polls ────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Poll {
    pub question: String,
    pub answers: Vec<PollAnswer>,
    pub allow_multiselect: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    #[serde(default)]
    pub finalized: bool,
    pub total_votes: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PollAnswer {
    pub id: u8,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<ReactionEmoji>,
    pub votes: u32,
    #[serde(default)]
    pub me_voted: bool,
}

/// Saved/bookmarked message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub message: Message,
    pub saved_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Search hit with surrounding context.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchResults {
    pub total: u32,
    pub messages: Vec<Message>,
}
