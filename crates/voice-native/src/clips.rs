//! Soundboard clip decoding to 48 kHz mono f32. Ogg/Opus is demuxed with
//! `ogg` and decoded with libopus; everything else (WAV, MP3, FLAC,
//! Ogg/Vorbis) goes through symphonia.

use crate::audio::{downmix, resample_to_48k};
use miackalvin_voice_api::SAMPLE_RATE;

/// Refuse clips larger than this (bytes).
pub const MAX_CLIP_BYTES: usize = 8 * 1024 * 1024;
/// Truncate decoded clips to this many seconds.
pub const MAX_CLIP_SECS: usize = 30;
const MAX_SAMPLES: usize = SAMPLE_RATE as usize * MAX_CLIP_SECS;
/// Sample rates accepted from a clip's header.
const MIN_RATE: u32 = 8_000;
const MAX_RATE: u32 = 192_000;

#[derive(Debug, thiserror::Error)]
pub enum ClipError {
    #[error("clip too large")]
    TooLarge,
    #[error("unsupported or corrupt audio: {0}")]
    Decode(String),
}

/// Decode a clip to 48 kHz mono samples.
pub fn decode(bytes: &[u8]) -> Result<Vec<f32>, ClipError> {
    if bytes.len() > MAX_CLIP_BYTES {
        return Err(ClipError::TooLarge);
    }
    if is_ogg_opus(bytes) {
        return decode_ogg_opus(bytes);
    }
    decode_symphonia(bytes)
}

fn is_ogg_opus(bytes: &[u8]) -> bool {
    bytes.starts_with(b"OggS") && bytes.windows(8).take(512).any(|w| w == b"OpusHead")
}

fn decode_ogg_opus(bytes: &[u8]) -> Result<Vec<f32>, ClipError> {
    let err = |e: &dyn std::fmt::Display| ClipError::Decode(e.to_string());
    let mut reader = ogg::reading::PacketReader::new(std::io::Cursor::new(bytes));
    let head = reader
        .read_packet()
        .map_err(|e| err(&e))?
        .ok_or_else(|| ClipError::Decode("empty ogg stream".into()))?;
    if head.data.len() < 19 || &head.data[..8] != b"OpusHead" {
        return Err(ClipError::Decode("missing OpusHead".into()));
    }
    let channels = head.data[9].clamp(1, 2) as usize;
    let pre_skip = u16::from_le_bytes([head.data[10], head.data[11]]) as usize;
    let mut decoder = opus::Decoder::new(
        SAMPLE_RATE,
        if channels == 2 {
            opus::Channels::Stereo
        } else {
            opus::Channels::Mono
        },
    )
    .map_err(|e| err(&e))?;
    let mut out = Vec::new();
    let mut buf = vec![0f32; 5760 * channels];
    let mut index = 0usize;
    while let Some(packet) = reader.read_packet().map_err(|e| err(&e))? {
        index += 1;
        if index == 1 && packet.data.starts_with(b"OpusTags") {
            continue;
        }
        let n = decoder
            .decode_float(&packet.data, &mut buf, false)
            .map_err(|e| err(&e))?;
        out.extend(downmix(&buf[..n * channels], channels));
        if out.len() > MAX_SAMPLES + pre_skip {
            break;
        }
    }
    let start = pre_skip.min(out.len());
    let mut out = out.split_off(start);
    out.truncate(MAX_SAMPLES);
    Ok(out)
}

fn decode_symphonia(bytes: &[u8]) -> Result<Vec<f32>, ClipError> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let err = |e: Error| ClipError::Decode(e.to_string());
    let mss = MediaSourceStream::new(
        Box::new(std::io::Cursor::new(bytes.to_vec())),
        Default::default(),
    );
    let probed = symphonia::default::get_probe()
        .format(
            &Hint::new(),
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(err)?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| ClipError::Decode("no audio track".into()))?;
    let track_id = track.id;
    let rate = track.codec_params.sample_rate.unwrap_or(SAMPLE_RATE);
    // The decode budget below scales with the declared rate, so a header
    // claiming billions of Hz would let a tiny, highly compressible file
    // decode to gigabytes.
    if !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return Err(ClipError::Decode(format!("unsupported sample rate {rate}")));
    }
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(err)?;
    let mut mono = Vec::new();
    let max_native = MAX_SAMPLES * rate as usize / SAMPLE_RATE as usize + 1;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(err(e)),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(err(e)),
        };
        let spec = *decoded.spec();
        let mut sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sb.copy_interleaved_ref(decoded);
        mono.extend(downmix(sb.samples(), spec.channels.count()));
        if mono.len() > max_native {
            break;
        }
    }
    let mut out = resample_to_48k(&mono, rate);
    out.truncate(MAX_SAMPLES);
    Ok(out)
}

