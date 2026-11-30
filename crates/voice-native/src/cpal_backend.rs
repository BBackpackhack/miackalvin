//! Real audio devices through `cpal`.
//!
//! cpal streams are not `Send` on every platform, so each opened device gets
//! a small thread that owns the stream; audio crosses over through a
//! mutex-protected ring buffer. Device audio is converted to/from 48 kHz mono
//! (channel down/up-mix + linear resampling).

use crate::audio::{AudioBackend, AudioError, AudioSink, AudioSource, Resampler, downmix};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use miackalvin_voice_api::{DeviceInfo, DeviceKind, FRAME_SAMPLES, SAMPLE_RATE};
use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Max buffered samples per direction (~200 ms) before dropping old audio.
const RING_CAP: usize = SAMPLE_RATE as usize / 5;

type Ring = Arc<Mutex<VecDeque<f32>>>;

#[derive(Default)]
pub struct CpalAudio;

impl CpalAudio {
    pub fn new() -> Self {
        Self
    }
}

fn backend_err(e: impl std::fmt::Display) -> AudioError {
    AudioError::Backend(e.to_string())
}

fn device_label(d: &cpal::Device) -> String {
    d.description()
        .map(|desc| desc.name().to_string())
        .unwrap_or_else(|_| "Unknown device".into())
}

fn device_id(d: &cpal::Device) -> Option<String> {
    d.id().ok().map(|id| id.to_string())
}

fn find_device(input: bool, wanted: Option<&str>) -> Result<cpal::Device, AudioError> {
    let host = cpal::default_host();
    let Some(wanted) = wanted else {
        let d = if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        };
        return d.ok_or_else(|| AudioError::NoDevice("default".into()));
    };
    if let Ok(id) = wanted.parse::<cpal::DeviceId>() {
        if let Some(d) = host.device_by_id(&id) {
            return Ok(d);
        }
    }
    let mut devices = if input {
        host.input_devices()
            .map_err(backend_err)?
            .collect::<Vec<_>>()
    } else {
        host.output_devices()
            .map_err(backend_err)?
            .collect::<Vec<_>>()
    };
    let idx = devices
        .iter()
        .position(|d| device_id(d).as_deref() == Some(wanted) || device_label(d) == wanted)
        .ok_or_else(|| AudioError::NoDevice(wanted.into()))?;
    Ok(devices.swap_remove(idx))
}

fn push_ring(ring: &Ring, samples: &[f32]) {
    let mut r = ring.lock().unwrap_or_else(|e| e.into_inner());
    r.extend(samples.iter().copied());
    if r.len() > RING_CAP {
        let excess = r.len() - RING_CAP;
        r.drain(..excess);
    }
}

fn build_input<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    ring: Ring,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let mut resampler = Resampler::new(config.sample_rate, SAMPLE_RATE);
    let mut mono_buf = Vec::new();
    let mut out = Vec::new();
    device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _| {
                mono_buf.clear();
                let floats: Vec<f32> = data.iter().map(|s| s.to_sample::<f32>()).collect();
                mono_buf.extend(downmix(&floats, channels));
                out.clear();
                resampler.process(&mono_buf, &mut out);
                push_ring(&ring, &out);
            },
            |e| tracing::warn!(%e, "audio input stream error"),
            Some(Duration::from_secs(5)),
        )
        .map_err(backend_err)
}

fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    ring: Ring,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    let rate = config.sample_rate;
    let mut resampler = Resampler::new(SAMPLE_RATE, rate);
    let mut pending: VecDeque<f32> = VecDeque::new();
    let mut tmp_in = Vec::new();
    let mut tmp_out = Vec::new();
    device
        .build_output_stream::<T, _, _>(
            config,
            move |data: &mut [T], _| {
                let frames = data.len() / channels;
                // Pull enough 48 kHz audio to produce `frames` device samples.
                while pending.len() < frames {
                    let need = ((frames - pending.len()) as u64 * u64::from(SAMPLE_RATE)
                        / u64::from(rate.max(1))) as usize
                        + 1;
                    tmp_in.clear();
                    {
                        let mut r = ring.lock().unwrap_or_else(|e| e.into_inner());
                        let n = need.min(r.len());
                        tmp_in.extend(r.drain(..n));
                    }
                    if tmp_in.is_empty() {
                        break;
                    }
                    tmp_out.clear();
                    resampler.process(&tmp_in, &mut tmp_out);
                    pending.extend(tmp_out.iter().copied());
                }
                for frame in data.chunks_mut(channels) {
                    let v = pending.pop_front().unwrap_or(0.0);
                    for s in frame.iter_mut() {
                        *s = T::from_sample(v);
                    }
                }
            },
            |e| tracing::warn!(%e, "audio output stream error"),
            Some(Duration::from_secs(5)),
        )
        .map_err(backend_err)
}

