# Miackalvin desktop (Tauri 2)

The desktop app wraps the same Leptos UI as the web client (`apps/ui`) and adds
OS integration: keychain-stored tokens, global push-to-talk, tray, native
notifications, deep links (`miackalvin://invite/<code>`), autostart and signed
auto-updates. On Linux it enables WebRTC in WebKitGTK (install the GStreamer
`good`/`bad` plugin sets for media).

```sh
cargo install tauri-cli --version "^2" --locked
cd apps/desktop
cargo tauri dev          # runs `trunk serve` for the UI on :1420
cargo tauri build        # release bundles (deb/AppImage/rpm, msi/nsis, dmg)
```

## Releasing & auto-updates

Installed desktop apps update themselves from the **project's GitHub releases**, not from the instance they connect to (self-hosted instances can't sign builds). The shell does the check, download, signature verification and install itself, through the `update_*` commands; the webview can't call the updater plugin directly. Checks run 30 s after start and every 6 h, on the stable or beta channel, and can be turned off in Settings. A downloaded update installs only when the user clicks "Restart to update".

One-time setup:
1. `scripts/gen-updater-key.sh` generates the minisign key pair. The **private key stays outside the repo** (`~/.config/miackalvin/updater.key`). Paste the printed public key into `tauri.conf.json` → `plugins.updater.pubkey`.
2. `plugins.updater.endpoints` points at `BBackpackhack/miackalvin` releases (change it there if the repository moves).
3. Add the repository secrets `TAURI_SIGNING_PRIVATE_KEY` (the private key file's contents) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.

Until the public key is set, the updater stays disabled and the UI shows nothing.

To release, bump the version in `tauri.conf.json` and `Cargo.toml`, then push a tag `vX.Y.Z` (or `vX.Y.Z-beta.N`). `.github/workflows/release.yml` builds signed bundles for Linux, Windows and macOS plus `latest.json` into a **draft** release, and pushes the server image to `ghcr.io/<owner>/<repo>-server`. Publishing the draft makes it live: stable reads `releases/latest`, and beta reads the rolling `channel-beta` release.

This crate is excluded from the root Cargo workspace because it needs the system webview libraries.
A plain `cargo build` loads `devUrl`; add `--features custom-protocol` (what `cargo tauri build` does) to embed `apps/ui/dist`.
The CLI runs `beforeDevCommand` / `beforeBuildCommand` from `apps/` (its "frontend dir" is the parent of this
folder because the repo has no `package.json`), hence `cd ui && …`; a unit test guards this.

## Shell ↔ UI contract

Commands (each needs its permission in `permissions/commands.toml` *and* a grant in `capabilities/default.json`):
`secret_get/set/delete {key[, value]}`, `keychain_status`, `set_ptt_shortcut {accelerator|null}`,
`open_external {url}` (http/https/mailto only), `set_tray_status {unread: bool|number, mentions}`, `deep_link_take`.
Events: `ptt` (bool), `tray-action` (`toggle-mute` / `toggle-deafen`), `deep-link` (normalised `miackalvin://invite/<code>`).

Native voice engine (`src/voice.rs`, arguments in snake_case, all validated by the shell): `voice_capabilities`
(→ `{capabilities, audio: {input, output, warning}}`), `voice_join {opts}`, `voice_leave`, `voice_signal {signal}`,
`voice_set_mute {muted}`, `voice_set_deaf {deafened}`, `voice_set_input_mode {mode}`, `voice_set_ptt {active}`,
`voice_set_vad_threshold {threshold_db}` (-100…0), `voice_set_noise_suppression {enabled}`,
`voice_apply_settings {settings}`, `voice_set_input_device / voice_set_output_device {device_id}`,
`voice_refresh_devices`, `voice_set_user_volume {user_id, volume}`, `voice_set_output_volume {volume}` (volumes 0…2),
`voice_play_clip {bytes: base64 ≤ 1 MiB, volume}`, `voice_stats` (→ `VoiceStats` + `output` meter + `clips`).
Its events arrive as `voice-event` (the serde form of `miackalvin_voice_api::EngineEvent`), main window only.

## Voice engines

* **Browser / webview WebRTC** (`miackalvin-voice-web`) — audio, camera, screen share. Used in the browser, and in
  the desktop app when the webview has `RTCPeerConnection`.
* **Native** (`miackalvin-voice-native`, hosted by the shell: str0m WebRTC, cpal audio, Opus, RNNoise, VAD/PTT,
  soundboard mixing) — used automatically when the webview has **no** `RTCPeerConnection` (e.g. Arch/CachyOS
  WebKitGTK), or on request via *Voice & Video → Use native audio engine (desktop)* (a per-device setting; switching
  applies immediately, or after the current call). The UI talks to it through `DesktopNativeEngine`
  (`apps/ui/src/voice/native.rs`); signalling still flows through the UI's gateway connection.
* **Audio-only mode**: with the native engine, camera and screen-share buttons are disabled with an explanation,
  others' cameras / Go Live streams show as avatar tiles with a "can't be shown" hint, and echo cancellation is
  unavailable. Soundboard clips and chimes are mixed natively. Global push-to-talk `ptt` events reach the engine
  through the UI (`voice_set_ptt`).
* **No audio devices**: when cpal finds no microphone and/or speaker, that side runs silent and the UI shows a
  warning (toast on join, and in the settings). Unknown device ids (synced from another machine / the browser
  engine) fall back to the system default.

* **Tokens** live in the platform store (Keychain, Credential Manager, Secret Service). On Linux without a Secret
  Service provider (minimal window managers, headless) they fall back to the kernel keyring — kept until reboot —
  and `keychain_status.warning` is shown once by the UI.
* **Deep links** are validated and normalised by the shell; one that arrives before the UI listens (the launch
  argument) is queued for `deep_link_take`. A second launch hands its arguments to the running instance.
* **Navigation** away from the bundled UI is cancelled; plain web links are opened in the browser instead.
* **Permissions** (Linux): only microphone / camera / screen capture are granted, and only to the bundled UI.

## Self-test (real runtime, headless)

```sh
apps/desktop/scripts/self-test.sh            # debug build; --release for the release profile
```

Builds the UI (if `apps/ui/dist` is missing) and the binary with the `self-test` feature, then runs it with
`MIACKALVIN_SELF_TEST=1` on Xvfb inside a private D-Bus session (no activatable services), a scrubbed environment
with a throwaway `HOME`/`XDG_*`, and a fresh kernel session keyring — it never touches your desktop session or
keyring. A script evaluated in the webview exercises every command through the real IPC/ACL path (keychain
round trip, PTT with real X key events, tray, `open_external` with a stubbed opener, ACL denials, CSP, WebRTC /
`getUserMedia` with WebKit's mock devices, deep links via a real second instance) and the app prints a JSON
report and exits 0/1. It runs twice: once without a Secret Service (kernel-keyring fallback) and once against a
throwaway in-memory Secret Service (`scripts/mock-secret-service.py`; needs python3 with dbus-python, PyGObject
and cryptography — skipped otherwise). Needs `xvfb-run`, `xauth`, `dbus-run-session`, `keyctl`.

**Voice** (first run, `--voice=first|all|none`): when the dev Postgres answers on :55432 the script also starts a
throwaway server (fresh `t_desktop_selftest_*` database, random ports, SFU on 127.0.0.1) and
`miackalvin-voice-peer` (a second participant on the native engine with an in-memory tone). The app signs in
through its UI, turns noise suppression off in the settings, joins the voice channel from the sidebar and must
reach *connected*, play the peer's tone, show the speaking ring and be heard by the peer; push-to-talk via real X
key events, clip playback, the leave chime and leaving are checked too. The app's native engine sees no audio
devices in the self-test (the machine's sound hardware is never opened) and uses a tone as its microphone. Server,
peer and database are removed afterwards.

The `self-test` feature is never enabled for release bundles, and is inert without the environment variable.

## Linux caveats

* **WebRTC** needs a WebKitGTK built with `ENABLE_WEB_RTC`. Some distributions (e.g. Arch's `webkit2gtk-4.1`
  2.54) ship without it: `getUserMedia` works but `RTCPeerConnection` does not exist. The app then uses the
  native voice engine (audio only; see *Voice engines*). The self-test reports the missing WebRTC as SKIP
  (`MIACKALVIN_SELF_TEST_REQUIRE_WEBRTC=1` turns it into a failure).
* **Global push-to-talk**: under a Wayland session it is bound through the XDG GlobalShortcuts portal
  (KDE Plasma 6, GNOME 48+, Hyprland…). The compositor may ask you to confirm the shortcut the first time,
  and you can change the key in its settings. Without a Wayland display or portal, or with
  `MIACKALVIN_PTT_BACKEND=x11`, it falls back to an X11 key grab. The portal path isn't covered by the
  headless self-test, which has no compositor.
* **Tray** needs `libayatana-appindicator3` (or `libappindicator3`) at runtime. The unread / mention state is
  drawn into the tray icon because AppIndicator has no tooltips.

## Passkeys in the desktop app

WebAuthn is bound to the instance's web origin, which the app's webview isn't on, so the desktop app signs in **through the system browser**:
1. "Sign in with your browser" starts a request with a PKCE challenge and opens the instance's `/desktop-login` page.
2. In the browser you sign in however you like (passkeys included), then type the code the app shows. This stops a phished link from being approved blindly.
3. The browser hands a one-time code back through `miackalvin://auth?…`. The app redeems it together with its PKCE verifier, so another app catching the link can't use it.
