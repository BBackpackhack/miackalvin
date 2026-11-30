//! Pluggable audio I/O. The engine pulls one 20 ms, 48 kHz mono frame from an
//! [`AudioSource`] and pushes one mixed frame to an [`AudioSink`] per tick.
//! Backends: [`MemoryAudio`] (tests, bots) and `CpalAudio` (real devices,
//! feature `cpal`).

use miackalvin_voice_api::{DeviceInfo, DeviceKind, FRAME_SAMPLES, SAMPLE_RATE};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("no such audio device: {0}")]
    NoDevice(String),
    #[error("unsupported device configuration: {0}")]
    Unsupported(String),
    #[error("audio backend error: {0}")]
    Backend(String),
}

/// Microphone (or any capture source).
pub trait AudioSource: Send {
    /// Fill `out` (exactly [`FRAME_SAMPLES`] samples, mono, 48 kHz, ±1.0).
    /// Returns `false` if no audio was available (the frame is then silence).
    fn read_frame(&mut self, out: &mut [f32]) -> bool;
}

/// Speaker (or any playback sink).
pub trait AudioSink: Send {
    /// Play one mono 48 kHz frame of [`FRAME_SAMPLES`] samples.
    fn write_frame(&mut self, frame: &[f32]);
}

/// Opens sources and sinks.
pub trait AudioBackend: Send + Sync {
    /// `None` = default device.
    fn open_input(&self, device: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError>;
    fn open_output(&self, device: Option<&str>) -> Result<Box<dyn AudioSink>, AudioError>;
    fn devices(&self) -> Vec<DeviceInfo>;
}

/// Something that synthesises input audio frames (tests, bots).
pub type Generator = Box<dyn FnMut(&mut [f32]) + Send>;

/// A sine tone generator (`amplitude` in 0..1).
pub fn tone(freq_hz: f32, amplitude: f32) -> Generator {
    let mut phase = 0.0f32;
    let step = 2.0 * std::f32::consts::PI * freq_hz / SAMPLE_RATE as f32;
    Box::new(move |out: &mut [f32]| {
        for s in out.iter_mut() {
            *s = amplitude * phase.sin();
            phase += step;
            if phase > 2.0 * std::f32::consts::PI {
                phase -= 2.0 * std::f32::consts::PI;
            }
        }
    })
}

#[derive(Default)]
struct MemoryState {
    generator: Option<Generator>,
    input: VecDeque<f32>,
    output: Vec<f32>,
    frames_written: u64,
    /// Keep at most this many output samples (oldest dropped).
    output_cap: usize,
}

/// In-memory audio backend. Clone the handle to control input and inspect
/// output from tests.
#[derive(Clone)]
pub struct MemoryAudio {
    state: Arc<Mutex<MemoryState>>,
}

impl Default for MemoryAudio {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryAudio {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(MemoryState {
                output_cap: SAMPLE_RATE as usize * 30,
                ..Default::default()
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, MemoryState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Generate input continuously (replaces queued samples).
    pub fn set_generator(&self, g: Option<Generator>) {
        let mut s = self.lock();
        s.generator = g;
        s.input.clear();
    }

    /// Queue raw input samples (used when no generator is set).
    pub fn push_input(&self, samples: &[f32]) {
        self.lock().input.extend(samples.iter().copied());
    }

    /// Take everything played so far.
    pub fn take_output(&self) -> Vec<f32> {
        std::mem::take(&mut self.lock().output)
    }

    /// Number of frames the engine has written to the sink.
    pub fn frames_written(&self) -> u64 {
        self.lock().frames_written
    }
}

struct MemorySource(MemoryAudio);
struct MemorySink(MemoryAudio);

impl AudioSource for MemorySource {
    fn read_frame(&mut self, out: &mut [f32]) -> bool {
        let mut s = self.0.lock();
        if let Some(g) = s.generator.as_mut() {
            g(out);
            return true;
        }
        if s.input.len() >= out.len() {
            for o in out.iter_mut() {
                *o = s.input.pop_front().unwrap_or(0.0);
            }
            return true;
        }
        out.fill(0.0);
        false
    }
}

impl AudioSink for MemorySink {
    fn write_frame(&mut self, frame: &[f32]) {
        let mut s = self.0.lock();
        s.output.extend_from_slice(frame);
        s.frames_written += 1;
        let cap = s.output_cap;
        if s.output.len() > cap {
            let excess = s.output.len() - cap;
            s.output.drain(..excess);
        }
    }
}

impl AudioBackend for MemoryAudio {
    fn open_input(&self, _device: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        Ok(Box::new(MemorySource(self.clone())))
    }

    fn open_output(&self, _device: Option<&str>) -> Result<Box<dyn AudioSink>, AudioError> {
        Ok(Box::new(MemorySink(self.clone())))
    }

    fn devices(&self) -> Vec<DeviceInfo> {
        vec![
            DeviceInfo {
                id: "memory-in".into(),
                label: "In-memory input".into(),
                kind: DeviceKind::AudioInput,
                is_default: true,
            },
            DeviceInfo {
                id: "memory-out".into(),
                label: "In-memory output".into(),
                kind: DeviceKind::AudioOutput,
                is_default: true,
            },
        ]
    }
}

/// No audio at all (headless bots that only listen to signalling).
pub struct NullAudio;

impl AudioBackend for NullAudio {
    fn open_input(&self, _device: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        struct S;
        impl AudioSource for S {
            fn read_frame(&mut self, out: &mut [f32]) -> bool {
                out.fill(0.0);
                false
            }
        }
        Ok(Box::new(S))
    }

    fn open_output(&self, _device: Option<&str>) -> Result<Box<dyn AudioSink>, AudioError> {
        struct S;
        impl AudioSink for S {
            fn write_frame(&mut self, _frame: &[f32]) {}
        }
        Ok(Box::new(S))
    }

    fn devices(&self) -> Vec<DeviceInfo> {
        vec![]
    }
}

/// Streaming linear resampler (mono). Good enough for voice and device rate
/// adaptation; not for music mastering.
#[derive(Clone, Debug)]
pub struct Resampler {
    ratio: f64,
    pos: f64,
    last: f32,
}

impl Resampler {
    pub fn new(from_hz: u32, to_hz: u32) -> Self {
        Self {
            ratio: f64::from(from_hz.max(1)) / f64::from(to_hz.max(1)),
            pos: 0.0,
            last: 0.0,
        }
    }

    pub fn is_identity(&self) -> bool {
        (self.ratio - 1.0).abs() < f64::EPSILON
    }

    /// Resample `input`, appending to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.is_identity() {
            out.extend_from_slice(input);
            return;
        }
        // `pos` indexes into [last, input...] where index 0 = last.
        let len = input.len() as f64;
        while self.pos < len {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            let a = if i == 0 { self.last } else { input[i - 1] };
            let b = input[i.min(input.len() - 1)];
            out.push(a + (b - a) * frac);
            self.pos += self.ratio;
        }
        self.pos -= len;
        if let Some(l) = input.last() {
            self.last = *l;
        }
    }
}

/// Resample a whole clip to 48 kHz.
pub fn resample_to_48k(input: &[f32], from_hz: u32) -> Vec<f32> {
    let mut r = Resampler::new(from_hz, SAMPLE_RATE);
    let mut out =
        Vec::with_capacity(input.len() * SAMPLE_RATE as usize / from_hz.max(1) as usize + 1);
    r.process(input, &mut out);
    out
}

/// Average interleaved channels down to mono.
pub fn downmix(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks(channels)
        .map(|c| c.iter().sum::<f32>() / c.len() as f32)
        .collect()
}

/// Mix `src * gain` into `dst`.
pub fn mix_into(dst: &mut [f32], src: &[f32], gain: f32) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += s * gain;
    }
}