/// Spawn a thread that owns a stream until the returned sender is dropped.
fn spawn_stream(
    input: bool,
    device: Option<String>,
    ring: Ring,
) -> Result<mpsc::Sender<()>, AudioError> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), AudioError>>();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    std::thread::Builder::new()
        .name(if input { "audio-in" } else { "audio-out" }.into())
        .spawn(move || {
            let res = (|| -> Result<cpal::Stream, AudioError> {
                let dev = find_device(input, device.as_deref())?;
                let supported = if input {
                    dev.default_input_config()
                } else {
                    dev.default_output_config()
                }
                .map_err(|e| AudioError::Unsupported(e.to_string()))?;
                let format = supported.sample_format();
                let config = supported.config();
                macro_rules! build {
                    ($t:ty) => {
                        if input {
                            build_input::<$t>(&dev, config, ring.clone())
                        } else {
                            build_output::<$t>(&dev, config, ring.clone())
                        }
                    };
                }
                let stream = match format {
                    SampleFormat::F32 => build!(f32),
                    SampleFormat::I16 => build!(i16),
                    SampleFormat::U16 => build!(u16),
                    SampleFormat::I32 => build!(i32),
                    SampleFormat::I8 => build!(i8),
                    SampleFormat::U8 => build!(u8),
                    SampleFormat::F64 => build!(f64),
                    other => Err(AudioError::Unsupported(format!("sample format {other}"))),
                }?;
                stream.play().map_err(backend_err)?;
                Ok(stream)
            })();
            match res {
                Ok(stream) => {
                    let _ = ready_tx.send(Ok(()));
                    // Block until the source/sink is dropped.
                    let _ = stop_rx.recv();
                    drop(stream);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
        })
        .map_err(backend_err)?;
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| AudioError::Backend("audio device did not start".into()))??;
    Ok(stop_tx)
}

struct CpalSource {
    ring: Ring,
    _stop: mpsc::Sender<()>,
}

impl AudioSource for CpalSource {
    fn read_frame(&mut self, out: &mut [f32]) -> bool {
        let mut r = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        if r.len() < out.len() {
            out.fill(0.0);
            return false;
        }
        let n = out.len();
        for (o, s) in out.iter_mut().zip(r.drain(..n)) {
            *o = s;
        }
        true
    }
}

struct CpalSink {
    ring: Ring,
    _stop: mpsc::Sender<()>,
}

impl AudioSink for CpalSink {
    fn write_frame(&mut self, frame: &[f32]) {
        push_ring(&self.ring, frame);
    }
}

impl AudioBackend for CpalAudio {
    fn open_input(&self, device: Option<&str>) -> Result<Box<dyn AudioSource>, AudioError> {
        let ring: Ring = Arc::new(Mutex::new(VecDeque::with_capacity(FRAME_SAMPLES * 4)));
        let stop = spawn_stream(true, device.map(str::to_string), ring.clone())?;
        Ok(Box::new(CpalSource { ring, _stop: stop }))
    }

    fn open_output(&self, device: Option<&str>) -> Result<Box<dyn AudioSink>, AudioError> {
        let ring: Ring = Arc::new(Mutex::new(VecDeque::with_capacity(FRAME_SAMPLES * 4)));
        let stop = spawn_stream(false, device.map(str::to_string), ring.clone())?;
        Ok(Box::new(CpalSink { ring, _stop: stop }))
    }

    fn devices(&self) -> Vec<DeviceInfo> {
        let host = cpal::default_host();
        let default_in = host.default_input_device().and_then(|d| device_id(&d));
        let default_out = host.default_output_device().and_then(|d| device_id(&d));
        let mut out = vec![];
        if let Ok(devs) = host.input_devices() {
            for d in devs {
                let Some(id) = device_id(&d) else { continue };
                out.push(DeviceInfo {
                    is_default: default_in.as_deref() == Some(id.as_str()),
                    label: device_label(&d),
                    id,
                    kind: DeviceKind::AudioInput,
                });
            }
        }
        if let Ok(devs) = host.output_devices() {
            for d in devs {
                let Some(id) = device_id(&d) else { continue };
                out.push(DeviceInfo {
                    is_default: default_out.as_deref() == Some(id.as_str()),
                    label: device_label(&d),
                    id,
                    kind: DeviceKind::AudioOutput,
                });
            }
        }
        out
    }
}
