//! Stand-alone microphone test ("Let's check" in Voice & Video settings):
//! reads the input device through the same processing as a call (optional
//! noise suppression), reports the level, and can play the mic back to the
//! output so users hear themselves. Runs on its own thread; stops on drop.

use crate::audio::{AudioBackend, AudioError};
use crate::worker::Denoiser;
use miackalvin_voice_api::FRAME_SAMPLES;
use miackalvin_voice_api::vad::rms_db;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Options for [`MicTest::start`].
#[derive(Clone, Debug, Default)]
pub struct MicTestOptions {
    /// `None` = default device.
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Play the processed microphone back to the output.
    pub loopback: bool,
    pub noise_suppression: bool,
    /// Loopback gain (0..=2).
    pub output_volume: f32,
}

/// A running microphone test. Dropping it stops the test.
pub struct MicTest {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

/// Report a level every this many 20 ms frames (~60 ms).
const REPORT_EVERY: u32 = 3;

impl MicTest {
    /// Open the devices and start; `on_level` receives dBFS levels.
    pub fn start(
        backend: Arc<dyn AudioBackend>,
        opts: MicTestOptions,
        mut on_level: impl FnMut(f32) + Send + 'static,
    ) -> Result<Self, AudioError> {
        let mut input = backend.open_input(opts.input_device.as_deref())?;
        let mut output = if opts.loopback {
            Some(backend.open_output(opts.output_device.as_deref())?)
        } else {
            None
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let gain = opts.output_volume.clamp(0.0, 2.0);
        let handle = std::thread::Builder::new()
            .name("mic-test".into())
            .spawn(move || {
                let mut denoise = opts.noise_suppression.then(Denoiser::new);
                let mut frame = vec![0.0f32; FRAME_SAMPLES];
                let mut next = Instant::now();
                let mut n: u32 = 0;
                let mut peak = f32::NEG_INFINITY;
                while !stop_t.load(Ordering::Relaxed) {
                    if !input.read_frame(&mut frame) {
                        frame.fill(0.0);
                    }
                    if let Some(d) = denoise.as_mut() {
                        d.process(&mut frame);
                    }
                    peak = peak.max(rms_db(&frame));
                    n += 1;
                    if n.is_multiple_of(REPORT_EVERY) {
                        on_level(if peak.is_finite() {
                            peak.max(-100.0)
                        } else {
                            -100.0
                        });
                        peak = f32::NEG_INFINITY;
                    }
                    if let Some(out) = output.as_mut() {
                        if gain != 1.0 {
                            frame.iter_mut().for_each(|s| *s *= gain);
                        }
                        out.write_frame(&frame);
                    }
                    // Pace at real time even if the source doesn't block.
                    next += Duration::from_millis(20);
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else if now - next > Duration::from_millis(200) {
                        next = now;
                    }
                }
            })
            .map_err(|e| AudioError::Backend(format!("mic test thread: {e}")))?;
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for MicTest {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{MemoryAudio, tone};
    use std::sync::Mutex;

    #[test]
    fn reports_levels_and_loops_back() {
        let mem = MemoryAudio::new();
        mem.set_generator(Some(tone(440.0, 0.5)));
        let levels = Arc::new(Mutex::new(Vec::new()));
        let l = levels.clone();
        let t = MicTest::start(
            Arc::new(mem.clone()),
            MicTestOptions {
                loopback: true,
                output_volume: 1.0,
                ..Default::default()
            },
            move |db| l.lock().unwrap().push(db),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(400));
        t.stop();
        let levels = levels.lock().unwrap();
        assert!(levels.len() >= 3, "levels reported: {}", levels.len());
        assert!(
            levels.iter().all(|d| (*d + 9.0).abs() < 1.0),
            "tone at 0.5 ≈ -9 dBFS: {levels:?}"
        );
        assert!(mem.frames_written() > 0, "loopback wrote to the output");
    }

    #[test]
    fn no_output_without_loopback() {
        let mem = MemoryAudio::new();
        mem.set_generator(Some(tone(440.0, 0.5)));
        let t = MicTest::start(Arc::new(mem.clone()), MicTestOptions::default(), |_| {}).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        drop(t);
        assert_eq!(mem.frames_written(), 0);
    }
}
