# Miackalvin: Self-Hosted, Secure, Rust Discord-Style Chat Platform

## Context
We want a self-hosted alternative to Discord: guilds, text, voice, video, screen share, DMs, roles and moderation. It should be secure by default and work on desktop and in the browser, with **both server and client written in Rust**. `/home/Jack/Projects/Miackalvin` is empty, so this is a greenfield build. The codename is "Miackalvin", taken from the directory name and easy to change.

**Decisions made:**
- **Client:** Tauri 2 shell around a Leptos UI (Rust compiled to WASM). One UI codebase for desktop and web.
- **Encryption:** TLS everywhere and encryption at rest. MLS (RFC 9420) end-to-end encryption for DMs, group DMs and channels marked "encrypted". Public guild channels are not E2EE, so server-side search, moderation, bots and large guilds keep working.
- **No federation:** one instance hosts many guilds, and the client can sign in to several instances at once.
- **v1.0 platforms:** Windows, macOS, Linux desktop, plus a web client served by the instance. Mobile (iOS/Android through Tauri 2) comes after 1.0, but the architecture must not block it.

---

## 1. Architecture

```
 ┌──────────── Client (Rust) ────────────┐          ┌──────────── Instance (Rust) ─────────────┐
 │ Leptos UI (wasm)                      │  HTTPS   │ axum REST API ── auth / guilds / msgs    │
 │   │                                   │ ───────► │ WS Gateway  ── events, presence, typing  │
 │ client-core (state, API, gateway,     │  WSS     │ Event bus (in-proc; NATS optional later) │
 │   MLS, local cache)                   │ ◄─────── │ Postgres (sqlx)   Object store (FS / S3) │
 │   │                                   │          │ Tantivy search    MLS KeyPackage dir     │
 │ VoiceEngine trait                     │  WebRTC  │ SFU (str0m, sans-IO WebRTC)              │
 │   ├ desktop: native Rust media        │ ◄──────► │ Optional TURN (coturn in compose)        │
 │   └ web: browser WebRTC via web-sys   │          └──────────────────────────────────────────┘
 └───────────────────────────────────────┘
```

**Key architectural call: native voice on desktop.** Linux Tauri runs on WebKitGTK, and its WebRTC support is unreliable. The desktop app therefore does media in native Rust: `str0m` for WebRTC, `cpal` for audio I/O, `opus`, and `nnnoiseless` for noise suppression. It also uses global hotkeys for push-to-talk. The web client uses the browser's WebRTC. Both sit behind one `VoiceEngine` trait and talk to the same standards-compliant SFU.

### Cargo workspace layout
```
Cargo.toml                 # workspace; [workspace.lints] forbid(unsafe_code) by default
crates/
  proto/        # shared types: IDs (UUIDv7), REST DTOs, gateway opcodes/events, Permission bitflags,
                #   permission resolution logic, validation limits. no_std-friendly, compiles to wasm.
  crypto/       # openmls wrapper: identity, KeyPackages, group ops, device verification, key backup.
                #   Storage-provider trait impls: SQLite (native) + IndexedDB (wasm).
  markdown/     # Discord-flavoured markdown → safe AST (never raw HTML). Shared by server + client.
  client-core/  # platform-agnostic client: HTTP client, gateway conn + resume, state store,
                #   multi-instance accounts, local cache, MLS session mgmt. native + wasm targets.
  voice-native/ # desktop media engine (str0m, cpal, opus, nnnoiseless, screen capture later)
server/
  api/          # axum routes, extractors, rate limiting, auth middleware
  gateway/      # WebSocket gateway: hello/identify/heartbeat/resume, fan-out, subscriptions
  db/           # sqlx Postgres queries + migrations/
  media/        # uploads, image re-encode/thumbnails, EXIF strip, object_store backend
  sfu/          # str0m-based selective forwarding unit, voice state, signalling
  search/       # tantivy indexer for non-E2EE channels
  bin/miackalvin-server, bin/miackalvin-admin (CLI)
apps/
  ui/           # Leptos CSR app (wasm) — all screens/components
  desktop/      # Tauri 2 shell: tray, notifications, deep links, keychain, updater, VoiceEngine native
deploy/         # Dockerfile, docker-compose.yml (server + postgres + optional coturn), example config.toml
docs/           # threat model, self-hosting guide, protocol spec, ADRs
```

