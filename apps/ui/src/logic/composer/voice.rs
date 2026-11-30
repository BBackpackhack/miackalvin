//! Voice messages: waveform sampling, display bars, recorder format choice.

/// Samples stored on the attachment (`AttachmentRef.waveform`).
pub const WAVEFORM_SAMPLES: usize = 256;
/// Recordings shorter than this are discarded (accidental taps).
pub const MIN_SECS: f64 = 0.6;
/// Client-side cap (the server allows 20 minutes).
pub const MAX_SECS: f64 = 10.0 * 60.0;

/// Reduce live level readings (0.0–1.0 RMS) to `n` bytes (0–255): peak per
/// bucket, normalised to the loudest bucket with a sqrt curve so quiet
/// speech is still visible.
pub fn downsample(levels: &[f32], n: usize) -> Vec<u8> {
    if n == 0 {
        return vec![];
    }
    if levels.is_empty() {
        return vec![0; n];
    }
    let mut buckets = vec![0f32; n];
    for (i, b) in buckets.iter_mut().enumerate() {
        let from = i * levels.len() / n;
        let to = ((i + 1) * levels.len() / n).max(from + 1).min(levels.len());
        *b = levels[from.min(levels.len() - 1)..to]
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .fold(0f32, f32::max)
            .max(0.0);
    }
    let peak = buckets.iter().copied().fold(0f32, f32::max);
    if peak <= f32::EPSILON {
        return vec![0; n];
    }
    buckets
        .into_iter()
        .map(|b| ((b / peak).sqrt() * 255.0).round().clamp(0.0, 255.0) as u8)
        .collect()
}

/// Resample a stored waveform to `n` display bars (average per bar).
pub fn bars(waveform: &[u8], n: usize) -> Vec<u8> {
    if waveform.is_empty() || n == 0 {
        return vec![0; n];
    }
    (0..n)
        .map(|i| {
            let from = i * waveform.len() / n;
            let to = ((i + 1) * waveform.len() / n)
                .max(from + 1)
                .min(waveform.len());
            let slice = &waveform[from.min(waveform.len() - 1)..to];
            (slice.iter().map(|v| *v as u32).sum::<u32>() / slice.len() as u32) as u8
        })
        .collect()
}

/// `m:ss` duration label.
pub fn fmt_duration(secs: f64) -> String {
    let s = if secs.is_finite() {
        secs.max(0.0).floor() as u64
    } else {
        0
    };
    format!("{}:{:02}", s / 60, s % 60)
}

/// Fraction (0–1) of a click at `x` within a bar of `width`.
pub fn seek_fraction(x: f64, width: f64) -> f64 {
    if width <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    (x / width).clamp(0.0, 1.0)
}

/// Recorder formats in order of preference: (MIME type, file extension).
pub const RECORDER_FORMATS: &[(&str, &str)] = &[
    ("audio/ogg;codecs=opus", "ogg"),
    ("audio/webm;codecs=opus", "webm"),
    ("audio/webm", "webm"),
];

/// First recorder format the browser supports.
pub fn pick_format(supported: impl Fn(&str) -> bool) -> Option<(&'static str, &'static str)> {
    RECORDER_FORMATS.iter().copied().find(|(m, _)| supported(m))
}

/// Next playback rate in the 1× → 1.5× → 2× cycle.
pub fn next_rate(rate: f64) -> f64 {
    if rate < 1.25 {
        1.5
    } else if rate < 1.75 {
        2.0
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsample_shape() {
        let levels: Vec<f32> = (0..1000).map(|i| (i % 100) as f32 / 400.0).collect();
        let w = downsample(&levels, WAVEFORM_SAMPLES);
        assert_eq!(w.len(), WAVEFORM_SAMPLES);
        assert_eq!(*w.iter().max().unwrap(), 255, "normalised to the peak");
        assert_eq!(downsample(&[], 4), vec![0; 4]);
        assert_eq!(downsample(&[0.0; 10], 4), vec![0; 4]);
        // Fewer readings than samples: stretched, no panic.
        let w = downsample(&[0.1, 0.5], 8);
        assert_eq!(w.len(), 8);
        assert_eq!(w[7], 255);
        assert!(w[0] < w[7]);
        assert_eq!(downsample(&[f32::NAN, 0.5], 2), vec![0, 255]);
        assert!(downsample(&[1.0], 0).is_empty());
    }

    #[test]
    fn display_bars() {
        let w: Vec<u8> = (0..=255).collect();
        let b = bars(&w, 4);
        assert_eq!(b.len(), 4);
        assert!(b[0] < b[3]);
        assert_eq!(bars(&[], 3), vec![0, 0, 0]);
        assert_eq!(bars(&[10, 20], 4).len(), 4);
    }

    #[test]
    fn formatting_and_seek() {
        assert_eq!(fmt_duration(0.0), "0:00");
        assert_eq!(fmt_duration(65.9), "1:05");
        assert_eq!(fmt_duration(f64::INFINITY), "0:00");
        assert_eq!(fmt_duration(-3.0), "0:00");
        assert_eq!(seek_fraction(50.0, 200.0), 0.25);
        assert_eq!(seek_fraction(-5.0, 200.0), 0.0);
        assert_eq!(seek_fraction(500.0, 200.0), 1.0);
        assert_eq!(seek_fraction(5.0, 0.0), 0.0);
    }

    #[test]
    fn formats_and_rates() {
        assert_eq!(
            pick_format(|m| m.starts_with("audio/webm")),
            Some(("audio/webm;codecs=opus", "webm"))
        );
        assert_eq!(pick_format(|_| true).map(|f| f.1), Some("ogg"));
        assert_eq!(pick_format(|_| false), None);
        assert_eq!(next_rate(1.0), 1.5);
        assert_eq!(next_rate(1.5), 2.0);
        assert_eq!(next_rate(2.0), 1.0);
    }
}
