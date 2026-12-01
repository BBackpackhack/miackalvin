//! Pure UI logic (no DOM): unit-tested natively with `cargo test -p miackalvin-ui`.

// composer workstream: rich composer + expression picker logic.
pub mod composer;
pub mod dates;
pub mod format;
pub mod fuzzy;
pub mod grouping;
pub mod mentions;
pub mod qr;
// passkeys: WebAuthn JSON <-> browser credential mapping
pub mod webauthn;
// voice: call layout, preferences / keybinds, media errors & chimes
// voice: engine selection, call layout, preferences / keybinds, media errors & chimes
pub mod voice_engine;
pub mod voice_layout;
pub mod voice_media;
pub mod voice_settings;
// ── community (search, links, forum, events) ──
pub mod community_events;
pub mod community_forum;
pub mod community_links;
pub mod community_search;
// ── admin workstream (guild/channel settings, instance admin) ──
pub mod admin;
pub mod admin_audit;
pub mod admin_automod;
pub mod admin_perms;
pub mod admin_reorder;
