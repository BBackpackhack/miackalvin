use super::Timestamp;
use crate::ids::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceState {
    pub user_id: UserId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<GuildId>,
    /// `None` = disconnected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<ChannelId>,
    pub session_id: SessionId,
    pub self_mute: bool,
    pub self_deaf: bool,
    /// Server-mute / server-deafen by a moderator.
    pub mute: bool,
    pub deaf: bool,
    /// Go Live screen share.
    pub streaming: bool,
    pub video: bool,
    /// Stage: audience member without speak permission.
    #[serde(default)]
    pub suppress: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_to_speak_at: Option<Timestamp>,
}

/// SFU signalling messages, carried over the gateway (`VoiceSignal` op).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceSignal {
    /// Client → server: SDP offer for (re)negotiation.
    Offer { sdp: String },
    /// Server → client: SDP answer.
    Answer { sdp: String },
    /// Server → client: server-initiated renegotiation (new remote tracks).
    ServerOffer { sdp: String },
    /// Client → server: answer to a `ServerOffer`.
    ClientAnswer { sdp: String },
    /// Trickle ICE candidate (either direction). Empty = end of candidates.
    Candidate {
        candidate: String,
        #[serde(default)]
        sdp_mid: Option<String>,
    },
    /// Server → client: which user owns which track (mid). Client → server: the
    /// client declares which of its own mids carry which `TrackKind` (e.g. screen share).
    TrackMap { tracks: Vec<TrackInfo> },
    /// Server → client: users currently speaking (audio level from SFU).
    Speaking { users: Vec<UserId> },
    /// Client → server: choose which video layer to receive from a user.
    SetVideoQuality {
        user_id: UserId,
        quality: VideoQuality,
    },
    /// Client → server: subscribe/unsubscribe a user's stream (Go Live viewers).
    WatchStream { user_id: UserId, watch: bool },
    /// Server → client: how many participants are watching `user_id`'s Go Live stream.
    StreamViewers { user_id: UserId, count: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackInfo {
    pub mid: String,
    pub user_id: UserId,
    pub kind: TrackKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Audio,
    Video,
    ScreenVideo,
    ScreenAudio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoQuality {
    Low,
    Medium,
    High,
}

/// ICE configuration handed to clients when they join voice.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceJoinInfo {
    pub channel_id: ChannelId,
    pub ice_servers: Vec<IceServer>,
    pub bitrate: u32,
}
