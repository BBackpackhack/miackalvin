//! Realtime gateway protocol (WebSocket at [`crate::routes::GATEWAY`]).
//!
//! Lifecycle:
//! 1. Server → `Hello { heartbeat_ms }`
//! 2. Client → `Identify` (or `Resume` to replay missed events)
//! 3. Server → `Dispatch(Ready)` (or replayed dispatches + `Dispatch(Resumed)`)
//! 4. Client sends `Heartbeat { seq }` every `heartbeat_ms`; server replies
//!    `HeartbeatAck`. Missing two heartbeats closes the socket.
//!
//! Frames are JSON text (`encoding=json`) or MessagePack binary
//! (`encoding=msgpack`), negotiated by the `?encoding=` query parameter.

use crate::ids::*;
use crate::models::*;
use serde::{Deserialize, Serialize};

/// WebSocket close codes used by the server.
pub mod close {
    pub const UNKNOWN_ERROR: u16 = 4000;
    pub const UNKNOWN_OPCODE: u16 = 4001;
    pub const DECODE_ERROR: u16 = 4002;
    pub const NOT_AUTHENTICATED: u16 = 4003;
    pub const AUTH_FAILED: u16 = 4004;
    pub const ALREADY_AUTHENTICATED: u16 = 4005;
    pub const INVALID_SEQ: u16 = 4007;
    pub const RATE_LIMITED: u16 = 4008;
    pub const SESSION_TIMED_OUT: u16 = 4009;
    pub const INVALID_VERSION: u16 = 4012;
    pub const HEARTBEAT_TIMEOUT: u16 = 4013;
    pub const SESSION_REVOKED: u16 = 4014;

