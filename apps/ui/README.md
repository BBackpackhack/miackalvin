# Miackalvin UI

The web client (and the desktop app's webview content): a Leptos 0.8
client-side-rendered app compiled to WebAssembly with [trunk]. All client
logic (REST, gateway, state) lives in `crates/client-core`; this crate is the
presentation layer.

[trunk]: https://trunkrs.dev

## Dev loop

```sh
scripts/dev-db.sh                       # Postgres on :55432

# 1. run an instance (API + gateway on :8080)
MIACKALVIN_SECURITY__COOKIE_SECURE=false \
MIACKALVIN_INSTANCE__REGISTRATION=open \
MIACKALVIN_SERVER__CORS_ORIGINS='["http://127.0.0.1:1420","http://localhost:1420"]' \
  cargo run -p miackalvin-server

# 2. serve the UI with live reload on :1420 (same port as the Tauri devUrl);
#    /api, /gateway, /media and /gifs are proxied to :8080 (see Trunk.toml)
cd apps/ui && trunk serve --cargo-profile dev
```

Open <http://127.0.0.1:1420>. `--cargo-profile dev` keeps rebuilds fast;
without it trunk uses the size-optimised `wasm-release` profile from
`Trunk.toml`. The `CORS_ORIGINS` entry is needed because the gateway checks
the `Origin` of cookie-authenticated WebSockets.

### Served by the instance (production layout)

```sh
cd apps/ui && trunk build --release        # → apps/ui/dist
MIACKALVIN_SERVER__WEB_ROOT=$PWD/dist cargo run -p miackalvin-server
```

The server serves `dist/` at `/` with an SPA fallback and a strict CSP
(`script-src 'self' 'wasm-unsafe-eval'`, no inline scripts). Trunk normally
injects an inline loader `<script>`; the `post_build` hook
`build/externalize-loader.sh` moves it into a hashed `loader-*.js` file.

### Tests

```sh
cargo test -p miackalvin-ui          # pure logic: grouping, dates, fuzzy matcher,
                                     # mention parsing, theme engine, contrast,
                                     # composer model / editing ops / emoji / polls, …
cargo test -p miackalvin-client-core # store + real-server integration tests
```

The crate also compiles natively (DOM code is only executed in the browser),
so `cargo build/clippy --workspace` work without a wasm toolchain.

## Layout

| Path | What |
|---|---|
| `src/app.rs` | Root: boot (cookie session / stored accounts), appearance sync, global shortcuts, desktop bridge |
| `src/state/` | `AppCtx` (Copy, in context): active `Client`, `StoreSignals` (store slice versions → signals), `UiState`, navigation helpers |
| `src/components/` | Design system: `Button`, `IconButton`, `Input`, `TextArea`, `Select`, `Switch`, `Checkbox`, `Slider`, `Tabs`, `Modal`/`ConfirmDialog`, `Popover`, `Menu`/`ContextMenuHost`, `Tooltip`, `Toaster`/`ToastHost`, `Avatar`, `Badge`, `Spinner`, `Skeleton`, `MessageSkeleton`, `ScrollArea`, `Divider`, `ColorPicker`, `EmptyState`, `Keys`, `Logo`, `Icon` (inline SVG set in `icons.rs`) |
| `src/screens/auth.rs` | Instance picker, login (password or passwordless passkey), register, second factor (passkey, TOTP / recovery code) |
| `src/screens/shell/` | Shell grid, guild rail (folders, badges), channel & DM sidebars (voice participants), user panel, member list, friends home, connection banner |
| `src/screens/chat/` | Chat header, windowed message list, message rendering (replies, attachments, embeds, reactions, polls, stickers, system messages, pending/failed), composer (uploads, autocomplete, edit-last) |
| `src/screens/chat/composer/` | Rich composer: `contenteditable` controller over the markdown source (`editor.rs` + `dom.rs`: live highlighting, mention/emoji chips, plain-text paste only, undo), selection toolbar, code-block language bar, autocomplete (`complete.rs`: `@` `#` `:` `/`), `MessageEditor` (`inline.rs`: inline message edits with the same editor), slash-command forms, upload tray (caption/spoiler), slow mode, poll creator, voice recorder + `VoiceMessagePlayer` |
| `src/screens/pickers/` | Reusable `EmojiPicker` (`on_pick`), sticker and GIF pickers, the composer's tabbed expression popover, the reaction picker (`open_reaction_picker`), inline GIF messages |
| `src/screens/modals/` | Overlay host, create/join/invite/leave guild, profile popout & modal, command palette, shortcuts, lightbox |
| `src/screens/settings/` | Account, Profile editor (live preview), Privacy (sessions, passkeys, 2FA + QR), Appearance (themes, editor, import/export), Accessibility, Voice & Video (`voice.rs`: devices, mic test, sensitivity, PTT keybind, camera preview), Notifications, Keybinds, Language |
| `src/screens/settings/` | Account, Profile editor (live preview), Privacy (sessions, 2FA + QR), Appearance (themes, editor, import/export), Accessibility, Voice, Notifications, Keybinds, Language |
| `src/screens/community/` | Search (filter language + results), inbox, pins, threads (panel/browser), forums, announcement follow/publish, scheduled events, discovery, onboarding, group DMs, reports, context menus, internal links — wired into shared screens through one-line `// community:` hooks; styles in `styles/community.css`, pure logic in `src/logic/community_*.rs` |
| `src/screens/guild_settings/` | Server settings: overview + guild theme, roles (drag reorder, permission editor), members, emoji/stickers/soundboard, invites, bans, audit log, AutoMod, onboarding, webhooks, integrations, transfer/delete |
| `src/screens/channel_settings/` | Create-channel dialog, channel/category settings (overview, tri-state overwrites, webhooks), sidebar context menu and drag-and-drop reordering |
| `src/screens/admin/` | Instance admin panel (`UserFlags::INSTANCE_ADMIN`), bot developer portal (user settings → Applications), shared admin kit (`kit.rs`) |
| `src/theme/` | Theme engine (`Appearance` → CSS vars), 8 built-in themes, colour/contrast maths |
| `src/render/` | `render_markdown(content) -> AnyView` — interim tokenizer; swap point for `miackalvin-markdown` |
| `src/effects/` | Profile effect renderers (particles canvas, gradient, overlay) |
| `src/voice/` | `VoiceCtl` facade over `WebVoiceEngine`: join/leave, mute/deafen/PTT, camera & Go Live flags, watch/quality, soundboard, stage/moderation REST, synced `VoicePrefs`; `dom.rs` = video attach, fullscreen/PiP, mic monitor, camera preview |
| `src/screens/voice/` | Call view (video grid, focus/pin, stream tiles, lobby), DM call dock, stage, control bar, sidebar voice panel + participants, soundboard, participant menu, incoming-call card |
| `src/logic/` | Pure helpers with unit tests |
| `src/webauthn.rs` | Passkey ceremonies: `navigator.credentials.create/get` via `web-sys`/`js-sys` (JSON ⇄ buffers in `logic/webauthn.rs`); usable only on the instance's own origin |
| `src/i18n/` | String tables + `t!` macro |
| `styles/` | `tokens.css` (every themeable token), base, components, layout, chat, screens, composer |
| `styles/` | `tokens.css` (every themeable token), base, components, layout, chat, screens, admin |

## Adding a screen

1. Create `src/screens/<area>/<thing>.rs` with a `#[component]`.
2. Get state with `let ctx = use_app();` and read the store reactively with
   `ctx.store(Slices::…, |s| …)` — the view re-renders only when those slices
   change. Mutate through `ctx.client()` (REST/gateway) or `ctx.ui` signals.
3. Mount it: main area → match in `screens/shell/mod.rs`; dialog → add a
   `ModalKind` variant (`state/ui.rs`) and render it in
   `screens/modals/mod.rs`; settings → `SettingsSection` + nav entry.
4. Strings go through `t!("key")` (add keys to `src/i18n/en.rs`); styles go
   into `styles/*.css` using only theme tokens (`var(--…)`).

## Theming

Every token from `miackalvin_proto::theme::TOKENS` is a CSS custom property
(`styles/tokens.css` = Midnight). Switching themes writes only validated
values into `<html style>`; `.mtheme` files are plain token JSON validated by
`Theme::from_json`, so a shared theme can't inject CSS. Appearance is synced
via `UserSettings` (`theme`, `compact_mode`, `font_scale`, `reduced_motion`,
`extra.theme_id`, `extra.saturation`) and cached in `localStorage` for an
instant first paint.

## Fonts

Inter and JetBrains Mono (variable, Latin/Greek/Cyrillic subsets) are
bundled in `assets/fonts` under the SIL Open Font License (see the
`*-OFL.txt` files). No CDN is used.

## Composer notes

* Editing a sent message uses the same rich editor (`MessageEditor`):
  Enter saves (Ctrl/⌘+Enter inside a code block), Shift+Enter adds a line,
  Esc cancels; `@` `#` `:` autocomplete but no `/` commands. Unsaved edits
  survive the row re-rendering. E2EE messages are re-encrypted by
  `Client::edit_message`.
* E2EE channels: `@` mentions work client-side only — the mentioned ids
  travel inside the ciphertext (`E2eeMessageBody.mentions`) and recipients
  count them locally (`Store::local_mention_count`, merged into the
  badges). Roles / `@everyone` are only offered where they can be detected
  (`@everyone` / `@here` in group DMs).

* The composer's source of truth is the markdown string (`<@id>`, `<#id>`,
  `<:name:id>` …). `logic::composer::markdown::Doc` is an exact partition of
  it into styled lines/spans, so rendering it and reading the DOM back is
  lossless; all editing operations live in `logic::composer::edit` and are
  unit-tested. The DOM is only ever built with `createElement`/`createTextNode`.
* **GIFs are sent as a link**: the message content is `<https://instance/media/gif/…>`
  (library GIF) or `<https://instance/gifs/proxy/…>` (provider result). The angle
  brackets stop the server's unfurler from fetching our own media; clients render
  such a message (same instance only) as an inline GIF that respects
  `UserSettings.autoplay_gifs` and reduced motion. See `logic::composer::gif`.
* Emoji recents / favourites / skin tone are stored in `UserSettings.extra`
  (`emoji_recents`, `emoji_favorites`, `emoji_skin_tone`).
* Voice messages upload as `UploadKind::VoiceMessage` (Ogg/Opus or WebM/Opus,
  whatever `MediaRecorder` supports) with a 256-sample waveform on the
  `AttachmentRef`.
