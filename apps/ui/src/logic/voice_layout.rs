//! Call view layout maths: the responsive video grid, tile ordering,
//! spotlight selection, simulcast layer choice and connection quality.

use miackalvin_proto::UserId;
use miackalvin_proto::models::VideoQuality;

/// Tile aspect ratio (16:9).
pub const TILE_ASPECT: f64 = 16.0 / 9.0;
/// Gap between tiles (px).
pub const TILE_GAP: f64 = 8.0;

/// Result of [`best_grid`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridLayout {
    pub cols: usize,
    pub rows: usize,
    pub tile_w: f64,
    pub tile_h: f64,
}

impl GridLayout {
    pub const EMPTY: Self = Self {
        cols: 0,
        rows: 0,
        tile_w: 0.0,
        tile_h: 0.0,
    };
}

/// Pick the column count that gives `n` tiles of `aspect` the largest
/// possible size inside a `w`×`h` box with `gap` spacing.
pub fn best_grid(n: usize, w: f64, h: f64, gap: f64, aspect: f64) -> GridLayout {
    if n == 0 || !(w > 0.0 && h > 0.0 && aspect > 0.0) {
        return GridLayout::EMPTY;
    }
    let gap = gap.max(0.0);
    let candidates: Vec<GridLayout> = (1..=n)
        .filter_map(|cols| {
            let rows = n.div_ceil(cols);
            let max_w = (w - gap * (cols as f64 - 1.0)) / cols as f64;
            let max_h = (h - gap * (rows as f64 - 1.0)) / rows as f64;
            if max_w <= 0.0 || max_h <= 0.0 {
                return None;
            }
            let tile_w = max_w.min(max_h * aspect);
            Some(GridLayout {
                cols,
                rows,
                tile_w: tile_w.floor(),
                tile_h: (tile_w / aspect).floor(),
            })
        })
        .collect();
    let Some(biggest) = candidates.iter().map(|c| c.tile_w).reduce(f64::max) else {
        return GridLayout::EMPTY;
    };
    // Near-ties (within 3 %) follow the box's orientation: more columns in
    // a landscape box, fewer in a portrait one.
    let near = candidates.iter().filter(|c| c.tile_w >= biggest * 0.97);
    let pick = if w >= h {
        near.max_by_key(|c| c.cols)
    } else {
        near.min_by_key(|c| c.cols)
    };
    pick.copied().unwrap_or(GridLayout::EMPTY)
}

/// What a tile shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TileKey {
    /// A participant: camera, or avatar when the camera is off.
    User(UserId),
    /// A participant's Go Live screen share.
    Stream(UserId),
}

impl TileKey {
    pub fn user(self) -> UserId {
        match self {
            TileKey::User(u) | TileKey::Stream(u) => u,
        }
    }
    pub fn is_stream(self) -> bool {
        matches!(self, TileKey::Stream(_))
    }
}

/// Input for [`order_tiles`].
#[derive(Clone, Debug, PartialEq)]
pub struct TileInfo {
    pub key: TileKey,
    pub name: String,
    pub is_me: bool,
    pub has_video: bool,
}

/// Display order: screen shares, then cameras, then avatars; the local
/// user first inside each group, everyone else alphabetically.
pub fn order_tiles(mut tiles: Vec<TileInfo>) -> Vec<TileKey> {
    tiles.sort_by(|a, b| {
        let rank = |t: &TileInfo| match (t.key.is_stream(), t.has_video) {
            (true, _) => 0,
            (false, true) => 1,
            (false, false) => 2,
        };
        rank(a)
            .cmp(&rank(b))
            .then(b.is_me.cmp(&a.is_me))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then(a.key.cmp(&b.key))
    });
    tiles.into_iter().map(|t| t.key).collect()
}