### Core tech choices (server)
| Concern | Choice |
|---|---|
| HTTP / WS | `axum` + `tokio` + `tower` (rate limiting with `tower_governor`, request size limits, timeouts) |
| TLS | `rustls`. Built-in ACME through `rustls-acme`, or run behind Caddy/nginx (both documented) |
| DB | PostgreSQL 16 through `sqlx` (compile-time checked queries, migrations run at startup) |
| Files | `object_store` (local FS by default, S3/MinIO optional) |
| Search | `tantivy`, embedded, per-guild index of plaintext channels only |
| Real-time fan-out | In-process `tokio::broadcast` bus behind an `EventBus` trait; NATS backend added later for multi-node |
| Media | `str0m` SFU; Opus audio; VP8/H.264 video later |
| Config | TOML plus env overrides (`figment`); secrets come only from env or files |
| Observability | `tracing`, OpenTelemetry export (optional), Prometheus `/metrics` on an admin-only port |

---

## 2. Feature Scope (v1.0)

**Accounts and auth**
- Registration modes: open, invite-only, or admin-approved
- Argon2id password hashing
- Opaque 256-bit session tokens (only a hash is stored), with a per-device session list and remote logout
- TOTP 2FA (`totp-rs`), WebAuthn/passkeys (`webauthn-rs`), recovery codes
- Email verification and password reset (`lettre` SMTP, optional)

**Guilds:** create/join with invite links (expiry, max uses), icons/banners, categories, text/voice/announcement channels, and member list with roles.

**Permissions:** Discord-style bitflags, role hierarchy and per-channel role/member overwrites. The resolution logic lives in `proto` so client and server share it, and it gets property tests.

**Messaging:**
- Send, edit and delete messages; replies, mentions (@user, @role, @everyone), pins
- Reactions, custom emoji, threads
- Typing indicators, presence/status, read states and unread/mention badges
- Cursor-paginated history using UUIDv7 ordering

**Rich content:**
- Markdown through the shared safe AST; code blocks with highlighting
- Attachments with size limits, MIME sniffing, images re-encoded to strip EXIF, thumbnails
- Link embeds fetched server-side with SSRF protection: deny private, loopback and link-local ranges, and re-check after DNS resolution

**DMs and group DMs:** E2EE through MLS by default.

**Encrypted channels:** a guild can mark private channels E2EE. MLS group membership follows channel visibility, and members are added or removed as roles change.

**Voice:** voice channels, mute/deafen, server mute, push-to-talk or voice activity, noise suppression, device selection, per-user volume.

**Video and screen share:** camera and screen share in voice channels. Desktop capture uses `scap`/PipeWire on Linux.

**Search:** server-side for plaintext channels. For E2EE conversations, the client builds its own encrypted local index.

**Moderation:**
- Kick, ban (optionally deleting recent messages), timeout
- Slow mode
- Automod word/regex filters, NSFW channel flags, reporting
- Per-guild audit log

**Instance admin:** `miackalvin-admin` CLI and an admin UI for users, guilds, storage quotas, registration mode and instance-wide bans.

**Bots and webhooks:** bot accounts with tokens, incoming webhooks, slash-command registration and interactions (a minimal version for v1).

**Notifications:** native desktop notifications through Tauri; Web Push (VAPID) on web. Push payloads carry no message content for E2EE conversations.

**Desktop shell:** system tray, auto-start, deep links (`miackalvin://invite/...`), signed auto-updates.

### Extended features (all in v1.0, at the user's request)
Every visual asset below (effects, decorations, default sounds, themes) is original. Nothing is copied from Discord.

