//! System tray: quick actions plus an unread / mention indicator.
//!
//! The indicator is drawn into the tray icon itself (a dot in the corner):
//! tooltips are not supported by the Linux AppIndicator backend, so a
//! tooltip alone would show nothing there. Mentions additionally set the
//! window/dock badge count where the platform supports it.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const ID: &str = "main";
pub const ACTION_EVENT: &str = "tray-action";

/// `unread` as sent by the UI: a flag (current UI) or a count.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(untagged)]
pub enum Unread {
    Flag(bool),
    Count(u32),
}

impl Unread {
    pub fn any(self) -> bool {
        match self {
            Unread::Flag(b) => b,
            Unread::Count(n) => n > 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Status {
    pub unread: bool,
    pub mentions: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Indicator {
    None,
    Unread,
    Mention,
}

impl Status {
    pub fn indicator(&self) -> Indicator {
        if self.mentions > 0 {
            Indicator::Mention
        } else if self.unread {
            Indicator::Unread
        } else {
            Indicator::None
        }
    }

    pub fn tooltip(&self) -> String {
        match (self.mentions, self.unread) {
            (0, false) => "Miackalvin".to_string(),
            (0, true) => "Miackalvin — unread messages".to_string(),
            (1, _) => "Miackalvin — 1 mention".to_string(),
            (m, _) => format!("Miackalvin — {m} mentions"),
        }
    }
}

#[derive(Default)]
pub struct TrayState(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    applied: Option<Status>,
    shown: Option<Indicator>,
    /// Icon variants for `Indicator::{None, Unread, Mention}`, built lazily.
    icons: Option<[Image<'static>; 3]>,
}

/// What the tray currently shows (for the self-test).
#[cfg_attr(not(feature = "self-test"), allow(dead_code))]
pub fn snapshot<R: Runtime>(app: &AppHandle<R>) -> serde_json::Value {
    let state = app.state::<TrayState>();
    let inner = state.0.lock().unwrap_or_else(|e| e.into_inner());
    serde_json::json!({
        "tray": app.tray_by_id(ID).is_some(),
        "status": inner.applied,
        "tooltip": inner.applied.map(|s| s.tooltip()),
        "indicator": inner.shown,
    })
}

pub fn set_status<R: Runtime>(app: &AppHandle<R>, status: Status) -> Result<(), String> {
    let state = app.state::<TrayState>();
    let mut inner = state.0.lock().unwrap_or_else(|e| e.into_inner());
    if inner.applied == Some(status) {
        return Ok(());
    }
    if let Some(tray) = app.tray_by_id(ID) {
        tray.set_tooltip(Some(status.tooltip()))
            .map_err(|e| e.to_string())?;
        let indicator = status.indicator();
        if inner.shown != Some(indicator) {
            if inner.icons.is_none() {
                inner.icons = app.default_window_icon().map(variants);
            }
            if let Some(icons) = &inner.icons {
                tray.set_icon(Some(icons[indicator as usize].clone()))
                    .map_err(|e| e.to_string())?;
                inner.shown = Some(indicator);
            }
        }
    }
    if let Some(w) = app.get_webview_window("main") {
        // Unsupported on some platforms / desktops; the tray icon already shows it.
        let _ = w.set_badge_count((status.mentions > 0).then_some(i64::from(status.mentions)));
    }
    inner.applied = Some(status);
    Ok(())
}

pub fn handle_menu<R: Runtime>(app: &AppHandle<R>, id: &str) {
    match id {
        "show" => crate::show_main(app),
        "mute" => {
            let _ = app.emit(ACTION_EVENT, "toggle-mute");
        }
        "deafen" => {
            let _ = app.emit(ACTION_EVENT, "toggle-deafen");
        }
        "quit" => app.exit(0),
        _ => {}
    }
}

pub fn build<R: Runtime>(app: &tauri::App<R>) -> tauri::Result<()> {
    app.manage(TrayState::default());
    let show = MenuItem::with_id(app, "show", "Open Miackalvin", true, None::<&str>)?;
    let mute = MenuItem::with_id(app, "mute", "Toggle mute", true, None::<&str>)?;
    let deafen = MenuItem::with_id(app, "deafen", "Toggle deafen", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &sep1, &mute, &deafen, &sep2, &quit])?;
    let mut builder = TrayIconBuilder::with_id(ID)
        .tooltip("Miackalvin")
        .menu(&menu)
        .show_menu_on_left_click(false);
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder
        .on_menu_event(|app, ev| handle_menu(app, ev.id().as_ref()))
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                crate::show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// The base icon plus "unread" and "mention" variants with a corner dot.
fn variants(base: &Image<'_>) -> [Image<'static>; 3] {
    let plain = Image::new_owned(base.rgba().to_vec(), base.width(), base.height());
    let unread = with_dot(base, [0xf2, 0xf3, 0xf5]);
    let mention = with_dot(base, [0xf2, 0x3f, 0x43]);
    [plain, unread, mention]
}

/// Draw an anti-aliased dot in the top-right corner, separated from the icon
/// by a transparent ring so it stays visible on any panel colour.
fn with_dot(base: &Image<'_>, rgb: [u8; 3]) -> Image<'static> {
    let (w, h) = (base.width(), base.height());
    let mut px = base.rgba().to_vec();
    let size = w.min(h) as f32;
    let r = (size * 0.2).max(2.5);
    let ring = (size * 0.07).max(1.0);
    let (cx, cy) = (w as f32 - r - ring, r + ring);
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let Some(p) = px.get_mut(i..i + 4) else {
                continue;
            };
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let dot = (r + 0.5 - d).clamp(0.0, 1.0);
            let cut = (r + ring + 0.5 - d).clamp(0.0, 1.0);
            // punch the ring out of the base icon, then composite the dot over it
            let base_a = f32::from(p[3]) * (1.0 - cut);
            let out_a = 255.0 * dot + base_a * (1.0 - dot);
            for c in 0..3 {
                let v = f32::from(rgb[c]) * 255.0 * dot + f32::from(p[c]) * base_a * (1.0 - dot);
                p[c] = if out_a > 0.0 {
                    (v / out_a).round().clamp(0.0, 255.0) as u8
                } else {
                    0
                };
            }
            p[3] = out_a.round().clamp(0.0, 255.0) as u8;
        }
    }
    Image::new_owned(px, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_text_and_indicator() {
        let s = |unread, mentions| Status { unread, mentions };
        assert_eq!(s(false, 0).tooltip(), "Miackalvin");
        assert_eq!(s(true, 0).tooltip(), "Miackalvin — unread messages");
        assert_eq!(s(true, 1).tooltip(), "Miackalvin — 1 mention");
        assert_eq!(s(false, 3).tooltip(), "Miackalvin — 3 mentions");
        assert_eq!(s(false, 0).indicator(), Indicator::None);
        assert_eq!(s(true, 0).indicator(), Indicator::Unread);
        assert_eq!(s(true, 2).indicator(), Indicator::Mention);
    }

    #[test]
    fn unread_accepts_flag_or_count() {
        let u: Unread = serde_json::from_value(serde_json::json!(true)).unwrap();
        assert!(u.any());
        let u: Unread = serde_json::from_value(serde_json::json!(0)).unwrap();
        assert!(!u.any());
        let u: Unread = serde_json::from_value(serde_json::json!(7)).unwrap();
        assert!(u.any());
        assert!(serde_json::from_value::<Unread>(serde_json::json!("x")).is_err());
    }

    #[test]
    fn dot_is_drawn_in_the_corner() {
        let (w, h) = (32u32, 32u32);
        let base = Image::new_owned(vec![0x40; (w * h * 4) as usize], w, h);
        let [plain, unread, mention] = variants(&base);
        assert_eq!(plain.rgba(), base.rgba());
        let px = |img: &Image<'_>, x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            img.rgba()[i..i + 4].to_vec()
        };
        // dot centre (top right) is opaque red / light, bottom-left corner untouched
        assert_eq!(px(&mention, 23, 8), vec![0xf2, 0x3f, 0x43, 0xff]);
        assert_eq!(px(&unread, 23, 8), vec![0xf2, 0xf3, 0xf5, 0xff]);
        assert_eq!(px(&mention, 1, 30), px(&base, 1, 30));
        assert_eq!(mention.width(), w);
    }
}
