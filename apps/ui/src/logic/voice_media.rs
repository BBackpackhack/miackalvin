//! Pure helpers for the voice UI: friendly media-permission errors, engine
//! error attribution, soundboard search and the synthesised join/leave
//! chimes (tiny WAV clips mixed through the engine like soundboard sounds).

/// Which capture produced an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSource {
    Microphone,
    Camera,
    Screen,
}

/// `getUserMedia` / `getDisplayMedia` failure classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaErrorKind {
    /// The user or browser blocked access.
    Denied,
    /// The operating system blocked access (e.g. macOS screen recording).
    DeniedBySystem,
    /// The user closed the screen picker.
    Cancelled,
    NotFound,
    /// Device busy / hardware error.
    InUse,
    /// Insecure context or no `mediaDevices` API.
    Insecure,
    Unsupported,
    Other,
}

/// Classify a raw engine error string (`"NotAllowedError: Permission denied"`).
pub fn classify_media_error(source: MediaSource, raw: &str) -> MediaErrorKind {
    let r = raw;
    let has = |s: &str| r.contains(s);
    if has("NotAllowedError") || has("PermissionDeniedError") || has("Permission denied") {
        if has("by system") {
            return MediaErrorKind::DeniedBySystem;
        }
        // Chrome reports a dismissed screen picker as a plain NotAllowedError.
        if source == MediaSource::Screen && !has("dismissed") {
            return MediaErrorKind::Cancelled;
        }
        return MediaErrorKind::Denied;
    }
    if has("AbortError") && source == MediaSource::Screen {
        return MediaErrorKind::Cancelled;
    }
    if has("NotFoundError") || has("DevicesNotFoundError") || has("not found") {
        return MediaErrorKind::NotFound;
    }
    if has("NotReadableError")
        || has("TrackStartError")
        || has("AbortError")
        || has("Could not start")
    {
        return MediaErrorKind::InUse;
    }
    if has("SecurityError") || has("secure context") || has("undefined") {
        return MediaErrorKind::Insecure;
    }
    if has("NotSupportedError") || has("not supported") || has("is not a function") {
        return MediaErrorKind::Unsupported;
    }
    MediaErrorKind::Other
}

/// i18n keys (title, body) for a media error.
pub fn media_error_keys(source: MediaSource, kind: MediaErrorKind) -> (&'static str, &'static str) {
    use MediaErrorKind as K;
    use MediaSource as S;
    let title = match source {
        S::Microphone => "voice.err.mic",
        S::Camera => "voice.err.camera",
        S::Screen => "voice.err.screen",
    };
    let body = match (source, kind) {
        (S::Screen, K::Cancelled) => "voice.err.screen_cancelled",
        (S::Screen, K::DeniedBySystem) => "voice.err.screen_system",
        (_, K::DeniedBySystem) => "voice.err.system",
        (S::Microphone, K::Denied) => "voice.err.mic_denied",
        (S::Camera, K::Denied) => "voice.err.camera_denied",
        (S::Screen, K::Denied) => "voice.err.screen_denied",
        (S::Microphone, K::NotFound) => "voice.err.mic_missing",
        (S::Camera, K::NotFound) => "voice.err.camera_missing",
        (_, K::InUse) => "voice.err.in_use",
        (_, K::Insecure) => "voice.err.insecure",
        (_, K::Unsupported) => "voice.err.unsupported",
        _ => "voice.err.generic",
    };
    (title, body)
}

/// Where an engine `Error` string came from (the engine prefixes most).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineErrorSource {
    Microphone,
    Soundboard,
    RemoteAudio,
    Devices,
    Connection,
    OutputDevice,
    /// No prefix: a camera / screen / renegotiation step of the worker.
    Unattributed,
}

pub fn engine_error_source(raw: &str) -> EngineErrorSource {
    if raw.starts_with("microphone:") {
        EngineErrorSource::Microphone
    } else if raw.starts_with("soundboard clip") {
        EngineErrorSource::Soundboard
    } else if raw.starts_with("remote audio:") {
        EngineErrorSource::RemoteAudio
    } else if raw.starts_with("devices:") {
        EngineErrorSource::Devices
    } else if raw.starts_with("voice connection:") {
        EngineErrorSource::Connection
    } else if raw.contains("cannot choose the output device") {
        EngineErrorSource::OutputDevice
    } else {
        EngineErrorSource::Unattributed
    }
}

// ── soundboard search ──────────────────────────────────────────────────────

/// Match score of a sound for a search query (lower is better), `None` if
/// it doesn't match. Empty queries match everything.
pub fn sound_score(query: &str, name: &str, emoji: &str) -> Option<u32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let n = name.to_lowercase();
    if n == q {
        return Some(0);
    }
    if n.starts_with(&q) {
        return Some(1);
    }
    if n.split(|c: char| !c.is_alphanumeric())
        .any(|w| w.starts_with(&q))
    {
        return Some(2);
    }
    if n.contains(&q) {
        return Some(3);
    }
    if !emoji.is_empty() && (emoji == q || emoji.to_lowercase().contains(&q)) {
        return Some(4);
    }
    None
}

/// Indices of matching items, best first (stable for equal scores).
pub fn filter_sounds<'a>(
    query: &str,
    items: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Vec<usize> {
    let mut hits: Vec<(u32, usize)> = items
        .into_iter()
        .enumerate()
        .filter_map(|(i, (name, emoji))| sound_score(query, name, emoji).map(|s| (s, i)))
        .collect();
    hits.sort();
    hits.into_iter().map(|(_, i)| i).collect()
}

// ── chimes ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chime {
    /// Someone joined your call.
    Join,
    /// Someone left your call.
    Leave,
}

