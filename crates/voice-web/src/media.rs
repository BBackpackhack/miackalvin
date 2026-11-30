//! Pure media policy for the web engine: simulcast layers, capture
//! constraints and device-kind mapping. The SFU understands the `l`/`m`/`h`
//! rids and maps `VideoQuality::{Low, Medium, High}` onto them.

use miackalvin_voice_api::{AudioSettings, DeviceKind, TrackKind};

/// One simulcast encoding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    pub rid: &'static str,
    pub scale_down_by: f64,
    pub max_bitrate: u32,
}

/// Camera simulcast: quarter, half and full resolution.
pub const CAMERA_LAYERS: [Layer; 3] = [
    Layer {
        rid: "l",
        scale_down_by: 4.0,
        max_bitrate: 150_000,
    },
    Layer {
        rid: "m",
        scale_down_by: 2.0,
        max_bitrate: 500_000,
    },
    Layer {
        rid: "h",
        scale_down_by: 1.0,
        max_bitrate: 1_500_000,
    },
];

/// Screen share: one high-quality layer (text must stay legible).
pub const SCREEN_MAX_BITRATE: u32 = 2_500_000;

/// Camera capture target.
pub const CAMERA_WIDTH: u32 = 1280;
pub const CAMERA_HEIGHT: u32 = 720;
pub const CAMERA_FPS: f64 = 30.0;
pub const SCREEN_FPS: f64 = 30.0;

/// Microphone constraints derived from the user's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MicConstraints {
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    pub auto_gain_control: bool,
    pub device_id: Option<String>,
}

impl MicConstraints {
    pub fn from_settings(s: &AudioSettings) -> Self {
        Self {
            echo_cancellation: s.echo_cancellation,
            noise_suppression: s.noise_suppression,
            auto_gain_control: s.auto_gain_control,
            device_id: s.input_device.clone().filter(|d| !d.is_empty()),
        }
    }
}

/// `MediaDeviceInfo.kind` → our kind.
pub fn device_kind(kind: &str) -> Option<DeviceKind> {
    match kind {
        "audioinput" => Some(DeviceKind::AudioInput),
        "audiooutput" => Some(DeviceKind::AudioOutput),
        "videoinput" => Some(DeviceKind::VideoInput),
        _ => None,
    }
}

/// Local track kinds in the order they are declared to the SFU.
pub const LOCAL_KINDS: [TrackKind; 4] = [
    TrackKind::Audio,
    TrackKind::Video,
    TrackKind::ScreenVideo,
    TrackKind::ScreenAudio,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_are_ordered_and_named_for_the_sfu() {
        assert_eq!(
            CAMERA_LAYERS.iter().map(|l| l.rid).collect::<Vec<_>>(),
            vec!["l", "m", "h"]
        );
        assert!(
            CAMERA_LAYERS
                .windows(2)
                .all(|w| w[0].max_bitrate < w[1].max_bitrate)
        );
        assert_eq!(CAMERA_LAYERS[2].scale_down_by, 1.0);
    }

    #[test]
    fn constraints_follow_settings() {
        let mut s = AudioSettings {
            noise_suppression: false,
            input_device: Some(String::new()),
            ..Default::default()
        };
        let c = MicConstraints::from_settings(&s);
        assert!(c.echo_cancellation && !c.noise_suppression && c.auto_gain_control);
        assert_eq!(c.device_id, None);
        s.input_device = Some("abc".into());
        assert_eq!(
            MicConstraints::from_settings(&s).device_id.as_deref(),
            Some("abc")
        );
    }

    #[test]
    fn kinds() {
        assert_eq!(device_kind("audioinput"), Some(DeviceKind::AudioInput));
        assert_eq!(device_kind("videoinput"), Some(DeviceKind::VideoInput));
        assert_eq!(device_kind("bogus"), None);
    }
}
