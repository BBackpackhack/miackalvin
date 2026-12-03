//! Miackalvin desktop shell.
//!
//! The UI is the same Leptos/WASM bundle the web client uses, loaded from the
//! app's own assets (never from a remote origin). The shell adds:
//! * OS keychain storage for session tokens (`secret_*` commands, see [`keychain`])
//! * a global push-to-talk shortcut (emits `ptt` events with `true`/`false`)
//! * system tray with quick mute/deafen and unread indicator (see [`tray`])
//! * native notifications, deep links (`miackalvin://invite/<code>`, see
//!   [`deep_link`]), autostart
//! * signed auto-updates from the project's releases (`update_*` commands,
//!   see [`updater`]); the webview can't call the updater plugin directly
//! * WebRTC enabled in WebKitGTK on Linux (see `webkit.rs`)
//! * a native voice engine (`voice_*` commands, `voice-event`s, see
//!   [`voice`]) for webviews without WebRTC or users who prefer it
//!
//! Every command is gated by the capability in `capabilities/default.json`;
//! `permissions/commands.toml` defines one permission per command.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

#[cfg(test)]
mod config_check;
mod deep_link;
mod keychain;
mod links;
#[cfg(target_os = "linux")]
mod linux_install;
#[cfg(feature = "self-test")]
mod self_test;
mod tray;
mod updater;
mod voice;
#[cfg(target_os = "linux")]
mod wayland_ptt;
#[cfg(target_os = "linux")]
mod webkit;

use keychain::{Keychain, KeychainStatus};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

pub const PTT_EVENT: &str = "ptt";

#[derive(Default)]
struct PttState(Mutex<Option<Shortcut>>);

/// The active Wayland portal binding and the accelerator it was bound with.
#[cfg(target_os = "linux")]
type PortalHandle = (wayland_ptt::PortalPtt, String);
#[cfg(not(target_os = "linux"))]
type PortalHandle = ((), String);

#[derive(Default)]
struct PortalPttState(tokio::sync::Mutex<Option<PortalHandle>>);

/// Keychain access can block (D-Bus round trips, an unlock prompt), so it
/// runs on the blocking pool rather than the main (UI) thread.
async fn with_keychain<T: Send + 'static>(
    kc: &Arc<Keychain>,
    f: impl FnOnce(&Keychain) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let kc = Arc::clone(kc);
    tauri::async_runtime::spawn_blocking(move || f(&kc))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn secret_get(
    kc: tauri::State<'_, Arc<Keychain>>,
    key: String,
) -> Result<Option<String>, String> {
    with_keychain(&kc, move |k| k.get(&key)).await
}

#[tauri::command]
async fn secret_set(
    kc: tauri::State<'_, Arc<Keychain>>,
    key: String,
    value: String,
) -> Result<(), String> {
    with_keychain(&kc, move |k| k.set(&key, &value)).await
}

#[tauri::command]
async fn secret_delete(kc: tauri::State<'_, Arc<Keychain>>, key: String) -> Result<(), String> {
    with_keychain(&kc, move |k| k.delete(&key)).await
}

/// Which credential store is in use; `warning` is set when tokens won't
/// survive a reboot (Linux without a Secret Service).
#[tauri::command]
async fn keychain_status(kc: tauri::State<'_, Arc<Keychain>>) -> Result<KeychainStatus, String> {
    with_keychain(&kc, |k| Ok(k.status())).await
}

