# Miackalvin — contributor guide

Self-hosted, secure, Discord-style chat. **Server and client are both Rust.**
Plan: `docs/plan.md`. Protocol contract: `crates/proto` (read it first).

## Layout
- `crates/proto` — wire types, REST DTOs (`rest.rs`), route table (`routes.rs`), gateway protocol (`gateway.rs`), permissions (`permissions.rs`), theme tokens (`theme.rs`), validation/limits. Compiles to wasm. **Any wire change goes here first.**
- `crates/markdown` — Discord-flavoured markdown → safe AST (no raw HTML ever).
- `crates/crypto` — MLS (openmls) E2EE, cross-signing, key backup.
- `crates/client-core` — platform-agnostic client (HTTP, gateway, store). native + wasm.
- `crates/sfu`, `crates/voice-*` — WebRTC SFU and client media engines.
- `server/` — axum server. `api/<module>.rs` per feature area, each exposing `router()`. Shared helpers: `db.rs` (row→model mappers), `perms.rs` (cached permission checks), `bus.rs` (`state.dispatch(Target, Event)`), `media/` (storage, uploads, SSRF-safe fetch).
- `apps/ui` — Leptos CSR web UI (also embedded by the desktop app). `apps/desktop` — Tauri 2 shell.

## Server conventions
- Handlers: `async fn h(State(state): State<AppState>, auth: Auth, Path(..), Json(..)) -> ApiResult<axum::Json<T>>`. Use the `api::{Json, Path, Query}` extractors (error envelope), `api::no_content()` for 204.
- **Authorization on every route**: `state.perms.channel(user, cid)` / `require_channel(..)` / `require_guild(..)`. Return `not_found` (not forbidden) when the user can't see a resource, to avoid leaking existence.
- After changing roles/channels/overwrites/ownership call `state.perms.invalidate_guild(g)`; after a member's roles/timeout/pending change call `invalidate_member(g, u)`.
- After committing a change, dispatch the gateway event with the narrowest `Target` (e.g. `Target::GuildChannel { guild, channel, perm: Permissions::VIEW_CHANNEL }` for messages).
- Moderation actions write the audit log via `db::audit(..)`.
- Enforce `miackalvin_proto::limits` and `validate::*`; use `error::Validator` for multi-field errors.
- Rate-limit writes with `state.ratelimit.enforce(key, quotas::…)`.
- Never fetch user-supplied URLs except via `media::fetch::safe_get`.
- SQL: runtime `sqlx::query`/`query_as` with binds only — never interpolate user input into SQL strings.
- E2EE channels: server stores/relays ciphertext only; never index or inspect it.

## Testing
- `scripts/dev-db.sh` starts Postgres on :55432 (tests use `TEST_DATABASE_URL`, default matches).
- Server integration tests: `server/tests/*.rs` using `tests/common` (`TestServer::start()`, `srv.user("alice")`, `client.get/post/patch/put/delete`, `client.gateway()` + `gw.expect(|e| ...)`).
- Every endpoint needs a happy-path test **and** an authorization-failure test.
- `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all`.
- `scripts/clean-test-dbs.sh` drops leftover test databases.

## Style
- `#![forbid(unsafe_code)]` workspace-wide (documented exceptions only in native media crates).
- No `unwrap()` in non-test code; propagate errors.
- Keep modules cohesive; put cross-module helpers in `db.rs`/`perms.rs`/`media/` rather than duplicating.
