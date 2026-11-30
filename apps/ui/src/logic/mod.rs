//! Pure UI logic (no DOM): unit-tested natively with `cargo test -p miackalvin-ui`.

pub mod dates;
pub mod format;
pub mod fuzzy;
pub mod grouping;
pub mod mentions;
pub mod qr;
// ── community (search, links, forum, events) ──
pub mod community_events;
pub mod community_forum;
pub mod community_links;
pub mod community_search;
