//! Pure forwarding policy: who receives which track, what a publisher may
//! send, speaking detection and simulcast layer choice. Kept free of str0m
//! types so it can be unit-tested in isolation.

use miackalvin_proto::UserId;
use miackalvin_proto::models::{TrackKind, VideoQuality};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// Audio level (dBov, RFC 6464, negative) at or above which a packet counts as speech.
pub const SPEAKING_LEVEL_DBOV: i8 = -50;
/// Without the audio-level extension: Opus payloads larger than this are
/// treated as speech (silence / DTX frames are a handful of bytes).
pub const SPEAKING_PAYLOAD_BYTES: usize = 40;
/// How long a user stays "speaking" after the last loud packet.
pub const SPEAKING_HANGOVER: Duration = Duration::from_millis(400);
/// Simulcast layers not seen for this long are considered gone.
pub const LAYER_EXPIRY: Duration = Duration::from_millis(1500);
/// Max media tracks (m-lines in receiving direction) accepted per publisher and media kind.
pub const MAX_TRACKS_PER_MEDIA_KIND: usize = 2;

/// What a publisher is allowed to send (derived from its voice state).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Publish {
    /// Microphone audio (false when server-muted, self-muted or stage-suppressed).
    pub audio: bool,
    /// Camera video (voice state `video`, requires STREAM).
    pub video: bool,
    /// Go Live screen video + audio (voice state `streaming`, requires STREAM).
    pub screen: bool,
}

impl Default for Publish {
    fn default() -> Self {
        Self {
            audio: true,
            video: false,
            screen: false,
        }
    }
}

impl Publish {
    pub fn allows(&self, kind: TrackKind) -> bool {
        match kind {
            TrackKind::Audio => self.audio,
            TrackKind::Video => self.video,
            TrackKind::ScreenVideo | TrackKind::ScreenAudio => self.screen,
        }
    }
}

/// Per-subscriber receive preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subscriber {
    /// Deafened (self or server): no audio is forwarded.
    pub deaf: bool,
    /// Users whose Go Live stream this subscriber watches.
    pub watching: BTreeSet<UserId>,
    /// Preferred simulcast quality per publisher (default [`VideoQuality::High`]).
    pub quality: BTreeMap<UserId, VideoQuality>,
}

impl Subscriber {
    /// Whether `sub_user` should have an m-line for `src_user`'s `kind` track.
    /// (Muting/deafening only drop packets; they don't renegotiate.)
    pub fn subscribes(&self, sub_user: UserId, src_user: UserId, kind: TrackKind) -> bool {
        if sub_user == src_user {
            return false;
        }
        match kind {
            TrackKind::Audio | TrackKind::Video => true,
            TrackKind::ScreenVideo | TrackKind::ScreenAudio => self.watching.contains(&src_user),
        }
    }

    /// Whether packets of `kind` are currently forwarded to this subscriber.
    pub fn receives(&self, kind: TrackKind) -> bool {
        !(self.deaf && is_audio(kind))
    }

    pub fn quality_for(&self, src: UserId) -> VideoQuality {
        self.quality
            .get(&src)
            .copied()
            .unwrap_or(VideoQuality::High)
    }
}

pub fn is_audio(kind: TrackKind) -> bool {
    matches!(kind, TrackKind::Audio | TrackKind::ScreenAudio)
}

/// Whether a declared kind is compatible with the m-line's media type.
pub fn kind_matches_media(kind: TrackKind, media_is_audio: bool) -> bool {
    is_audio(kind) == media_is_audio
}

/// Kind for an undeclared incoming track: the first audio m-line is the
/// microphone, a second one is screen audio; likewise camera then screen video.
pub fn default_kind(media_is_audio: bool, existing: &[TrackKind]) -> TrackKind {
    let (first, second) = if media_is_audio {
        (TrackKind::Audio, TrackKind::ScreenAudio)
    } else {
        (TrackKind::Video, TrackKind::ScreenVideo)
    };
    if existing.contains(&first) {
        second
    } else {
        first
    }
}

/// Speech detection for one incoming audio packet.
pub fn is_loud(audio_level: Option<i8>, payload_len: usize) -> bool {
    match audio_level {
        Some(l) => l >= SPEAKING_LEVEL_DBOV,
        None => payload_len > SPEAKING_PAYLOAD_BYTES,
    }
}

/// Speaking if the last loud packet is recent.
pub fn is_speaking(last_loud: Option<Instant>, now: Instant) -> bool {
    last_loud.is_some_and(|t| now.saturating_duration_since(t) <= SPEAKING_HANGOVER)
}

