//! Linux (WebKitGTK): enable WebRTC / media capture for voice & video, and
//! answer permission requests ourselves — WebKitGTK has no prompt UI of its
//! own. Only microphone / camera / screen capture (and the device list) are
//! granted, and only to the app's own UI; everything else (geolocation,
//! pointer lock, clipboard reads, …) is denied.
//!
//! Note: `RTCPeerConnection` additionally needs a WebKitGTK *built* with
//! WebRTC (`ENABLE_WEB_RTC`); some distributions ship it without, in which
//! case the setting below has no effect.

use std::sync::OnceLock;
use tauri::{Runtime, WebviewWindow};

/// The media settings as read back after applying them (for diagnostics).
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Applied {
    pub webrtc: bool,
    pub media_stream: bool,
    pub mediasource: bool,
    pub mock_capture_devices: bool,
}

static APPLIED: OnceLock<Applied> = OnceLock::new();

#[cfg_attr(not(feature = "self-test"), allow(dead_code))]
pub fn applied() -> Option<Applied> {
    APPLIED.get().copied()
}

/// Is a permission request granted? Media capture for our own UI only.
fn allow(ours: bool, media: bool) -> bool {
    ours && media
}

/// `mock_capture`: self-test only — WebKit's built-in fake capture devices,
/// so `getUserMedia` can be exercised on a machine without a microphone.
pub fn configure<R: Runtime>(
    window: &WebviewWindow<R>,
    dev_url: Option<url::Url>,
    mock_capture: bool,
) -> tauri::Result<()> {
    window.with_webview(move |wv| {
        use webkit2gtk::glib::prelude::ObjectExt;
        use webkit2gtk::{
            DeviceInfoPermissionRequest, PermissionRequestExt, SettingsExt,
            UserMediaPermissionRequest, WebViewExt,
        };
        let view = wv.inner();
        if let Some(settings) = view.settings() {
            settings.set_enable_webrtc(true);
            settings.set_enable_media_stream(true);
            settings.set_enable_mediasource(true);
            settings.set_media_playback_requires_user_gesture(false);
            if mock_capture {
                settings.set_enable_mock_capture_devices(true);
            }
            let _ = APPLIED.set(Applied {
                webrtc: settings.enables_webrtc(),
                media_stream: settings.enables_media_stream(),
                mediasource: settings.enables_mediasource(),
                mock_capture_devices: settings.enables_mock_capture_devices(),
            });
        }
        view.connect_permission_request(move |view, req| {
            let ours = view
                .uri()
                .and_then(|u| url::Url::parse(&u).ok())
                .is_some_and(|u| crate::links::is_app_url(&u, dev_url.as_ref()));
            let media =
                req.is::<UserMediaPermissionRequest>() || req.is::<DeviceInfoPermissionRequest>();
            let granted = allow(ours, media);
            #[cfg(feature = "self-test")]
            if let Ok(mut log) = DECISIONS.lock() {
                log.push(format!(
                    "{}:{}",
                    req.type_().name(),
                    if granted { "allow" } else { "deny" }
                ));
            }
            if granted {
                req.allow();
            } else {
                req.deny();
            }
            true
        });
    })
}

/// Self-test: every permission decision, as `<GType>:<allow|deny>`.
#[cfg(feature = "self-test")]
static DECISIONS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[cfg(feature = "self-test")]
pub fn decisions() -> Vec<String> {
    DECISIONS.lock().map(|l| l.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn permission_policy() {
        assert!(super::allow(true, true));
        assert!(!super::allow(true, false));
        assert!(!super::allow(false, true));
        assert!(!super::allow(false, false));
    }
}