const CHIME_RATE: u32 = 48_000;

/// A short two-note chime as a 16-bit mono PCM WAV file.
pub fn chime_wav(chime: Chime) -> Vec<u8> {
    // E5 → A5 rising for joins, the reverse for leaves.
    let notes: [(f32, f32); 2] = match chime {
        Chime::Join => [(659.25, 0.09), (880.0, 0.16)],
        Chime::Leave => [(880.0, 0.09), (587.33, 0.16)],
    };
    let mut samples: Vec<i16> = vec![];
    for (freq, secs) in notes {
        let n = (secs * CHIME_RATE as f32) as usize;
        let attack = (0.006 * CHIME_RATE as f32) as usize;
        for i in 0..n {
            let t = i as f32 / CHIME_RATE as f32;
            let env_attack = (i as f32 / attack as f32).min(1.0);
            let env_decay = (-t * 9.0).exp();
            // a little second harmonic for a softer bell tone
            let s = (t * freq * std::f32::consts::TAU).sin() * 0.8
                + (t * freq * 2.0 * std::f32::consts::TAU).sin() * 0.2;
            let v = s * env_attack * env_decay * 0.32;
            samples.push((v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
        }
    }
    wav_pcm16(&samples, CHIME_RATE)
}

/// Encode mono 16-bit PCM as a RIFF/WAVE file.
pub fn wav_pcm16(samples: &[i16], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_errors_are_classified() {
        use MediaErrorKind as K;
        use MediaSource as S;
        assert_eq!(
            classify_media_error(S::Camera, "NotAllowedError: Permission denied"),
            K::Denied
        );
        assert_eq!(
            classify_media_error(S::Screen, "NotAllowedError: Permission denied"),
            K::Cancelled
        );
        assert_eq!(
            classify_media_error(S::Screen, "NotAllowedError: Permission denied by system"),
            K::DeniedBySystem
        );
        assert_eq!(
            classify_media_error(
                S::Microphone,
                "microphone: NotFoundError: Requested device not found"
            ),
            K::NotFound
        );
        assert_eq!(
            classify_media_error(S::Camera, "NotReadableError: Could not start video source"),
            K::InUse
        );
        assert_eq!(
            classify_media_error(
                S::Camera,
                "TypeError: Cannot read properties of undefined (reading 'getUserMedia')"
            ),
            K::Insecure
        );
        assert_eq!(
            classify_media_error(S::Screen, "NotSupportedError: Not supported"),
            K::Unsupported
        );
        assert_eq!(classify_media_error(S::Camera, "boom"), K::Other);
    }

    #[test]
    fn media_error_keys_exist() {
        use MediaErrorKind as K;
        use MediaSource as S;
        for s in [S::Microphone, S::Camera, S::Screen] {
            for k in [
                K::Denied,
                K::DeniedBySystem,
                K::Cancelled,
                K::NotFound,
                K::InUse,
                K::Insecure,
                K::Unsupported,
                K::Other,
            ] {
                let (t, b) = media_error_keys(s, k);
                assert_ne!(crate::i18n::tr(t), t, "missing i18n key {t}");
                assert_ne!(crate::i18n::tr(b), b, "missing i18n key {b}");
            }
        }
    }

    #[test]
    fn engine_error_sources() {
        use EngineErrorSource as E;
        assert_eq!(
            engine_error_source("microphone: NotAllowedError"),
            E::Microphone
        );
        assert_eq!(
            engine_error_source("soundboard clip too large"),
            E::Soundboard
        );
        assert_eq!(
            engine_error_source("soundboard clip: EncodingError"),
            E::Soundboard
        );
        assert_eq!(engine_error_source("devices: x"), E::Devices);
        assert_eq!(engine_error_source("voice connection: x"), E::Connection);
        assert_eq!(engine_error_source("remote audio: x"), E::RemoteAudio);
        assert_eq!(
            engine_error_source("this browser cannot choose the output device"),
            E::OutputDevice
        );
        assert_eq!(
            engine_error_source("NotAllowedError: Permission denied"),
            E::Unattributed
        );
    }

    #[test]
    fn soundboard_search() {
        let items = [
            ("Airhorn", "📯"),
            ("sad trombone", "🎺"),
            ("Drum roll", ""),
            ("horn of plenty", ""),
        ];
        let f = |q| filter_sounds(q, items.iter().map(|(a, b)| (*a, *b)));
        assert_eq!(f(""), vec![0, 1, 2, 3]);
        assert_eq!(f("horn"), vec![3, 0]);
        assert_eq!(f("TROM"), vec![1]);
        assert_eq!(f("roll"), vec![2]);
        assert_eq!(f("🎺"), vec![1]);
        assert!(f("xyz").is_empty());
    }

    #[test]
    fn chimes_are_valid_wavs() {
        for c in [Chime::Join, Chime::Leave] {
            let w = chime_wav(c);
            assert_eq!(&w[0..4], b"RIFF");
            assert_eq!(&w[8..12], b"WAVE");
            let riff_len = u32::from_le_bytes([w[4], w[5], w[6], w[7]]) as usize;
            assert_eq!(riff_len + 8, w.len());
            let data_len = u32::from_le_bytes([w[40], w[41], w[42], w[43]]) as usize;
            assert_eq!(data_len + 44, w.len());
            // 0.25 s at 48 kHz, 2 bytes per sample
            assert_eq!(data_len, 2 * (4320 + 7680));
            let peak = w[44..]
                .chunks(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
                .max()
                .unwrap();
            assert!(peak > 3000 && peak < i16::MAX as u16, "{peak}");
        }
        assert_ne!(chime_wav(Chime::Join), chime_wav(Chime::Leave));
    }
}
