//! Pure logic behind the rich composer and the expression pickers.
//!
//! Everything here is DOM-free and unit-tested natively:
//! * [`markdown`] — the editor model: markdown source ⇄ styled lines/spans
//!   (exact partition of the source, so serialising is lossless).
//! * [`edit`] — editing operations on `(source, selection)`: formatting
//!   toggles, line prefixes, list continuation, atomic tokens, code fences.
//! * [`emoji`] — Unicode emoji index (from the `emojis` crate), search,
//!   skin tones, recents/favourites persisted in `UserSettings.extra`,
//!   custom emoji usability rules.
//! * [`commands`] — slash command lookup and option form → interaction values.
//! * [`poll`] — poll creator validation → `NewPoll`.
//! * [`voice`] — voice message waveform maths and formatting.
//! * [`gif`] — how a GIF is sent (as a link to instance-served media) and
//!   recognised again when rendering.

pub mod commands;
pub mod edit;
pub mod emoji;
pub mod gif;
pub mod markdown;
pub mod poll;
pub mod voice;

/// Character counter shown near the length limit: `Some((remaining, over))`
/// once fewer than `warn_at` characters remain.
pub fn counter(chars: usize, max: usize, warn_at: usize) -> Option<(i64, bool)> {
    let remaining = max as i64 - chars as i64;
    (remaining <= warn_at as i64).then_some((remaining, remaining < 0))
}

/// Whole seconds left in a slow-mode cooldown ending at `until_ms`.
pub fn cooldown_left(until_ms: f64, now_ms: f64) -> u32 {
    let left = (until_ms - now_ms) / 1000.0;
    if left <= 0.0 { 0 } else { left.ceil() as u32 }
}

/// `"1:05"` / `"12s"` style countdown label.
pub fn cooldown_label(secs: u32) -> String {
    if secs >= 60 {
        format!("{}:{:02}", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_thresholds() {
        assert_eq!(counter(10, 4000, 500), None);
        assert_eq!(counter(3500, 4000, 500), Some((500, false)));
        assert_eq!(counter(4000, 4000, 500), Some((0, false)));
        assert_eq!(counter(4001, 4000, 500), Some((-1, true)));
    }

    #[test]
    fn cooldowns() {
        assert_eq!(cooldown_left(10_000.0, 10_000.0), 0);
        assert_eq!(cooldown_left(10_001.0, 10_000.0), 1);
        assert_eq!(cooldown_left(15_500.0, 10_000.0), 6);
        assert_eq!(cooldown_left(1.0, 10_000.0), 0);
        assert_eq!(cooldown_label(9), "9s");
        assert_eq!(cooldown_label(65), "1:05");
    }
}