**Rich text composer**
- Formatting is WYSIWYG-style, built on a `contenteditable` controller in Leptos, and stores the shared markdown AST
- Markdown shortcuts as you type (`**`, `` ` ``, `>`, lists)
- Toolbar on selection, inline emoji/mention/channel autocomplete, multi-line code blocks with language picker, spoilers
- Paste images and drag-and-drop files, edit in place

**Custom emoji and stickers**
- Per-guild custom emoji (static and animated) and sticker packs (APNG/WebP/GIF), with upload limits
- Emoji picker: search, recents, skin tones, favourites, cross-guild usage

**Custom GIFs**
- Per-user and per-guild GIF libraries (upload, favourite, tag, search)
- Optional external GIF provider (Tenor/Klipy-style API key set by the admin). Requests are proxied through the server so client IPs never leak
- GIFs transcoded to WebP/MP4 for size; autoplay controlled by a setting

**Profiles**
- Avatar (animated allowed), profile banner (image or animated), accent colour, bio (markdown), pronouns
- Custom status with emoji and expiry, per-guild nicknames, avatars and bios
- Display-name styles: gradient or colour

**Profile effects and avatar decorations**
- An effect catalogue (JSON manifest plus WebP/Lottie-free CSS/canvas animations) that admins can extend with packs
- Users equip effects and decorations, and they render on the profile popout and the member list

**Guild cosmetics:** guild icon and banner (animated allowed), invite splash, vanity invite code, role icons and role colours (gradients included).

**Voice soundboard (SFX)**
- Per-guild sound library (short clips, normalised server-side with `symphonia`, length and size capped), plus a default pack
- Clips are mixed client-side for every listener, triggered through the SFU data channel
- Per-user SFX volume and mute; entry/exit sounds; a permission bit `USE_SOUNDBOARD`

**Voice extras**
- Go Live streaming with viewer counts
- Voice messages in text channels (recorded Opus with waveform preview)
- AFK channel with auto-move
- Per-user volume, input sensitivity, echo cancellation (WebRTC AEC on web; `webrtc-audio-processing` or a Rust AEC on desktop)
- Krisp-style noise suppression through `nnnoiseless`

**More channel types:** forum channels (posts plus tags), announcement channels with follow/crosspost, stage channels (speakers and audience).

**Engagement:**
- Polls
- Scheduled events with RSVP and reminders
- Message forwarding, bookmarks/saved messages
- Rich link previews (YouTube/OpenGraph embeds, fetched safely)

**Onboarding:** rules screening, welcome screen, role-picker onboarding, instance-local guild discovery.

**Quality of life:**
- Quick switcher / command palette (Ctrl+K), full keyboard shortcuts, compact mode
- Message search filters (from:, has:, before:)
- i18n (`fluent`), accessibility (ARIA, focus management, reduced motion, screen-reader announcements)

### UI and theming
- **Design system:** a component library in `apps/ui/src/components`. Theming runs entirely on CSS custom properties (design tokens for colour, radius, spacing, typography, shadows, motion), with smooth animated transitions and a polished dark-first look.
- **Theme engine:** built-in themes (dark, light, AMOLED, high-contrast, plus 3–4 stylised originals) and a theme editor with live preview: accent, background, surface, gradients, background image, font, density.
- **Theme files:** import/export as a `.mtheme` JSON token file. Only tokens are allowed, no arbitrary CSS, so themes cannot be used for injection. An optional "advanced CSS" mode is sandboxed behind a warning and restricted to desktop.
- **Per-guild themes:** a guild can define an accent theme, and users can opt out.

**Out of scope for v1.0:** mobile apps, federation, E2EE voice (SFrame with MLS-derived keys, planned later), monetisation, embedded activities/games.

---

## 3. Security Design

**Threat model** (`docs/threat-model.md`)
- Network attackers: TLS only; HSTS on web.
- Malicious users: authorization on every route, rate limits, input limits.
- Compromised or curious server operator: E2EE conversations stay confidential; metadata is still visible and the docs say so.
- XSS through message content: no raw HTML ever; strict CSP.
- Malicious uploads: re-encode images, serve with `Content-Disposition` from a separate path/origin and `nosniff`.
- SSRF from link embeds.
- Supply chain: `cargo-deny`, `cargo-audit`, `cargo-vet` for new deps.

**E2EE (crypto crate)**
- Each device gets an MLS credential signed by the user's identity key.
- Devices are cross-signed. Users verify each other with safety numbers or a QR code, and the UI warns when a key changes.
- The server stores KeyPackages, a ciphertext-only message log and MLS handshake messages, and orders commits for each group.
- Key backup: secret storage encrypted with a user recovery key (shown once), so history can be restored on new devices.
- Local storage on desktop: SQLite encrypted with a key held in the OS keychain (`keyring`). On web: IndexedDB with a non-extractable WebCrypto key.

**Web client:** strict CSP (`script-src 'self' 'wasm-unsafe-eval'`, no inline). Session token kept in memory plus an HttpOnly SameSite=Strict cookie for refresh. CSRF token header on mutations.

**Tauri:** minimal capability allowlist, no remote URLs loaded in the webview, IPC commands typed and validated, updater signatures checked against an embedded minisign key.

**Code hygiene:**
- `#![forbid(unsafe_code)]` in our own crates (voice-native may need an exception, which must be documented)
- `cargo-fuzz` targets for gateway frame decoding, markdown parsing and upload sniffing
- `proptest` for permission resolution
- An external review of the crypto integration and a pentest before 1.0

---

## 4. Data Model (initial Postgres schema)
- `users`, `user_credentials` (password hash, totp secret encrypted at rest, webauthn creds), `sessions`, `devices`
- `guilds`, `guild_members`, `roles`, `member_roles`
- `channels` (type, parent category, position, `e2ee bool`), `permission_overwrites`
- `messages` (UUIDv7 id, channel, author, content or `ciphertext bytea`, edited_at, reply_to, flags), `attachments`, `reactions`, `pins`, `threads`
- `read_states`, `invites`, `bans`, `audit_log`, `emoji`, `webhooks`, `bots`
- `mls_key_packages`, `mls_group_messages` (ordered per group), `key_backups`
- `voice_states` lives in memory. It is persisted only for crash recovery.

## 5. Gateway Protocol (in `proto`)
- Opcodes: `Hello`, `Identify`, `Ready`, `Heartbeat`/`HeartbeatAck`, `Resume`, `Dispatch{seq, event}`, `Subscribe` (lazy guild member lists), `VoiceSignal`.
- Encoding is JSON while developing and MessagePack in production, negotiated during `Identify`. Per-connection zstd compression.
- A protocol version field from day one. Each session keeps a replay buffer so `Resume` works after a short disconnect.

---

## 6. Phased Roadmap
Sizes are rough figures for one experienced full-time Rust developer. Total is about 12–15 months to 1.0.

| Phase | Deliverable | Est. |
|---|---|---|
| **0. Foundations** | Workspace, CI (fmt, clippy -D warnings, test, cargo-deny, wasm build), `proto`, DB migrations, config, docker-compose, auth (register/login/sessions/2FA) | 4–6 wk |
| **1. Core text chat** | Guilds, channels, roles/permissions, invites, messages, gateway with resume, `client-core`, Leptos UI shell (guild bar, channel list, chat view, member list), Tauri desktop app plus served web build | 8–10 wk |
| **2. Rich chat** | Markdown, attachments/media pipeline, embeds (SSRF-safe), reactions, emoji, replies, threads, pins, mentions, unreads, typing/presence, search, notifications | 8–10 wk |
| **3. Voice** | SFU, voice signalling over the gateway, `voice-native` engine (PTT, VAD, noise suppression), browser engine, TURN docs, voice UI | 8–10 wk |
| **4. E2EE** | `crypto` crate on openmls, KeyPackage directory, E2EE DMs/group DMs, device cross-signing and verification UX, key backup, encrypted channels, local encrypted search | 8–10 wk |
| **5. Video and screen share** | Camera and screen capture (desktop native plus browser), simulcast in the SFU, video grid UI | 6–8 wk |
| **6. Moderation, admin, bots** | Audit log, kick/ban/timeout, automod, reports, admin CLI and UI, bot accounts, webhooks, slash commands | 6–8 wk |
| **6b. Expression and cosmetics** | Rich text composer, emoji/stickers, GIF libraries and proxy, profiles/banners/effects/decorations, soundboard, voice messages, theme engine and editor | 8–10 wk |
| **6c. Community features** | Forum/announcement/stage channels, polls, events, onboarding, discovery, forwarding, bookmarks, command palette, i18n, a11y | 6–8 wk |
| **7. Hardening and release** | Full feature test pass (section 7), fuzzing, load testing, crypto review and pentest checklist, packaging (MSI/DMG/AppImage/deb/Flatpak, Docker image), signed updater, self-hosting docs | 4–6 wk |
| **Post-1.0** | Mobile (Tauri 2 iOS/Android, plus APNs/FCM relay), E2EE voice (SFrame), multi-node scaling (NATS), maybe federation | — |

### Execution strategy (sub-agents)
1. **I build Phase 0 myself, sequentially:** workspace, `proto` contracts (DTOs, gateway events, permissions), DB schema and auth. Getting these contracts settled first lets later work run in parallel safely.
2. **Then parallel sub-agents, each in its own git worktree** with a clear crate boundary:
   - **server agent:** `server/api`, `gateway`, `db`, `media`, `search`
   - **UI agent:** `apps/ui` (design system, theming, screens) and `apps/desktop`
   - **voice agent:** `server/sfu`, `crates/voice-native`, browser voice engine, soundboard
   - **crypto agent:** `crates/crypto` and the E2EE flows in `client-core`
3. I own the integration: I merge the worktrees, resolve contract changes in `proto`, and run the full test suite after each merge. Every phase finishes with green CI before the next one starts.
4. One **test agent** per phase writes the end-to-end and Playwright scenarios against the phase's acceptance list, separately from the agents that built the features.

**Steps to start with (Phase 0 tasks):**
1. `cargo new --lib` workspace skeleton as laid out above, workspace lints, `rust-toolchain.toml` (stable), `deny.toml`.
2. `proto`: ID types, error envelope, auth DTOs, `Permissions` bitflags and the resolver with proptests.
3. `server/db`: migrations for users, sessions, devices, guilds, channels, roles, members and messages.
4. `server/api`: `/auth/register`, `/auth/login`, `/auth/logout`, `/auth/2fa/*`, `/users/@me`, with argon2id and the session middleware.
5. `deploy/docker-compose.yml` with Postgres, and a GitHub Actions CI pipeline.

---

## 7. Verification Strategy
- **Unit tests:** permission resolution (proptest), markdown AST, MLS group lifecycle (add/remove/rotate) in `crypto`.
- **Server integration tests:** `testcontainers` Postgres, with every REST route tested against both authorized and unauthorized callers.
- **Gateway end-to-end:** a headless test harness drives several `client-core` instances against a live server. It checks fan-out, resume after a dropped socket and permission-filtered events.
- **E2EE tests:** two simulated devices per user. Covers device add/revoke, verifying the server only ever sees ciphertext (assert DB rows), and key backup restore.
- **Voice interop:** native engine ↔ browser (headless Chromium through Playwright with fake media devices) through the SFU; assert RTP flows and audio levels.
- **Web UI:** Playwright e2e tests against the served wasm build. Desktop: `tauri-driver`/WebDriver smoke tests on all three OSes in CI.
- **Security:** `cargo-fuzz` runs in nightly CI; `cargo-audit`/`cargo-deny` gate PRs; OWASP ZAP baseline scan against a staging instance.
- **Load tests:** the `goose` crate. Targets: 10k concurrent gateway connections and 200 concurrent voice users on one modest node.
- **Full feature acceptance matrix** (`docs/acceptance.md`): every feature in section 2, including composer formatting, emoji/sticker/GIF upload and picker, banners/effects rendering, soundboard playback heard by a second client, every theme plus import/export round-trip, and polls/events/forums. Each row maps to an automated test: a Playwright scenario, a gateway e2e test or a voice interop test. Visual-regression screenshots are taken for each built-in theme. The final pass runs the whole matrix on web plus all three desktop OSes, and any failures get fixed before release.
- **Manual milestone check:** `docker compose up` on a fresh VPS, create an admin with `miackalvin-admin`, two users on desktop and web join a guild, chat, voice call, screen share and E2EE DM.