    /// Whether a client should automatically reconnect after this close code.
    pub fn should_reconnect(code: u16) -> bool {
        !matches!(code, AUTH_FAILED | INVALID_VERSION | SESSION_REVOKED)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    #[default]
    Json,
    Msgpack,
}

/// Client → server frames.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", content = "d", rename_all = "snake_case")]
pub enum ClientMessage {
    Identify(Identify),
    Resume(Resume),
    Heartbeat {
        seq: Option<u64>,
    },
    UpdatePresence(UpdatePresence),
    /// Request (lazy) member list / presence updates for a guild.
    Subscribe(Subscribe),
    /// Join/leave/move voice or update self-mute/deaf/video/stream.
    UpdateVoiceState(UpdateVoiceState),
    VoiceSignal(VoiceSignal),
    /// Request offline members by id (for mention rendering).
    RequestMembers {
        guild_id: GuildId,
        user_ids: Vec<UserId>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Identify {
    pub token: String,
    pub protocol_version: u32,
    #[serde(default)]
    pub properties: ClientProperties,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence: Option<UpdatePresence>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ClientProperties {
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub client: String,
    #[serde(default)]
    pub client_version: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resume {
    pub token: String,
    pub session_id: String,
    /// Last sequence number received.
    pub seq: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdatePresence {
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_status: Option<CustomStatus>,
    #[serde(default)]
    pub activities: Vec<Activity>,
    #[serde(default)]
    pub afk: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Subscribe {
    pub guild_id: GuildId,
    /// Subscribe to typing events for these channels.
    #[serde(default)]
    pub channels: Vec<ChannelId>,
    /// Receive the member list (with presence) for the guild.
    #[serde(default)]
    pub members: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateVoiceState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<GuildId>,
    /// `None` = leave voice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<ChannelId>,
    pub self_mute: bool,
    pub self_deaf: bool,
    #[serde(default)]
    pub self_video: bool,
    #[serde(default)]
    pub self_stream: bool,
}

/// Server → client frames.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", content = "d", rename_all = "snake_case")]
pub enum ServerMessage {
    Hello {
        heartbeat_ms: u64,
        protocol_version: u32,
    },
    HeartbeatAck,
    /// `seq` increases by 1 per dispatch per session; used for resume.
    Dispatch {
        seq: u64,
        event: Box<Event>,
    },
    /// Resume failed — client must re-identify (and refetch state).
    InvalidSession {
        resumable: bool,
    },
    /// Server asks the client to reconnect (and resume) — e.g. during deploys.
    Reconnect,
}

/// Everything that can happen. Clients apply these to their local store.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "d", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Event {
    Ready(Box<Ready>),
    Resumed,

    // guilds
    GuildCreate(Box<GuildFull>),
    GuildUpdate(Guild),
    /// Left / kicked / banned / guild deleted.
    GuildDelete {
        guild_id: GuildId,
        unavailable: bool,
    },
    GuildOnboardingUpdate {
        guild_id: GuildId,
        onboarding: Onboarding,
    },

    // channels
    ChannelCreate(Channel),
    ChannelUpdate(Channel),
    ChannelDelete {
        channel_id: ChannelId,
        guild_id: Option<GuildId>,
    },
    ChannelPinsUpdate {
        channel_id: ChannelId,
        last_pin_at: Option<Timestamp>,
    },
    ThreadCreate(Channel),
    ThreadUpdate(Channel),
    ThreadDelete {
        channel_id: ChannelId,
        parent_id: ChannelId,
    },

    // roles
    RoleCreate(Role),
    RoleUpdate(Role),
    RoleDelete {
        guild_id: GuildId,
        role_id: RoleId,
    },

    // members
    MemberAdd(Member),
    MemberUpdate(Member),
    MemberRemove {
        guild_id: GuildId,
        user_id: UserId,
    },
    /// Chunk sent in reply to `Subscribe{members:true}` / `RequestMembers`.
    MembersChunk {
        guild_id: GuildId,
        members: Vec<Member>,
        presences: Vec<Presence>,
    },
    BanAdd {
        guild_id: GuildId,
        user_id: UserId,
    },
    BanRemove {
        guild_id: GuildId,
        user_id: UserId,
    },

    // users & presence
    UserUpdate(User),
    /// Current user's private data changed (email, mfa, …).
    CurrentUserUpdate(Box<CurrentUser>),
    PresenceUpdate(Presence),
    RelationshipAdd(Relationship),
    RelationshipRemove {
        user_id: UserId,
    },
    UserSettingsUpdate(Box<UserSettings>),

    // messages
    MessageCreate(Box<Message>),
    MessageUpdate(Box<Message>),
    MessageDelete {
        channel_id: ChannelId,
        message_id: MessageId,
    },
    MessageDeleteBulk {
        channel_id: ChannelId,
        message_ids: Vec<MessageId>,
    },
    ReactionAdd {
        channel_id: ChannelId,
        message_id: MessageId,
        user_id: UserId,
        emoji: ReactionEmoji,
        #[serde(default)]
        burst: bool,
    },
    ReactionRemove {
        channel_id: ChannelId,
        message_id: MessageId,
        user_id: UserId,
        emoji: ReactionEmoji,
        #[serde(default)]
        burst: bool,
    },
    ReactionRemoveAll {
        channel_id: ChannelId,
        message_id: MessageId,
    },
    PollVote {
        channel_id: ChannelId,
        message_id: MessageId,
        user_id: UserId,
        answer_id: u8,
        added: bool,
    },
    TypingStart {
        channel_id: ChannelId,
        user_id: UserId,
        at: Timestamp,
    },
    ReadStateUpdate(ReadState),
    MentionCreate {
        channel_id: ChannelId,
        message_id: MessageId,
        guild_id: Option<GuildId>,
    },

    // expressions
    EmojisUpdate {
        guild_id: GuildId,
        emojis: Vec<Emoji>,
    },
    StickersUpdate {
        guild_id: GuildId,
        stickers: Vec<Sticker>,
    },
    SoundsUpdate {
        guild_id: GuildId,
        sounds: Vec<Sound>,
    },
    /// Someone in the user's voice channel triggered a soundboard sound.
    SoundboardPlay {
        channel_id: ChannelId,
        user_id: UserId,
        sound_id: SoundId,
        key: String,
        volume: f32,
    },

    // voice
    VoiceStateUpdate(VoiceState),
    /// Credentials/config for the SFU after joining voice.
    VoiceReady(VoiceJoinInfo),
    VoiceSignal(VoiceSignal),

    // events
    EventCreate(ScheduledEvent),
    EventUpdate(ScheduledEvent),
    EventDelete {
        guild_id: GuildId,
        event_id: EventId,
    },

    // invites
    InviteCreate(Invite),
    InviteDelete {
        guild_id: GuildId,
        code: String,
    },

    // e2ee
    MlsMessage(MlsEnvelope),
    DeviceListUpdate {
        user_id: UserId,
    },

    // bots
    InteractionCreate(Box<Interaction>),

    /// Instance admin broadcast / notice.
    Notice {
        message: String,
    },
}

impl Event {
    /// Short name, e.g. "MESSAGE_CREATE" (for logging / metrics).
    pub fn name(&self) -> &'static str {
        // Derive from serde tag without allocating a full serialisation.
        macro_rules! n { ($($v:ident => $s:literal),* $(,)?) => {
            match self { $(Event::$v { .. } => $s,)* }
        }}
        n!(
            Ready => "READY", Resumed => "RESUMED", GuildCreate => "GUILD_CREATE",
            GuildUpdate => "GUILD_UPDATE", GuildDelete => "GUILD_DELETE",
            GuildOnboardingUpdate => "GUILD_ONBOARDING_UPDATE",
            ChannelCreate => "CHANNEL_CREATE", ChannelUpdate => "CHANNEL_UPDATE",
            ChannelDelete => "CHANNEL_DELETE", ChannelPinsUpdate => "CHANNEL_PINS_UPDATE",
            ThreadCreate => "THREAD_CREATE", ThreadUpdate => "THREAD_UPDATE", ThreadDelete => "THREAD_DELETE",
            RoleCreate => "ROLE_CREATE", RoleUpdate => "ROLE_UPDATE", RoleDelete => "ROLE_DELETE",
            MemberAdd => "MEMBER_ADD", MemberUpdate => "MEMBER_UPDATE", MemberRemove => "MEMBER_REMOVE",
            MembersChunk => "MEMBERS_CHUNK", BanAdd => "BAN_ADD", BanRemove => "BAN_REMOVE",
            UserUpdate => "USER_UPDATE", CurrentUserUpdate => "CURRENT_USER_UPDATE",
            PresenceUpdate => "PRESENCE_UPDATE", RelationshipAdd => "RELATIONSHIP_ADD",
            RelationshipRemove => "RELATIONSHIP_REMOVE", UserSettingsUpdate => "USER_SETTINGS_UPDATE",
            MessageCreate => "MESSAGE_CREATE", MessageUpdate => "MESSAGE_UPDATE",
            MessageDelete => "MESSAGE_DELETE", MessageDeleteBulk => "MESSAGE_DELETE_BULK",
            ReactionAdd => "REACTION_ADD", ReactionRemove => "REACTION_REMOVE",
            ReactionRemoveAll => "REACTION_REMOVE_ALL", PollVote => "POLL_VOTE",
            TypingStart => "TYPING_START", ReadStateUpdate => "READ_STATE_UPDATE",
            MentionCreate => "MENTION_CREATE",
            EmojisUpdate => "EMOJIS_UPDATE", StickersUpdate => "STICKERS_UPDATE",
            SoundsUpdate => "SOUNDS_UPDATE", SoundboardPlay => "SOUNDBOARD_PLAY",
            VoiceStateUpdate => "VOICE_STATE_UPDATE", VoiceReady => "VOICE_READY",
            VoiceSignal => "VOICE_SIGNAL",
            EventCreate => "EVENT_CREATE", EventUpdate => "EVENT_UPDATE", EventDelete => "EVENT_DELETE",
            InviteCreate => "INVITE_CREATE", InviteDelete => "INVITE_DELETE",
            MlsMessage => "MLS_MESSAGE", DeviceListUpdate => "DEVICE_LIST_UPDATE",
            InteractionCreate => "INTERACTION_CREATE", Notice => "NOTICE",
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ready {
    pub session_id: String,
    pub user: CurrentUser,
    pub guilds: Vec<GuildFull>,
    pub private_channels: Vec<Channel>,
    pub read_states: Vec<ReadState>,
    pub relationships: Vec<Relationship>,
    /// Presences of friends & DM recipients.
    pub presences: Vec<Presence>,
    pub settings: UserSettings,
    pub instance: InstanceInfo,
    /// Present if the session has a registered E2EE device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<DeviceId>,
}

/// Encode/decode helpers so client and server agree on framing.
pub mod codec {
    use super::*;

    #[derive(Debug, thiserror::Error)]
    pub enum CodecError {
        #[error("json: {0}")]
        Json(#[from] serde_json::Error),
        #[error("msgpack: {0}")]
        Msgpack(String),
        #[error("frame too large")]
        TooLarge,
    }

    pub enum Frame {
        Text(String),
        Binary(Vec<u8>),
    }

    pub fn encode<T: Serialize>(enc: Encoding, v: &T) -> Result<Frame, CodecError> {
        Ok(match enc {
            Encoding::Json => Frame::Text(serde_json::to_string(v)?),
            Encoding::Msgpack => Frame::Binary(msgpack::to_vec(v).map_err(CodecError::Msgpack)?),
        })
    }

    pub fn decode_text<T: for<'de> Deserialize<'de>>(s: &str) -> Result<T, CodecError> {
        if s.len() > crate::limits::GATEWAY_MAX_FRAME {
            return Err(CodecError::TooLarge);
        }
        Ok(serde_json::from_str(s)?)
    }

    pub fn decode_binary<T: for<'de> Deserialize<'de>>(b: &[u8]) -> Result<T, CodecError> {
        if b.len() > crate::limits::GATEWAY_MAX_FRAME {
            return Err(CodecError::TooLarge);
        }
        msgpack::from_slice(b).map_err(CodecError::Msgpack)
    }

    /// MessagePack support is optional to keep wasm bundles small.
    mod msgpack {
        use serde::{Deserialize, Serialize};
        pub fn to_vec<T: Serialize>(_v: &T) -> Result<Vec<u8>, String> {
            #[cfg(feature = "msgpack")]
            {
                return rmp_serde::to_vec_named(_v).map_err(|e| e.to_string());
            }
            #[allow(unreachable_code)]
            Err("msgpack support not compiled in".into())
        }
        pub fn from_slice<T: for<'de> Deserialize<'de>>(_b: &[u8]) -> Result<T, String> {
            #[cfg(feature = "msgpack")]
            {
                return rmp_serde::from_slice(_b).map_err(|e| e.to_string());
            }
            #[allow(unreachable_code)]
            Err("msgpack support not compiled in".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_frames_roundtrip() {
        let m = ClientMessage::Heartbeat { seq: Some(5) };
        let s = serde_json::to_string(&m).unwrap();
        assert_eq!(s, r#"{"op":"heartbeat","d":{"seq":5}}"#);
        assert_eq!(serde_json::from_str::<ClientMessage>(&s).unwrap(), m);
    }

    #[test]
    fn dispatch_shape() {
        let ev = ServerMessage::Dispatch {
            seq: 1,
            event: Box::new(Event::TypingStart {
                channel_id: ChannelId::NIL,
                user_id: UserId::NIL,
                at: chrono::DateTime::UNIX_EPOCH,
            }),
        };
        let v: serde_json::Value = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["op"], "dispatch");
        assert_eq!(v["d"]["event"]["t"], "TYPING_START");
        let back: ServerMessage = serde_json::from_value(v).unwrap();
        assert_eq!(back, ev);
    }

    #[cfg(feature = "msgpack")]
    #[test]
    fn msgpack_roundtrip() {
        let m = ClientMessage::Subscribe(Subscribe {
            guild_id: GuildId::new(),
            channels: vec![],
            members: true,
        });
        let codec::Frame::Binary(b) = codec::encode(Encoding::Msgpack, &m).unwrap() else {
            panic!()
        };
        let back: ClientMessage = codec::decode_binary(&b).unwrap();
        assert_eq!(back, m);
    }
}