/// The tile shown large in focus mode: the pinned one if it still exists,
/// otherwise (when `auto_stream`) the first stream that is being watched.
pub fn focus_tile(
    pinned: Option<TileKey>,
    tiles: &[TileKey],
    watched_streams: &[UserId],
    auto_stream: bool,
) -> Option<TileKey> {
    if let Some(p) = pinned.filter(|p| tiles.contains(p)) {
        return Some(p);
    }
    if !auto_stream {
        return None;
    }
    tiles
        .iter()
        .copied()
        .find(|t| matches!(t, TileKey::Stream(u) if watched_streams.contains(u)))
}

/// Simulcast layer for a camera tile rendered at `h` CSS pixels (times
/// the device pixel ratio). Layers are 180p / 360p / 720p.
pub fn quality_for_height(h: f64, dpr: f64) -> VideoQuality {
    let px = h * if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    if px <= 240.0 {
        VideoQuality::Low
    } else if px <= 480.0 {
        VideoQuality::Medium
    } else {
        VideoQuality::High
    }
}

/// Coarse connection quality for the voice panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PingQuality {
    Unknown,
    Good,
    Fair,
    Poor,
}

impl PingQuality {
    pub fn from_rtt(rtt_ms: Option<f32>, loss_pct: f32) -> Self {
        let Some(rtt) = rtt_ms.filter(|r| r.is_finite() && *r >= 0.0) else {
            return Self::Unknown;
        };
        if rtt > 300.0 || loss_pct > 10.0 {
            Self::Poor
        } else if rtt > 120.0 || loss_pct > 3.0 {
            Self::Fair
        } else {
            Self::Good
        }
    }

    pub fn class(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Good => "good",
            Self::Fair => "fair",
            Self::Poor => "poor",
        }
    }
}

