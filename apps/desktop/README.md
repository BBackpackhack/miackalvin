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

Before releasing, generate an updater key pair with `cargo tauri signer generate`, put the public key in `tauri.conf.json` → `plugins.updater.pubkey`, and keep the private key for CI signing.

This crate is excluded from the root Cargo workspace because it needs the system webview libraries.