/// Rank of a simulcast rid (0 = lowest). Understands the `l/m/h` scheme used
/// by `voice-web` and Chrome's `q/h/f` scheme (in which `h` is the middle layer).
pub fn layer_rank(rid: &str, all: &[&str]) -> u8 {
    let qhf = all.iter().any(|r| r.eq_ignore_ascii_case("f"));
    match rid.to_ascii_lowercase().as_str() {
        "l" | "q" | "lo" | "low" | "0" => 0,
        "m" | "mid" | "1" => 1,
        "h" if qhf => 1,
        "h" | "f" | "hi" | "high" | "2" => 2,
        _ => 1,
    }
}

fn quality_rank(q: VideoQuality) -> u8 {
    match q {
        VideoQuality::Low => 0,
        VideoQuality::Medium => 1,
        VideoQuality::High => 2,
    }
}

/// Pick the layer to forward for `desired` among the currently `available`
/// rids: the best layer not above the desired one, else the lowest above it.
pub fn choose_layer<'a>(available: &[&'a str], desired: VideoQuality) -> Option<&'a str> {
    let want = quality_rank(desired);
    let mut ranked: Vec<(u8, &'a str)> = available
        .iter()
        .map(|r| (layer_rank(r, available), *r))
        .collect();
    ranked.sort();
    ranked
        .iter()
        .rev()
        .find(|(rank, _)| *rank <= want)
        .or_else(|| ranked.first())
        .map(|(_, r)| *r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(v: u128) -> UserId {
        UserId(uuid::Uuid::from_u128(v))
    }

    #[test]
    fn subscriptions() {
        let mut s = Subscriber::default();
        let (me, a) = (u(1), u(2));
        assert!(!s.subscribes(me, me, TrackKind::Audio));
        assert!(s.subscribes(me, a, TrackKind::Audio));
        assert!(s.subscribes(me, a, TrackKind::Video));
        assert!(!s.subscribes(me, a, TrackKind::ScreenVideo));
        assert!(!s.subscribes(me, a, TrackKind::ScreenAudio));
        s.watching.insert(a);
        assert!(s.subscribes(me, a, TrackKind::ScreenVideo));
        assert!(s.subscribes(me, a, TrackKind::ScreenAudio));
        assert!(s.receives(TrackKind::Audio));
        s.deaf = true;
        assert!(!s.receives(TrackKind::Audio));
        assert!(!s.receives(TrackKind::ScreenAudio));
        assert!(s.receives(TrackKind::Video));
        assert_eq!(s.quality_for(a), VideoQuality::High);
        s.quality.insert(a, VideoQuality::Low);
        assert_eq!(s.quality_for(a), VideoQuality::Low);
    }

    #[test]
    fn publish_permissions() {
        let p = Publish::default();
        assert!(p.allows(TrackKind::Audio));
        assert!(!p.allows(TrackKind::Video));
        assert!(!p.allows(TrackKind::ScreenAudio));
        let p = Publish {
            audio: false,
            video: true,
            screen: true,
        };
        assert!(!p.allows(TrackKind::Audio));
        assert!(p.allows(TrackKind::ScreenAudio));
        assert!(p.allows(TrackKind::Video));
    }

    #[test]
    fn kinds() {
        assert_eq!(default_kind(true, &[]), TrackKind::Audio);
        assert_eq!(
            default_kind(true, &[TrackKind::Audio]),
            TrackKind::ScreenAudio
        );
        assert_eq!(default_kind(false, &[TrackKind::Audio]), TrackKind::Video);
        assert_eq!(
            default_kind(false, &[TrackKind::Video]),
            TrackKind::ScreenVideo
        );
        assert!(kind_matches_media(TrackKind::ScreenAudio, true));
        assert!(!kind_matches_media(TrackKind::ScreenVideo, true));
    }

    #[test]
    fn speaking() {
        assert!(is_loud(Some(-20), 3));
        assert!(!is_loud(Some(-90), 300));
        assert!(is_loud(None, 160));
        assert!(!is_loud(None, 5));
        let t = Instant::now();
        assert!(is_speaking(Some(t), t + Duration::from_millis(100)));
        assert!(!is_speaking(Some(t), t + Duration::from_millis(900)));
        assert!(!is_speaking(None, t));
    }

    #[test]
    fn layers() {
        let lmh = ["h", "l", "m"];
        assert_eq!(choose_layer(&lmh, VideoQuality::High), Some("h"));
        assert_eq!(choose_layer(&lmh, VideoQuality::Medium), Some("m"));
        assert_eq!(choose_layer(&lmh, VideoQuality::Low), Some("l"));
        // high layer disappeared (bandwidth limited sender)
        assert_eq!(choose_layer(&["l", "m"], VideoQuality::High), Some("m"));
        // only high available, low requested
        assert_eq!(choose_layer(&["h"], VideoQuality::Low), Some("h"));
        // chrome q/h/f naming
        let qhf = ["q", "h", "f"];
        assert_eq!(choose_layer(&qhf, VideoQuality::Medium), Some("h"));
        assert_eq!(choose_layer(&qhf, VideoQuality::High), Some("f"));
        assert_eq!(choose_layer(&[], VideoQuality::High), None);
    }
}
