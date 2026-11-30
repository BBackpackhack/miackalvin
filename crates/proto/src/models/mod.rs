//! Data models shared by REST and gateway payloads.

mod channel;
mod e2ee;
mod expression;
mod guild;
mod message;
mod moderation;
mod user;
mod voice;

pub use channel::*;
pub use e2ee::*;
pub use expression::*;
pub use guild::*;
pub use message::*;
pub use moderation::*;
pub use user::*;
pub use voice::*;

use serde::{Deserialize, Serialize};

pub type Timestamp = chrono::DateTime<chrono::Utc>;

/// Reference to an uploaded media asset. Clients fetch it from
/// `{instance}/media/{key}` (see [`crate::routes::media_url`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Asset {
    /// Content-addressed storage key, e.g. `avatars/3f…a9.webp`.
    pub key: String,
    #[serde(default)]
    pub animated: bool,
}

/// A colour as `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Color(pub u32);

impl Color {
    pub fn to_css(self) -> String {
        format!("#{:06x}", self.0 & 0xFF_FFFF)
    }
    pub fn parse_css(s: &str) -> Option<Self> {
        let h = s.strip_prefix('#')?;
        if h.len() != 6 {
            return None;
        }
        u32::from_str_radix(h, 16).ok().map(Color)
    }
}

/// Solid or two-stop gradient colour (role colours, display-name styles).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorStyle {
    pub primary: Color,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary: Option<Color>,
}

/// Cursor pagination parameters (`?before=&after=&limit=`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<Id> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}
