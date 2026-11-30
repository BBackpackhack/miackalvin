//! Pure UI logic (no DOM): unit-tested natively with `cargo test -p miackalvin-ui`.

pub mod dates;
pub mod format;
pub mod fuzzy;
pub mod grouping;
pub mod mentions;
pub mod qr;
// ── admin workstream (guild/channel settings, instance admin) ──
pub mod admin;
pub mod admin_audit;
pub mod admin_automod;
pub mod admin_perms;
pub mod admin_reorder;
