//! Miackalvin desktop shell.
//!
//! The UI is the same Leptos/WASM bundle the web client uses, loaded from the
//! app's own assets (never from a remote origin). The shell adds:
//! * OS keychain storage for session tokens (`secret_*` commands)
//! * a global push-to-talk shortcut (emits `ptt` events with `true`/`false`)
//! * system tray with quick mute/deafen and unread indicator
//! * native notifications, deep links (`miackalvin://invite/<code>`), autostart
//! * signed auto-updates
//! * WebRTC enabled in WebKitGTK on Linux
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

use std::sync::Mutex;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

const KEYRING_SERVICE: &str = "app.miackalvin.desktop";

#[derive(Default)]
struct PttState(Mutex<Option<Shortcut>>);

/// Keys are namespaced per instance + account by the UI, e.g. `token:https://chat.example.com:<user_id>`.
fn validate_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > 256 || key.chars().any(char::is_control) {
        return Err("invalid key".into());
    }
    Ok(())
}

#[tauri::command]
fn secret_get(key: String) -> Result<Option<String>, String> {
    validate_key(&key)?;
    let entry = keyring::Entry::new(KEYRING_SERVICE, &key).map_err(|e| e.to_string())?;
    match entry.get_password() {
        Ok(v) => Ok(Some(v)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
fn secret_set(key: String, value: String) -> Result<(), String> {
    validate_key(&key)?;
    if value.len() > 4096 {
        return Err("value too large".into());
    }
    keyring::Entry::new(KEYRING_SERVICE, &key).and_then(|e| e.set_password(&value)).map_err(|e| e.to_string())
}

#[tauri::command]
fn secret_delete(key: String) -> Result<(), String> {
    validate_key(&key)?;
    match keyring::Entry::new(KEYRING_SERVICE, &key).and_then(|e| e.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Register (or clear with `None`) the global push-to-talk shortcut, e.g. "CommandOrControl+Shift+Space".
#[tauri::command]
fn set_ptt_shortcut(app: AppHandle, state: tauri::State<'_, PttState>, accelerator: Option<String>) -> Result<(), String> {
    let gs = app.global_shortcut();
    let mut current = state.0.lock().map_err(|_| "lock poisoned")?;
    if let Some(old) = current.take() {
        let _ = gs.unregister(old);
    }
    if let Some(acc) = accelerator {
        let sc: Shortcut = acc.parse().map_err(|e| format!("invalid shortcut: {e}"))?;
        gs.on_shortcut(sc, move |app, _sc, ev| {
            let pressed = ev.state() == ShortcutState::Pressed;
            let _ = app.emit("ptt", pressed);
        })
        .map_err(|e| e.to_string())?;
        *current = Some(sc);
    }
    Ok(())
}

/// Open only http(s)/mailto links externally; everything else is refused.
#[tauri::command]
fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    let parsed = url::Url::parse(&url).map_err(|_| "invalid url")?;
    if !matches!(parsed.scheme(), "http" | "https" | "mailto") {
        return Err("scheme not allowed".into());
    }
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(parsed.as_str(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_tray_status(app: AppHandle, unread: u32, mentions: u32) -> Result<(), String> {
    if let Some(tray) = app.tray_by_id("main") {
        let tip = match (mentions, unread) {
            (0, 0) => "Miackalvin".to_string(),
            (0, u) => format!("Miackalvin — {u} unread"),
            (m, _) => format!("Miackalvin — {m} mention{}", if m == 1 { "" } else { "s" }),
        };
        tray.set_tooltip(Some(tip)).map_err(|e| e.to_string())?;
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_badge_count(if mentions > 0 { Some(mentions as i64) } else { None });
    }
    Ok(())
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Open Miackalvin", true, None::<&str>)?;
    let mute = MenuItem::with_id(app, "mute", "Toggle mute", true, None::<&str>)?;
    let deafen = MenuItem::with_id(app, "deafen", "Toggle deafen", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &PredefinedMenuItem::separator(app)?, &mute, &deafen, &PredefinedMenuItem::separator(app)?, &quit])?;
    let mut builder = TrayIconBuilder::with_id("main").tooltip("Miackalvin").menu(&menu).show_menu_on_left_click(false);
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "show" => show_main(app),
            "mute" => {
                let _ = app.emit("tray-action", "toggle-mute");
            }
            "deafen" => {
                let _ = app.emit("tray-action", "toggle-deafen");
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn enable_webkit_media(window: &tauri::WebviewWindow) {
    let _ = window.with_webview(|wv| {
        use webkit2gtk::{PermissionRequestExt, SettingsExt, WebViewExt};
        let view = wv.inner();
        if let Some(settings) = view.settings() {
            settings.set_enable_webrtc(true);
            settings.set_enable_media_stream(true);
            settings.set_enable_mediasource(true);
            settings.set_media_playback_requires_user_gesture(false);
        }
        // Grant mic/camera/screen permission prompts from our own (local) UI only.
        view.connect_permission_request(|_view, req| {
            req.allow();
            true
        });
    });
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            show_main(app);
            if let Some(link) = args.iter().find(|a| a.starts_with("miackalvin://")) {
                let _ = app.emit("deep-link", link.clone());
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--minimized"])))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .manage(PttState::default())
        .invoke_handler(tauri::generate_handler![secret_get, secret_set, secret_delete, set_ptt_shortcut, open_external, set_tray_status])
        .setup(|app| {
            build_tray(app)?;
            #[cfg(target_os = "linux")]
            if let Some(w) = app.get_webview_window("main") {
                enable_webkit_media(&w);
            }
            if std::env::args().any(|a| a == "--minimized")
                && let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            #[cfg(any(target_os = "linux", windows))]
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                let _ = app.deep_link().register_all();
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
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("failed to start Miackalvin: {e}");
            std::process::exit(1);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_validation() {
        assert!(validate_key("token:https://x:1").is_ok());
        assert!(validate_key("").is_err());
        assert!(validate_key("a\nb").is_err());
        assert!(validate_key(&"k".repeat(300)).is_err());
    }
}
