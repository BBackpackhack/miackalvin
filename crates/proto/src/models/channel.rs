use super::{ReactionEmoji, Timestamp, User};
use crate::ids::*;
use crate::permissions::PermissionOverwrite;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Text,
    Voice,
    Category,
    /// Followable announcement channel.
    Announcement,
    /// Each post is a thread; supports tags.
    Forum,
    /// Speaker/audience voice channel.
    Stage,
    Dm,
    GroupDm,
    PublicThread,
    PrivateThread,
}

impl ChannelKind {
    pub fn is_voice(self) -> bool {
        matches!(self, Self::Voice | Self::Stage | Self::Dm | Self::GroupDm)
    }
    pub fn is_text(self) -> bool {
        matches!(
            self,
            Self::Text
                | Self::Announcement
                | Self::Voice // voice channels have text chat too
                | Self::Stage
                | Self::Dm
                | Self::GroupDm
                | Self::PublicThread
                | Self::PrivateThread
        )
    }
    pub fn is_thread(self) -> bool {
        matches!(self, Self::PublicThread | Self::PrivateThread)
    }
    pub fn is_private(self) -> bool {
        matches!(self, Self::Dm | Self::GroupDm)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: ChannelId,
    pub kind: ChannelKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<GuildId>,
    /// Empty for 1:1 DMs.
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default)]
    pub position: i32,
    /// Category (for guild channels) or parent channel (for threads).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<ChannelId>,
    #[serde(default)]
    pub nsfw: bool,
    /// Seconds between messages per user (0 = off).
    #[serde(default)]
    pub slowmode_secs: u32,
    /// End-to-end encrypted with MLS. Immutable after creation.
    #[serde(default)]
    pub e2ee: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overwrites: Vec<PermissionOverwrite>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_id: Option<MessageId>,
    // voice
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_limit: Option<u32>,
    // dm / group dm
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipients: Vec<User>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<UserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<super::Asset>,
    // forum
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_tags: Vec<ForumTag>,
    // thread
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadMeta>,
    /// Announcement channel ids this channel follows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub followed: Vec<ChannelId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ForumTag {
    pub id: ForumTagId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<ReactionEmoji>,
    #[serde(default)]
    pub moderated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadMeta {
    pub owner_id: UserId,
    /// Message the thread was started from, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starter_message_id: Option<MessageId>,
    pub archived: bool,
    pub locked: bool,
    pub message_count: u32,
    pub member_count: u32,
    #[serde(default)]
    pub applied_tags: Vec<ForumTagId>,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<Timestamp>,
}

/// Per-channel read marker for the current user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReadState {
    pub channel_id: ChannelId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_read_message_id: Option<MessageId>,
    pub mention_count: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationLevel {
    #[default]
    Default,
    All,
    Mentions,
    Nothing,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NotificationSettings {
    pub level: NotificationLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted_until: Option<Timestamp>,
    #[serde(default)]
    pub suppress_everyone: bool,
}