/// A clip being played.
pub struct Playing {
    samples: Vec<f32>,
    pos: usize,
    gain: f32,
}

impl Playing {
    pub fn new(samples: Vec<f32>, gain: f32) -> Self {
        Self {
            samples,
            pos: 0,
            gain,
        }
    }

    /// Mix the next `out.len()` samples into `out`; returns false when finished.
    pub fn mix(&mut self, out: &mut [f32], master: f32) -> bool {
        let end = (self.pos + out.len()).min(self.samples.len());
        for (o, s) in out.iter_mut().zip(&self.samples[self.pos..end]) {
            *o += s * self.gain * master;
        }
        self.pos = end;
        self.pos < self.samples.len()
    }
}

/// Encode PCM as a minimal 16-bit mono WAV (tests, recordings).
pub fn encode_wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&1u16.to_le_bytes()); // mono
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let i = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        v.extend_from_slice(&i.to_le_bytes());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_voice_api::vad::rms_db;

    #[test]
    fn wav_decode_and_resample() {
        let tone: Vec<f32> = (0..24_000)
            .map(|i| 0.5 * (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 24_000.0).sin())
            .collect();
        let wav = encode_wav(&tone, 24_000);
        let pcm = decode(&wav).unwrap();
        // 1 s at 24 kHz → ~1 s at 48 kHz
        assert!((pcm.len() as i64 - 48_000).abs() < 10, "{}", pcm.len());
        // Audit 2026-12 (VOICE-01): absurd header rates are refused rather
        // than scaling the decode budget.
        for rate in [1, 1_000_000_000] {
            assert!(matches!(
                decode(&encode_wav(&tone[..100], rate)),
                Err(ClipError::Decode(_))
            ));
        }
        assert!((rms_db(&pcm) + 9.0).abs() < 1.0, "{}", rms_db(&pcm));
    }

    #[test]
    fn ogg_opus_decode() {
        // Build a tiny Ogg/Opus file: OpusHead, OpusTags, 25 x 20 ms packets.
        let mut enc =
            opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Audio).unwrap();
        let mut file = Vec::new();
        {
            let mut w = ogg::writing::PacketWriter::new(&mut file);
            let mut head = b"OpusHead".to_vec();
            head.extend_from_slice(&[1, 1]);
            head.extend_from_slice(&312u16.to_le_bytes());
            head.extend_from_slice(&48_000u32.to_le_bytes());
            head.extend_from_slice(&[0, 0, 0]);
            w.write_packet(head, 1, ogg::writing::PacketWriteEndInfo::EndPage, 0)
                .unwrap();
            let mut tags = b"OpusTags".to_vec();
            tags.extend_from_slice(&[0; 8]);
            w.write_packet(tags, 1, ogg::writing::PacketWriteEndInfo::EndPage, 0)
                .unwrap();
            let mut phase = 0f32;
            for i in 0..25u64 {
                let frame: Vec<f32> = (0..960)
                    .map(|_| {
                        phase += 2.0 * std::f32::consts::PI * 440.0 / 48_000.0;
                        0.5 * phase.sin()
                    })
                    .collect();
                let pkt = enc.encode_vec_float(&frame, 4000).unwrap();
                let end = if i == 24 {
                    ogg::writing::PacketWriteEndInfo::EndStream
                } else {
                    ogg::writing::PacketWriteEndInfo::NormalPacket
                };
                w.write_packet(pkt, 1, end, (i + 1) * 960).unwrap();
            }
        }
        let pcm = decode(&file).unwrap();
        assert_eq!(pcm.len(), 25 * 960 - 312);
        assert!(rms_db(&pcm[4000..]) > -15.0);
    }

    #[test]
    fn rejects_garbage_and_huge() {
        assert!(decode(b"definitely not audio").is_err());
        assert!(matches!(
            decode(&vec![0u8; MAX_CLIP_BYTES + 1]),
            Err(ClipError::TooLarge)
        ));
    }

    #[test]
    fn playing_mixes_and_finishes() {
        let mut p = Playing::new(vec![1.0; 1000], 0.5);
        let mut out = vec![0.0; 960];
        assert!(p.mix(&mut out, 1.0));
        assert_eq!(out[0], 0.5);
        let mut out = vec![0.0; 960];
        assert!(!p.mix(&mut out, 2.0));
        assert_eq!(out[39], 1.0);
        assert_eq!(out[40], 0.0);
    }
}
