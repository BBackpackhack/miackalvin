# Acceptance matrix

Each feature maps to the automated tests that prove it works. Status is filled in by the final test pass (`scripts/test-all.sh`).

Layers:
- **S** — server integration tests (`server/tests/*.rs`, real Postgres)
- **C** — client-core against a live server (`crates/client-core/tests`)
- **L** — library unit and property tests
- **E** — browser end-to-end tests (Playwright against the served web build)
- **V** — voice media tests (native engine ↔ SFU)

| # | Feature | Layer | Test(s) | Status |
|---|---|---|---|---|
| 1 | Register / login / logout / sessions / revoke | S, C | `server/tests/auth.rs`, client-core auth | ✅ |
| 2 | First user becomes admin; registration modes (open/invite/approval/closed) | S | auth, admin | ✅ |
| 3 | TOTP 2FA + recovery codes | S | `auth.rs::totp_flow` | ✅ |
| 4 | Passkeys (WebAuthn) ceremony endpoints | S | webauthn | ✅ full flows with a software authenticator (register, 2FA, passwordless, replay/origin/clone rejection) |
| 5 | CSRF for cookie auth; WS origin check | S | `auth.rs::csrf_required_for_cookie_auth` | ✅ |
| 6 | Profile: display name, bio, pronouns, avatar, banner, accent, name styles | S, E | `auth.rs::profile_update…`, uploads | ✅ |
| 7 | Profile effects + avatar decorations catalogue and equip | S, E | admin (cosmetics), users | ✅ |
| 8 | Guild create (templates), update, delete, leave | S, E | guilds, spine | ✅ |
| 9 | Channels CRUD, categories, positions, kinds (text/voice/announcement/forum/stage) | S | channels | ✅ |
| 10 | Roles CRUD, hierarchy, permission overwrites, cache invalidation | S, L | roles, channels, `proto::permissions` proptests | ✅ |
| 11 | Invites (expiry, max uses, vanity), join, bans block join | S | spine, invites, moderation | ✅ |
| 12 | Members list, nicknames, kick, ban, timeout | S | members, moderation | ✅ |
| 13 | Audit log | S | moderation | ✅ |
| 14 | Messages: send/edit/delete/bulk, replies, mentions, history pagination | S, C, E | spine, messages | ✅ |
| 15 | Slow mode, permission-filtered fan-out | S | messages | ✅ |
| 16 | Markdown rendering (safe AST), code highlighting | L, E | `crates/markdown` | ✅ AST parser + DOM renderer (property-tested round trip, browser-verified) |
| 17 | Rich text composer (shortcuts, toolbar, autocomplete) | E | ui composer | ✅ (browser-verified by workstream) |
| 18 | Attachments (sniffing, EXIF strip, thumbnails), voice messages | S, E | uploads, messages | ✅ |
| 19 | Link embeds (SSRF-safe) | S, L | embeds, `media::fetch` | ✅ |
| 20 | Reactions (unicode, custom, burst) | S, E | reactions | ✅ |
| 21 | Pins, bookmarks, mentions inbox | S | messages, social | ✅ |
| 22 | Threads and forum posts with tags | S | threads | ✅ |
| 23 | Polls (vote, multiselect, expiry, results) | S | polls | ✅ |
| 24 | Custom emoji and stickers | S, E | expressions | ✅ |
| 25 | GIF libraries (user/guild), search, provider proxy | S | gifs | ✅ GIF → animated WebP in-process (bounded) |
| 26 | Typing indicators, presence, custom status, read states / unread | S, C | channels, client-core | ✅ |
| 27 | Friends, blocks, DMs, group DMs | S | social | ✅ |
| 28 | Search with filters | S | search | ✅ |
| 29 | Scheduled events + interest | S | events | ✅ |
| 30 | Onboarding / rules screening | S | onboarding | ✅ |
| 31 | Automod (keyword, regex, mention spam, links, flood) | S | automod | ✅ |
| 32 | Reports | S | reports | ✅ |
| 33 | Webhooks | S | webhooks | ✅ |
| 34 | Bots, slash commands, interactions | S | applications | ✅ |
| 35 | Instance admin (users, guilds, invites, notice, stats) | S | admin | ✅ |
| 36 | Discovery | S | discovery | ✅ |
| 37 | E2EE: devices, cross-signing, key packages, MLS relay ordering | S | e2ee | ✅ |
| 38 | E2EE: MLS groups, multi-device, removal, safety numbers, backup | L | `crates/crypto` | ✅ |
| 39 | E2EE end-to-end through the real server | C | client-core e2ee | ✅ |
| 40 | Voice join/leave, permissions, user limit, server mute/move | S, V | voice_states, voice_media | ✅ |
| 41 | Voice media through SFU (audio, speaking, mute) | V | `server/tests/voice_media.rs` | ✅ |
| 42 | Video / screen share / Go Live forwarding | V | voice_media | ⚠️ forwarding tested; real simulcast only browser-verified |
| 43 | Soundboard (upload, play heard by others) | S, V | expressions, voice_media | ✅ |
| 44 | Stage channels (suppress, request to speak) | S | voice_states | ✅ |
| 45 | Themes: built-ins, editor, import/export, validation | L, E | `proto::theme`, ui | ✅ |
| 46 | Gateway resume / reconnect without loss | S, C | registry tests, client-core | ✅ |
| 47 | Rate limiting | L, S | ratelimit | ✅ |
| 48 | Desktop shell: keychain, PTT, tray, deep links | L | `apps/desktop` | ✅ real Tauri runtime self-test (headless, isolated): keychain, PTT, tray, deep links, ACL, CSP, media permissions |