/// Register (or clear with `None` / "") the global push-to-talk shortcut, e.g.
/// "CommandOrControl+Shift+Space" or "Control+Shift+KeyV". An invalid
/// accelerator is rejected without touching the current registration; if
/// registering a valid one fails (e.g. taken by another app) the previous
/// shortcut is restored.
/// Register (or clear with `None`) the global push-to-talk shortcut. Under a
/// Wayland session the XDG GlobalShortcuts portal is used (the compositor may
/// ask the user to confirm); otherwise — or if the portal is unavailable —
/// an X11 key grab.
#[tauri::command]
async fn set_ptt_shortcut(
    app: AppHandle,
    state: tauri::State<'_, PttState>,
    portal: tauri::State<'_, PortalPttState>,
    accelerator: Option<String>,
) -> Result<(), String> {
    let acc = accelerator
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let wanted: Option<Shortcut> = match acc.as_deref() {
        Some(a) => Some(a.parse().map_err(|e| format!("invalid shortcut: {e}"))?),
        None => None,
    };
    #[cfg(target_os = "linux")]
    if wayland_ptt::wanted() {
        let mut slot = portal.0.lock().await;
        if slot.as_ref().map(|(_, a)| a) == acc.as_ref() {
            return Ok(());
        }
        slot.take();
        match acc.as_deref() {
            None => return set_x11_ptt(&app, &state, None),
            Some(a) => match wayland_ptt::bind(app.clone(), a, PTT_EVENT).await {
                Ok(p) => {
                    *slot = Some((p, a.to_string()));
                    // Don't also grab the key on X11.
                    return set_x11_ptt(&app, &state, None);
                }
                Err(e) => log::warn!("push-to-talk: {e}; falling back to an X11 key grab"),
            },
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = &portal;
    set_x11_ptt(&app, &state, wanted)
}

/// X11 / Windows / macOS global shortcut via `tauri-plugin-global-shortcut`.
fn set_x11_ptt(app: &AppHandle, state: &PttState, wanted: Option<Shortcut>) -> Result<(), String> {
    let mut current = state.0.lock().map_err(|_| "lock poisoned")?;
    if *current == wanted {
        return Ok(());
    }
    let gs = app.global_shortcut();
    let register = |sc: Shortcut| {
        gs.on_shortcut(sc, |app, _sc, ev| {
            let _ = app.emit(PTT_EVENT, ev.state() == ShortcutState::Pressed);
        })
    };
    let previous = current.take();
    if let Some(old) = previous {
        let _ = gs.unregister(old);
    }
    if let Some(sc) = wanted {
        if let Err(e) = register(sc) {
            if let Some(old) = previous
                && register(old).is_ok()
            {
                *current = Some(old);
            }
            return Err(format!("couldn't register shortcut: {e}"));
        }
        *current = Some(sc);
    }
    Ok(())
}

/// Open an http(s)/mailto link in the system browser / mail client; every
/// other scheme (javascript:, file:, …) is refused.
#[tauri::command]
fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    let url = links::external(&url)?;
    open_in_browser(&app, &url)
}

fn open_in_browser(app: &AppHandle, url: &url::Url) -> Result<(), String> {
    #[cfg(feature = "self-test")]
    if self_test::record_open(app, url.as_str()) {
        return Ok(());
    }
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// `unread` may be a flag (what the UI sends) or a count.
#[tauri::command]
fn set_tray_status(app: AppHandle, unread: tray::Unread, mentions: u32) -> Result<(), String> {
    tray::set_status(
        &app,
        tray::Status {
            unread: unread.any(),
            mentions,
        },
    )
}

/// Deep links that arrived before the UI was listening (e.g. the link the
/// app was launched with). Later links arrive as `deep-link` events.
#[tauri::command]
fn deep_link_take(app: AppHandle, links: tauri::State<'_, deep_link::DeepLinks>) -> Vec<String> {
    let taken = links.take();
    #[cfg(feature = "self-test")]
    self_test::record_take(&app, &taken);
    let _ = &app;
    taken
}

pub fn show_main<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Keep the webview on the bundled UI. A navigation elsewhere (a link that
/// escaped the UI's own handling) is cancelled and, if it is an ordinary web
/// link, opened in the browser instead.
fn navigation_guard() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("navigation-guard")
        .on_navigation(|webview, url| {
            let app = webview.app_handle();
            let dev = links::dev_url(app);
            let own = |u: &url::Url| links::is_app_url(u, dev.as_ref());
            let blob_of_ours = url.scheme() == "blob"
                && url::Url::parse(url.path()).is_ok_and(|inner| own(&inner));
            if own(url) || blob_of_ours || url.as_str() == "about:blank" {
                return true;
            }
            if let Ok(ext) = links::external(url.as_str()) {
                let _ = open_in_browser(app, &ext);
            }
            false
        })
        .build()
}

/// Audio I/O for the native voice engine: the system's devices — or, in the
/// self-test, none at all (a tone stands in for the microphone), so the test
/// never opens the machine's sound hardware.
#[cfg(feature = "self-test")]
fn voice_backend(self_test: Option<self_test::Mode>) -> voice::HostBackend {
    match self_test {
        Some(_) => self_test::voice_backend(),
        None => voice::HostBackend::system(),
    }
}

#[cfg(not(feature = "self-test"))]
fn voice_backend(_self_test: Option<()>) -> voice::HostBackend {
    voice::HostBackend::system()
}

fn main() {
    #[cfg(feature = "self-test")]
    let self_test = self_test::mode();
    #[cfg(not(feature = "self-test"))]
    let self_test: Option<()> = None;

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // A deep link in `_args` reaches `deep_link` through the deep-link plugin.
            show_main(app);
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .plugin(navigation_guard())
        .manage(PttState::default())
        .manage(PortalPttState::default())
        .manage(Arc::new(Keychain::new(self_test.is_some())))
        .manage(Arc::new(voice::VoiceHost::new(voice_backend(self_test))));

    macro_rules! commands {
        ($($extra:tt)*) => {
            tauri::generate_handler![
                secret_get, secret_set, secret_delete, keychain_status, set_ptt_shortcut, open_external,
                set_tray_status, deep_link_take,
                updater::update_status, updater::update_check, updater::update_install,
                updater::update_restart, updater::update_set_prefs,
                voice::voice_capabilities, voice::voice_join, voice::voice_leave, voice::voice_signal,
                voice::voice_set_mute, voice::voice_set_deaf, voice::voice_set_input_mode,
                voice::voice_set_ptt, voice::voice_set_vad_threshold, voice::voice_set_noise_suppression,
                voice::voice_apply_settings, voice::voice_set_input_device, voice::voice_set_output_device,
                voice::voice_refresh_devices, voice::voice_set_user_volume, voice::voice_set_output_volume,
                voice::voice_play_clip, voice::voice_stats,
                voice::voice_mic_test_start, voice::voice_mic_test_stop
                $($extra)*
            ]
        };
    }
    // The self-test registers one extra command that no capability grants:
    // the ACL has to reject it.
    #[cfg(feature = "self-test")]
    let builder = match self_test {
        Some(_) => builder
            .plugin(self_test::plugin())
            .invoke_handler(commands![, self_test::self_test_unlisted]),
        None => builder.invoke_handler(commands![]),
    };
    #[cfg(not(feature = "self-test"))]
    let builder = builder.invoke_handler(commands![]);

    #[allow(unused_mut)]
    let mut context = tauri::generate_context!();
    // Self-test: point the updater at the local fake update server.
    #[cfg(feature = "self-test")]
    if self_test.is_some() {
        self_test::configure_updater(&mut context);
    }

    builder
        .setup(move |app| {
            #[cfg(feature = "self-test")]
            if let Some(mode) = self_test {
                self_test::setup(app, mode);
            }
            app.manage(updater::Updates::new(app.handle()));
            updater::spawn_background_checks(app.handle());
            tray::build(app)?;
            deep_link::install(app.handle());
            #[cfg(target_os = "linux")]
            if let Some(w) = app.get_webview_window("main") {
                webkit::configure(&w, links::dev_url(app.handle()), self_test.is_some())?;
            }
            if std::env::args().any(|a| a == "--minimized")
                && let Some(w) = app.get_webview_window("main")
            {
                let _ = w.hide();
            }
            // Make sure `miackalvin://` opens this binary even when it wasn't
            // installed through a package (AppImage, portable). Not in the
            // self-test: it writes to ~/.local/share/applications.
            #[cfg(any(target_os = "linux", windows))]
            if self_test.is_none() {
                use tauri_plugin_deep_link::DeepLinkExt;
                let _ = app.deep_link().register_all();
            }
            // AppImage: add the app-menu entry + icon (off the UI thread).
            #[cfg(target_os = "linux")]
            if self_test.is_none() {
                std::thread::spawn(linux_install::integrate);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window hides to tray (Discord-like); quit from the tray menu.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .run(context)
        .unwrap_or_else(|e| {
            eprintln!("failed to start Miackalvin: {e}");
            std::process::exit(1);
        });
}
