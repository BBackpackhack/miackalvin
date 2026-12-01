//! Which media engine runs voice — pure, unit-tested natively.
//!
//! * Browser: always the WebRTC engine (`miackalvin-voice-web`).
//! * Desktop app: the WebRTC engine when the webview has `RTCPeerConnection`,
//!   otherwise the shell's native engine (`miackalvin-voice-native`, see
//!   `voice::native`). WebKitGTK builds without WebRTC (Arch's
//!   `webkit2gtk-4.1` 2.54, …) need it to connect at all.
//! * Desktop app with "Use native audio engine" on: the native engine even
//!   when WebRTC exists (global push-to-talk without the webview in the
//!   loop, RNNoise noise suppression). Audio only.

/// Local (per-device, not synced) preference: "1" = prefer the native engine.
pub const PREFER_NATIVE_KEY: &str = "voice_native_engine";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineKind {
    /// WebRTC in the browser / webview: audio, camera, screen share.
    Web,
    /// The desktop shell's native engine: audio only.
    Native,
}

impl EngineKind {
    /// Value of `<html data-voice-engine>` (diagnostics, desktop self-test).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Native => "native",
        }
    }
}

/// Why [`select_engine`] chose what it chose (shown in the settings).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineReason {
    /// Running in a browser.
    Browser,
    /// Desktop with a WebRTC-capable webview, native not requested.
    WebView,
    /// Desktop webview without `RTCPeerConnection`.
    NoWebRtc,
    /// The user turned on "Use native audio engine".
    Preferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineEnv {
    /// Inside the desktop shell.
    pub desktop: bool,
    /// `RTCPeerConnection` exists.
    pub webrtc: bool,
    /// "Use native audio engine" is on.
    pub prefer_native: bool,
}

pub fn select_engine(env: EngineEnv) -> (EngineKind, EngineReason) {
    match env {
        EngineEnv { desktop: false, .. } => (EngineKind::Web, EngineReason::Browser),
        EngineEnv { webrtc: false, .. } => (EngineKind::Native, EngineReason::NoWebRtc),
        EngineEnv {
            prefer_native: true,
            ..
        } => (EngineKind::Native, EngineReason::Preferred),
        _ => (EngineKind::Web, EngineReason::WebView),
    }
}

/// Parse the stored preference (absent / anything else = off).
pub fn parse_prefer_native(stored: Option<&str>) -> bool {
    stored.is_some_and(|s| s.trim() == "1")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(desktop: bool, webrtc: bool, prefer_native: bool) -> EngineEnv {
        EngineEnv {
            desktop,
            webrtc,
            prefer_native,
        }
    }

    #[test]
    fn browser_always_uses_webrtc() {
        for webrtc in [true, false] {
            for prefer in [true, false] {
                assert_eq!(
                    select_engine(env(false, webrtc, prefer)),
                    (EngineKind::Web, EngineReason::Browser)
                );
            }
        }
    }

    #[test]
    fn desktop_without_webrtc_uses_the_native_engine() {
        for prefer in [true, false] {
            assert_eq!(
                select_engine(env(true, false, prefer)),
                (EngineKind::Native, EngineReason::NoWebRtc)
            );
        }
    }

    #[test]
    fn desktop_with_webrtc_follows_the_setting() {
        assert_eq!(
            select_engine(env(true, true, false)),
            (EngineKind::Web, EngineReason::WebView)
        );
        assert_eq!(
            select_engine(env(true, true, true)),
            (EngineKind::Native, EngineReason::Preferred)
        );
    }

    #[test]
    fn stored_preference() {
        assert!(parse_prefer_native(Some("1")));
        assert!(!parse_prefer_native(Some("0")));
        assert!(!parse_prefer_native(Some("")));
        assert!(!parse_prefer_native(None));
        assert_eq!(EngineKind::Native.as_str(), "native");
    }
}
