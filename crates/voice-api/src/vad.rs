//! Level metering, voice activity detection and transmit gating shared by
//! the engines (the web engine feeds it `AnalyserNode` data, the native
//! engine feeds it captured PCM).

use crate::InputMode;

/// Default VAD threshold (dBFS RMS).
pub const DEFAULT_THRESHOLD_DB: f32 = -50.0;
/// How long we keep transmitting after the level drops below the threshold.
pub const DEFAULT_HANGOVER_MS: u32 = 300;
/// Floor returned for digital silence.
pub const SILENCE_DB: f32 = -100.0;

/// Root-mean-square of `samples` (linear, full scale = 1.0).
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

/// RMS level in dBFS, floored at [`SILENCE_DB`].
pub fn rms_db(samples: &[f32]) -> f32 {
    linear_to_db(rms(samples))
}

pub fn linear_to_db(v: f32) -> f32 {
    if v <= 0.0 || !v.is_finite() {
        return SILENCE_DB;
    }
    (20.0 * v.log10()).max(SILENCE_DB)
}

/// RFC 6464 audio level (0 = loudest, 127 = silence) from a dBFS value.
pub fn rfc6464_level(db: f32) -> u8 {
    (-db).clamp(0.0, 127.0) as u8
}

/// Energy VAD with a threshold and hangover.
#[derive(Clone, Debug)]
pub struct Vad {
    threshold_db: f32,
    hangover_frames: u32,
    remaining: u32,
}

impl Vad {
    pub fn new(threshold_db: f32, hangover_ms: u32, frame_ms: u32) -> Self {
        Self {
            threshold_db,
            hangover_frames: hangover_ms.div_ceil(frame_ms.max(1)),
            remaining: 0,
        }
    }

    pub fn threshold_db(&self) -> f32 {
        self.threshold_db
    }

    pub fn set_threshold_db(&mut self, db: f32) {
        if db.is_finite() {
            self.threshold_db = db.clamp(SILENCE_DB, 0.0);
        }
    }

    /// Feed one frame's level; returns whether voice is active.
    pub fn process(&mut self, level_db: f32) -> bool {
        if level_db >= self.threshold_db {
            self.remaining = self.hangover_frames.max(1);
            return true;
        }
        if self.remaining > 0 {
            self.remaining -= 1;
            return self.remaining > 0;
        }
        false
    }

    pub fn reset(&mut self) {
        self.remaining = 0;
    }
}

impl Default for Vad {
    fn default() -> Self {
        Self::new(DEFAULT_THRESHOLD_DB, DEFAULT_HANGOVER_MS, crate::FRAME_MS)
    }
}

/// Mute / push-to-talk / voice-activity decision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransmitGate {
    pub mode: InputMode,
    pub muted: bool,
    /// Deafen implies mute.
    pub deafened: bool,
    pub ptt_active: bool,
}

impl TransmitGate {
    /// Whether to transmit this frame given the VAD result.
    pub fn transmit(&self, voice_active: bool) -> bool {
        if self.muted || self.deafened {
            return false;
        }
        match self.mode {
            InputMode::PushToTalk => self.ptt_active,
            InputMode::VoiceActivity => voice_active,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(rms_db(&[]), SILENCE_DB);
        assert_eq!(rms_db(&[0.0; 960]), SILENCE_DB);
        let full: Vec<f32> = (0..960)
            .map(|i| if i % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        assert!(rms_db(&full).abs() < 0.01);
        let sine: Vec<f32> = (0..960)
            .map(|i| 0.5 * (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0).sin())
            .collect();
        // 0.5 amplitude sine ≈ -9 dBFS RMS
        assert!((rms_db(&sine) + 9.03).abs() < 0.2, "{}", rms_db(&sine));
        assert_eq!(rfc6464_level(-30.0), 30);
        assert_eq!(rfc6464_level(5.0), 0);
        assert_eq!(rfc6464_level(-200.0), 127);
    }

    #[test]
    fn vad_threshold_and_hangover() {
        let mut v = Vad::new(-40.0, 60, 20); // 3 frames hangover
        assert!(!v.process(-60.0));
        assert!(v.process(-30.0));
        // hangover keeps it active for 2 more frames, then off
        assert!(v.process(-60.0));
        assert!(v.process(-60.0));
        assert!(!v.process(-60.0));
        assert!(!v.process(-60.0));
        v.set_threshold_db(-70.0);
        assert!(v.process(-60.0));
        v.set_threshold_db(f32::NAN);
        assert_eq!(v.threshold_db(), -70.0);
    }

    #[test]
    fn gate() {
        let mut g = TransmitGate::default();
        assert!(g.transmit(true));
        assert!(!g.transmit(false));
        g.muted = true;
        assert!(!g.transmit(true));
        g.muted = false;
        g.mode = InputMode::PushToTalk;
        assert!(!g.transmit(true));
        g.ptt_active = true;
        assert!(g.transmit(false));
        g.deafened = true;
        assert!(!g.transmit(true));
    }
}