/// Soft clip to ±1.0.
pub fn clip(frame: &mut [f32]) {
    for s in frame.iter_mut() {
        *s = s.clamp(-1.0, 1.0);
    }
}

/// Convenience: a zeroed frame buffer.
pub fn frame() -> Vec<f32> {
    vec![0.0; FRAME_SAMPLES]
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_voice_api::vad::rms_db;

    #[test]
    fn memory_backend_roundtrip() {
        let m = MemoryAudio::new();
        let mut src = m.open_input(None).unwrap();
        let mut sink = m.open_output(None).unwrap();
        let mut f = frame();
        assert!(!src.read_frame(&mut f));
        m.push_input(&vec![0.5; FRAME_SAMPLES]);
        assert!(src.read_frame(&mut f));
        assert_eq!(f[10], 0.5);
        m.set_generator(Some(tone(440.0, 0.5)));
        assert!(src.read_frame(&mut f));
        assert!((rms_db(&f) + 9.0).abs() < 0.5);
        sink.write_frame(&f);
        assert_eq!(m.frames_written(), 1);
        assert_eq!(m.take_output().len(), FRAME_SAMPLES);
        assert!(m.take_output().is_empty());
        assert_eq!(m.devices().len(), 2);
    }

    #[test]
    fn resampling() {
        let input: Vec<f32> = (0..441).map(|i| (i as f32 / 441.0)).collect();
        let out = resample_to_48k(&input, 44_100);
        assert!((out.len() as i64 - 480).abs() <= 1, "{}", out.len());
        // streaming equals one-shot (roughly)
        let mut r = Resampler::new(24_000, 48_000);
        let mut out = vec![];
        r.process(&[0.0, 1.0], &mut out);
        r.process(&[1.0, 1.0], &mut out);
        assert_eq!(out.len(), 8);
        assert!(Resampler::new(48_000, 48_000).is_identity());
    }

    #[test]
    fn mixing_helpers() {
        assert_eq!(downmix(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        let mut d = vec![0.5, 0.5];
        mix_into(&mut d, &[1.0, -1.0], 1.0);
        clip(&mut d);
        assert_eq!(d, vec![1.0, -0.5]);
    }
}
