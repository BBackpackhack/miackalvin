//! Bookkeeping for the SFU's `TrackMap` (which `mid` carries whose media).

use crate::{TrackInfo, TrackKind, UserId};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum TrackChange {
    Added(TrackInfo),
    Removed(TrackInfo),
}

/// Current remote tracks keyed by mid. Each `TrackMap` from the SFU is the
/// complete set of tracks it forwards to us; [`RemoteTracks::apply`] diffs it.
#[derive(Clone, Debug, Default)]
pub struct RemoteTracks {
    by_mid: BTreeMap<String, TrackInfo>,
}

impl RemoteTracks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the map, returning removals first, then additions. Tracks
    /// owned by `me` are ignored.
    pub fn apply(&mut self, tracks: Vec<TrackInfo>, me: Option<UserId>) -> Vec<TrackChange> {
        let mut next: BTreeMap<String, TrackInfo> = BTreeMap::new();
        for t in tracks {
            if Some(t.user_id) == me {
                continue;
            }
            next.insert(t.mid.clone(), t);
        }
        let mut out = vec![];
        for (mid, old) in &self.by_mid {
            if next.get(mid) != Some(old) {
                out.push(TrackChange::Removed(old.clone()));
            }
        }
        for (mid, new) in &next {
            if self.by_mid.get(mid) != Some(new) {
                out.push(TrackChange::Added(new.clone()));
            }
        }
        self.by_mid = next;
        out
    }

    pub fn get(&self, mid: &str) -> Option<&TrackInfo> {
        self.by_mid.get(mid)
    }

    pub fn mid_of(&self, user: UserId, kind: TrackKind) -> Option<&str> {
        self.by_mid
            .values()
            .find(|t| t.user_id == user && t.kind == kind)
            .map(|t| t.mid.as_str())
    }

    pub fn iter(&self) -> impl Iterator<Item = &TrackInfo> {
        self.by_mid.values()
    }

    pub fn len(&self) -> usize {
        self.by_mid.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_mid.is_empty()
    }

    /// Remove everything, returning the removed tracks.
    pub fn clear(&mut self) -> Vec<TrackInfo> {
        std::mem::take(&mut self.by_mid).into_values().collect()
    }
}

/// Whether a track kind carries audio.
pub fn is_audio(kind: TrackKind) -> bool {
    matches!(kind, TrackKind::Audio | TrackKind::ScreenAudio)
}

/// Whether a track kind is part of a Go Live stream.
pub fn is_screen(kind: TrackKind) -> bool {
    matches!(kind, TrackKind::ScreenVideo | TrackKind::ScreenAudio)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(mid: &str, user: u128, kind: TrackKind) -> TrackInfo {
        TrackInfo {
            mid: mid.into(),
            user_id: UserId(uuid_from(user)),
            kind,
        }
    }

    fn uuid_from(v: u128) -> uuid::Uuid {
        uuid::Uuid::from_u128(v)
    }

    #[test]
    fn diffing() {
        let me = UserId(uuid_from(99));
        let mut r = RemoteTracks::new();
        let ch = r.apply(
            vec![
                t("a", 1, TrackKind::Audio),
                t("b", 2, TrackKind::Audio),
                t("x", 99, TrackKind::Audio),
            ],
            Some(me),
        );
        assert_eq!(ch.len(), 2);
        assert!(ch.iter().all(|c| matches!(c, TrackChange::Added(_))));
        assert_eq!(r.len(), 2);
        assert_eq!(r.mid_of(UserId(uuid_from(2)), TrackKind::Audio), Some("b"));

        // b removed, c added, a unchanged
        let ch = r.apply(
            vec![t("a", 1, TrackKind::Audio), t("c", 2, TrackKind::Video)],
            Some(me),
        );
        assert_eq!(
            ch,
            vec![
                TrackChange::Removed(t("b", 2, TrackKind::Audio)),
                TrackChange::Added(t("c", 2, TrackKind::Video)),
            ]
        );
        // mid reused for another user → removed + added
        let ch = r.apply(
            vec![t("a", 3, TrackKind::Audio), t("c", 2, TrackKind::Video)],
            Some(me),
        );
        assert_eq!(ch.len(), 2);
        assert_eq!(r.get("a").unwrap().user_id, UserId(uuid_from(3)));
        assert_eq!(r.clear().len(), 2);
        assert!(r.is_empty());
    }

    #[test]
    fn kinds() {
        assert!(is_audio(TrackKind::ScreenAudio));
        assert!(!is_audio(TrackKind::Video));
        assert!(is_screen(TrackKind::ScreenVideo));
        assert!(!is_screen(TrackKind::Audio));
    }
}
