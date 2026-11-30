//! Strongly-typed identifiers. All ids are UUIDv7 (time-ordered), so sorting by
//! id sorts by creation time, which we rely on for cursor pagination.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id_type {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            /// Generate a fresh time-ordered id.
            pub fn new() -> Self { Self(Uuid::now_v7()) }
            pub const fn from_uuid(u: Uuid) -> Self { Self(u) }
            pub const fn uuid(&self) -> Uuid { self.0 }
            pub const NIL: Self = Self(Uuid::nil());
        }

        impl Default for $name {
            fn default() -> Self { Self::new() }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }

        impl std::str::FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> { Uuid::parse_str(s).map(Self) }
        }

        impl From<Uuid> for $name {
            fn from(u: Uuid) -> Self { Self(u) }
        }

        impl From<$name> for Uuid {
            fn from(i: $name) -> Uuid { i.0 }
        }
    )*};
}

id_type!(
    UserId,
    GuildId,
    ChannelId,
    MessageId,
    /// Note: the `@everyone` role of a guild has the same UUID as the guild.
    RoleId,
    EmojiId,
    StickerId,
    AttachmentId,
    SessionId,
    DeviceId,
    WebhookId,
    SoundId,
    GifId,
    EventId,
    EffectId,
    DecorationId,
    AuditLogId,
    ReportId,
    CommandId,
    InteractionId,
    AutomodRuleId,
    ForumTagId,
);

impl GuildId {
    /// The id of this guild's implicit `@everyone` role.
    pub const fn everyone_role(&self) -> RoleId {
        RoleId(self.0)
    }
}

impl RoleId {
    pub fn is_everyone_of(&self, guild: GuildId) -> bool {
        self.0 == guild.0
    }
}
