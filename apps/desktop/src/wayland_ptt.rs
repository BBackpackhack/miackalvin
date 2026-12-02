//! Global push-to-talk on Wayland through the XDG `GlobalShortcuts` portal
//! (KDE Plasma 6, GNOME 48+, Hyprland…). X11 key grabs only fire while an
//! XWayland window has focus, so under a Wayland session we ask the
//! compositor instead. The compositor may show a confirmation dialog the
//! first time and lets the user change the key in its own settings.
//!
//! Falls back to the X11 path (`tauri-plugin-global-shortcut`) when there is
//! no Wayland display, no portal, or `MIACKALVIN_PTT_BACKEND=x11`.

use ashpd::desktop::CreateSessionOptions;
use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use tauri::{AppHandle, Emitter};

const SHORTCUT_ID: &str = "push-to-talk";

/// Should push-to-talk use the portal (decided from the environment)?
pub fn wanted() -> bool {
    prefer_portal(
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        std::env::var("MIACKALVIN_PTT_BACKEND").ok().as_deref(),
    )
}

fn prefer_portal(wayland: bool, backend: Option<&str>) -> bool {
    match backend {
        Some("x11") => false,
        Some("portal") => true,
        _ => wayland,
    }
}

/// Convert a Tauri accelerator ("Control+Shift+F9", "CommandOrControl+KeyV")
/// to the XDG shortcuts trigger format ("CTRL+SHIFT+F9", "CTRL+v").
pub fn to_xdg_trigger(accelerator: &str) -> Option<String> {
    let mut mods = Vec::new();
    let mut key = None;
    for part in accelerator
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        match part.to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "commandorcontrol" | "cmdorctrl" | "commandorctrl" => {
                mods.push("CTRL")
            }
            "shift" => mods.push("SHIFT"),
            "alt" | "option" => mods.push("ALT"),
            "super" | "meta" | "command" | "cmd" => mods.push("LOGO"),
            _ => {
                if key.is_some() {
                    return None; // two non-modifier keys
                }
                key = Some(keysym(part)?);
            }
        }
    }
    let key = key?;
    mods.dedup();
    let mut out = mods.join("+");
    if !out.is_empty() {
        out.push('+');
    }
    out.push_str(&key);
    Some(out)
}

/// Map a W3C `KeyboardEvent.code`-style key name to an X keysym name.
fn keysym(code: &str) -> Option<String> {
    if let Some(c) = code.strip_prefix("Key").filter(|c| c.len() == 1) {
        return Some(c.to_ascii_lowercase());
    }
    if let Some(d) = code.strip_prefix("Digit").filter(|d| d.len() == 1) {
        return Some(d.to_string());
    }
    if code.len() == 1 && code.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Some(code.to_ascii_lowercase());
    }
    if let Some(n) = code
        .strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .filter(|n| (1..=24).contains(n))
    {
        return Some(format!("F{n}"));
    }
    let s = match code {
        "Space" => "space",
        "Enter" => "Return",
        "Tab" => "Tab",
        "Escape" => "Escape",
        "Backspace" => "BackSpace",
        "Insert" => "Insert",
        "Delete" => "Delete",
        "Home" => "Home",
        "End" => "End",
        "PageUp" => "Prior",
        "PageDown" => "Next",
        "ArrowUp" | "Up" => "Up",
        "ArrowDown" | "Down" => "Down",
        "ArrowLeft" | "Left" => "Left",
        "ArrowRight" | "Right" => "Right",
        "Backquote" => "grave",
        "Minus" => "minus",
        "Equal" => "equal",
        "BracketLeft" => "bracketleft",
        "BracketRight" => "bracketright",
        "Backslash" => "backslash",
        "Semicolon" => "semicolon",
        "Quote" => "apostrophe",
        "Comma" => "comma",
        "Period" => "period",
        "Slash" => "slash",
        "CapsLock" => "Caps_Lock",
        "Pause" => "Pause",
        "ScrollLock" => "Scroll_Lock",
        "PrintScreen" => "Print",
        _ => return None,
    };
    Some(s.to_string())
}

/// A live portal binding; dropping it stops listening (and closes the session).
pub struct PortalPtt {
    task: tauri::async_runtime::JoinHandle<()>,
}

impl Drop for PortalPtt {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Bind push-to-talk through the portal and forward activations as `event`
/// (`true` pressed / `false` released). Errors mean "use the X11 path".
pub async fn bind(
    app: AppHandle,
    accelerator: &str,
    event: &'static str,
) -> Result<PortalPtt, String> {
    let trigger =
        to_xdg_trigger(accelerator).ok_or_else(|| format!("invalid shortcut: {accelerator}"))?;
    let portal = GlobalShortcuts::new()
        .await
        .map_err(|e| format!("GlobalShortcuts portal unavailable: {e}"))?;
    let session = portal
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(|e| format!("portal session: {e}"))?;
    let shortcut = NewShortcut::new(SHORTCUT_ID, "Push to talk (Miackalvin)")
        .preferred_trigger(trigger.as_str());
    portal
        .bind_shortcuts(&session, &[shortcut], None, BindShortcutsOptions::default())
        .await
        .map_err(|e| format!("portal bind: {e}"))?
        .response()
        .map_err(|e| format!("portal bind refused: {e}"))?;
    let mut activated = portal
        .receive_activated()
        .await
        .map_err(|e| format!("portal signal: {e}"))?;
    let mut deactivated = portal
        .receive_deactivated()
        .await
        .map_err(|e| format!("portal signal: {e}"))?;
    let task = tauri::async_runtime::spawn(async move {
        // Keep the proxy and session alive for as long as we listen.
        let _keep = (&portal, &session);
        loop {
            tokio::select! {
                Some(a) = activated.next() => if a.shortcut_id() == SHORTCUT_ID {
                    let _ = app.emit(event, true);
                },
                Some(d) = deactivated.next() => if d.shortcut_id() == SHORTCUT_ID {
                    let _ = app.emit(event, false);
                },
                else => break,
            }
        }
    });
    Ok(PortalPtt { task })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_accelerators() {
        assert_eq!(
            to_xdg_trigger("Control+Shift+F9").as_deref(),
            Some("CTRL+SHIFT+F9")
        );
        assert_eq!(
            to_xdg_trigger("CommandOrControl+Alt+Super+KeyV").as_deref(),
            Some("CTRL+ALT+LOGO+v")
        );
        assert_eq!(to_xdg_trigger("Space").as_deref(), Some("space"));
        assert_eq!(
            to_xdg_trigger("Shift+Backquote").as_deref(),
            Some("SHIFT+grave")
        );
        assert_eq!(to_xdg_trigger("Digit5").as_deref(), Some("5"));
        assert_eq!(to_xdg_trigger("Control+Nope"), None);
        assert_eq!(to_xdg_trigger("Control+Shift"), None, "modifier only");
        assert_eq!(to_xdg_trigger("KeyA+KeyB"), None, "two keys");
    }

    #[test]
    fn backend_selection() {
        assert!(prefer_portal(true, None));
        assert!(!prefer_portal(false, None));
        assert!(!prefer_portal(true, Some("x11")));
        assert!(prefer_portal(false, Some("portal")));
    }
}