/// Packet loss in percent from cumulative counters.
pub fn loss_percent(received: u64, lost: u64) -> f32 {
    let total = received.saturating_add(lost);
    if total == 0 {
        0.0
    } else {
        (lost as f64 / total as f64 * 100.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid(n: u128) -> UserId {
        UserId(uuid::Uuid::from_u128(n))
    }

    #[test]
    fn grid_single_tile_fills_the_box() {
        let g = best_grid(1, 1600.0, 900.0, 8.0, TILE_ASPECT);
        assert_eq!((g.cols, g.rows), (1, 1));
        assert_eq!(g.tile_w, 1600.0);
        assert_eq!(g.tile_h, 900.0);
        // a tall box is width-limited
        let g = best_grid(1, 400.0, 900.0, 8.0, TILE_ASPECT);
        assert_eq!(g.tile_w, 400.0);
        assert_eq!(g.tile_h, 225.0);
    }

    #[test]
    fn grid_picks_columns_by_shape() {
        // wide: side by side
        let g = best_grid(2, 1600.0, 500.0, 8.0, TILE_ASPECT);
        assert_eq!((g.cols, g.rows), (2, 1));
        // tall: stacked
        let g = best_grid(2, 600.0, 1000.0, 8.0, TILE_ASPECT);
        assert_eq!((g.cols, g.rows), (1, 2));
        // four in a 16:9 box: 2×2
        let g = best_grid(4, 1600.0, 900.0, 8.0, TILE_ASPECT);
        assert_eq!((g.cols, g.rows), (2, 2));
        // three in a squarish landscape box: a single column would be
        // marginally bigger, but 2 + 1 reads better
        let g = best_grid(3, 752.0, 650.0, 8.0, TILE_ASPECT);
        assert_eq!((g.cols, g.rows), (2, 2));
        // …while a portrait box keeps the column
        let g = best_grid(3, 650.0, 752.0, 8.0, TILE_ASPECT);
        assert_eq!((g.cols, g.rows), (1, 3));
        // tiles always fit
        for n in 1..40 {
            for (w, h) in [(1280.0, 720.0), (390.0, 700.0), (2560.0, 600.0)] {
                let g = best_grid(n, w, h, 8.0, TILE_ASPECT);
                assert!(g.cols * g.rows >= n, "n={n}");
                assert!(g.cols as f64 * g.tile_w + (g.cols as f64 - 1.0) * 8.0 <= w + 0.01);
                assert!(g.rows as f64 * g.tile_h + (g.rows as f64 - 1.0) * 8.0 <= h + 0.01);
                assert!(g.tile_w > 0.0);
            }
        }
    }

    #[test]
    fn grid_degenerate_inputs() {
        assert_eq!(
            best_grid(0, 800.0, 600.0, 8.0, TILE_ASPECT),
            GridLayout::EMPTY
        );
        assert_eq!(
            best_grid(3, 0.0, 600.0, 8.0, TILE_ASPECT),
            GridLayout::EMPTY
        );
        assert_eq!(
            best_grid(3, f64::NAN, 600.0, 8.0, TILE_ASPECT),
            GridLayout::EMPTY
        );
        // gaps larger than the box → nothing fits
        assert_eq!(
            best_grid(3, 10.0, 10.0, 50.0, TILE_ASPECT),
            GridLayout::EMPTY
        );
    }

    #[test]
    fn tile_order() {
        let tiles = vec![
            TileInfo {
                key: TileKey::User(uid(1)),
                name: "zed".into(),
                is_me: false,
                has_video: false,
            },
            TileInfo {
                key: TileKey::User(uid(2)),
                name: "Amy".into(),
                is_me: false,
                has_video: true,
            },
            TileInfo {
                key: TileKey::User(uid(3)),
                name: "me".into(),
                is_me: true,
                has_video: false,
            },
            TileInfo {
                key: TileKey::Stream(uid(1)),
                name: "zed".into(),
                is_me: false,
                has_video: true,
            },
            TileInfo {
                key: TileKey::User(uid(4)),
                name: "bob".into(),
                is_me: false,
                has_video: false,
            },
        ];
        assert_eq!(
            order_tiles(tiles),
            vec![
                TileKey::Stream(uid(1)),
                TileKey::User(uid(2)),
                TileKey::User(uid(3)),
                TileKey::User(uid(4)),
                TileKey::User(uid(1)),
            ]
        );
    }

    #[test]
    fn focus_selection() {
        let tiles = [
            TileKey::Stream(uid(1)),
            TileKey::User(uid(1)),
            TileKey::User(uid(2)),
        ];
        assert_eq!(
            focus_tile(Some(TileKey::User(uid(2))), &tiles, &[], true),
            Some(TileKey::User(uid(2)))
        );
        // a pin that disappeared falls back to the watched stream
        assert_eq!(
            focus_tile(Some(TileKey::User(uid(9))), &tiles, &[uid(1)], true),
            Some(TileKey::Stream(uid(1)))
        );
        assert_eq!(focus_tile(None, &tiles, &[uid(1)], false), None);
        assert_eq!(focus_tile(None, &tiles, &[], true), None);
    }

    #[test]
    fn simulcast_layer_choice() {
        assert_eq!(quality_for_height(120.0, 1.0), VideoQuality::Low);
        assert_eq!(quality_for_height(200.0, 2.0), VideoQuality::Medium);
        assert_eq!(quality_for_height(700.0, 1.0), VideoQuality::High);
        assert_eq!(quality_for_height(300.0, f64::NAN), VideoQuality::Medium);
    }

    #[test]
    fn ping_quality() {
        assert_eq!(PingQuality::from_rtt(None, 0.0), PingQuality::Unknown);
        assert_eq!(PingQuality::from_rtt(Some(40.0), 0.0), PingQuality::Good);
        assert_eq!(PingQuality::from_rtt(Some(40.0), 5.0), PingQuality::Fair);
        assert_eq!(PingQuality::from_rtt(Some(200.0), 0.0), PingQuality::Fair);
        assert_eq!(PingQuality::from_rtt(Some(400.0), 0.0), PingQuality::Poor);
        assert_eq!(
            PingQuality::from_rtt(Some(f32::NAN), 0.0),
            PingQuality::Unknown
        );
        assert_eq!(loss_percent(0, 0), 0.0);
        assert_eq!(loss_percent(90, 10), 10.0);
    }
}
