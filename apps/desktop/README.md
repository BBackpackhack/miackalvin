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

Before releasing, generate an updater key pair with `cargo tauri signer generate`, put the public key in `tauri.conf.json` → `plugins.updater.pubkey`, and keep the private key for CI signing (`createUpdaterArtifacts` makes `cargo tauri build` fail without `TAURI_SIGNING_PRIVATE_KEY`).

This crate is excluded from the root Cargo workspace because it needs the system webview libraries.
A plain `cargo build` loads `devUrl`; add `--features custom-protocol` (what `cargo tauri build` does) to embed `apps/ui/dist`.
The CLI runs `beforeDevCommand` / `beforeBuildCommand` from `apps/` (its "frontend dir" is the parent of this
folder because the repo has no `package.json`), hence `cd ui && …`; a unit test guards this.

## Shell ↔ UI contract

Commands (each needs its permission in `permissions/commands.toml` *and* a grant in `capabilities/default.json`):
`secret_get/set/delete {key[, value]}`, `keychain_status`, `set_ptt_shortcut {accelerator|null}`,
`open_external {url}` (http/https/mailto only), `set_tray_status {unread: bool|number, mentions}`, `deep_link_take`.
Events: `ptt` (bool), `tray-action` (`toggle-mute` / `toggle-deafen`), `deep-link` (normalised `miackalvin://invite/<code>`).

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

The `self-test` feature is never enabled for release bundles, and is inert without the environment variable.

## Linux caveats

* **WebRTC** needs a WebKitGTK built with `ENABLE_WEB_RTC`. Some distributions (e.g. Arch's `webkit2gtk-4.1`
  2.54) ship without it: `getUserMedia` works but `RTCPeerConnection` does not exist, so voice/video calls can't
  connect in the desktop app there. The self-test reports this as SKIP (`MIACKALVIN_SELF_TEST_REQUIRE_WEBRTC=1`
  turns it into a failure).
* **Global push-to-talk** uses X11 key grabs. Under Wayland they only fire while an XWayland window has focus;
  a Wayland-native implementation would use the XDG GlobalShortcuts portal.
* **Tray** needs `libayatana-appindicator3` (or `libappindicator3`) at runtime. The unread / mention state is
  drawn into the tray icon because AppIndicator has no tooltips.
