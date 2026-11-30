//! Content processing for uploads and fetched media.
//!
//! * [`sniff`] identifies a blob from its magic bytes only — the client's
//!   declared content type and file extension are never trusted.
//! * [`process_image`] decodes images with dimension / allocation limits,
//!   re-encodes static images (dropping EXIF and every other metadata chunk,
//!   after applying the EXIF orientation), resizes them to a per-use maximum,
//!   validates animated GIF/APNG/WebP frame-by-frame (kept byte-for-byte) and
//!   produces a small static WebP thumbnail.
//! * [`transcode_gif`] re-encodes an animated GIF as an animated lossy WebP
//!   (libwebp, in-process) within a pixel / frame / time budget.
//! * [`probe_audio`] demuxes (and, where a decoder exists, decodes the start
//!   of) audio with symphonia to validate it and measure its duration.
//!
//! Everything here is CPU-bound and synchronous: call it via
//! `tokio::task::spawn_blocking`.

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::{WebPDecoder, WebPEncoder};
use image::{
    AnimationDecoder, DynamicImage, ExtendedColorType, ImageDecoder, ImageFormat, ImageReader,
    Limits,
};
use miackalvin_proto::limits::IMAGE_MAX_DIMENSION;
use std::io::Cursor;

/// Max decoded allocation for a single image (frame buffers included).
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
/// Max pixels per frame (guards against 8192×8192 RGBA frames × many frames).
const MAX_PIXELS: u64 = 40_000_000;
/// Animated images: frames decoded for validation (the rest is length-checked by the decoder).
const MAX_VALIDATED_FRAMES: usize = 1000;
/// Animated images: total canvas pixels (frames × width × height) composited
/// for validation. A tiny GIF can declare a huge canvas and many frames, so
/// this — not the file size — is what bounds the decode work.
const MAX_VALIDATED_PIXELS: u64 = 1_000_000_000;
/// Static thumbnail bound (both sides).
pub const THUMBNAIL_MAX: u32 = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Image,
    Audio,
    Video,
    Other,
}

/// What a blob really is, according to its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sniffed {
    pub mime: String,
    pub ext: String,
    pub category: Category,
}

impl Sniffed {
    fn new(mime: &str, ext: &str, category: Category) -> Self {
        Self {
            mime: mime.to_string(),
            ext: ext.to_string(),
            category,
        }
    }
    pub fn image_format(&self) -> Option<ImageFormat> {
        match self.ext.as_str() {
            "png" => Some(ImageFormat::Png),
            "jpg" => Some(ImageFormat::Jpeg),
            "gif" => Some(ImageFormat::Gif),
            "webp" => Some(ImageFormat::WebP),
            _ => None,
        }
    }
}

/// Content types that may be rendered inline by clients (`<img>`, `<video>`,
/// `<audio>`). Everything else is served as a download.
pub const INLINE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "video/mp4",
    "video/webm",
    "audio/mpeg",
    "audio/ogg",
    "audio/wav",
    "audio/flac",
    "audio/mp4",
    "audio/webm",
    "audio/aac",
];

pub fn is_inline_type(mime: &str) -> bool {
    INLINE_TYPES.contains(&mime)
}

/// Identify `data` from its magic bytes.
pub fn sniff(data: &[u8]) -> Sniffed {
    use Category::*;
    if let Some(t) = infer::get(data) {
        let s = match t.mime_type() {
            "image/png" => Sniffed::new("image/png", "png", Image),
            "image/jpeg" => Sniffed::new("image/jpeg", "jpg", Image),
            "image/gif" => Sniffed::new("image/gif", "gif", Image),
            "image/webp" => Sniffed::new("image/webp", "webp", Image),
            "video/mp4" | "video/x-m4v" => Sniffed::new("video/mp4", "mp4", Video),
            "video/webm" => Sniffed::new("video/webm", "webm", Video),
            "audio/mpeg" => Sniffed::new("audio/mpeg", "mp3", Audio),
            "audio/m4a" => Sniffed::new("audio/mp4", "m4a", Audio),
            "audio/ogg" | "audio/opus" => Sniffed::new("audio/ogg", "ogg", Audio),
            "audio/x-flac" => Sniffed::new("audio/flac", "flac", Audio),
            "audio/x-wav" => Sniffed::new("audio/wav", "wav", Audio),
            "audio/aac" => Sniffed::new("audio/aac", "aac", Audio),
            // HTML / XML (incl. SVG) / scripts are active content: never keep
            // their type, they are only ever served as inert plain text.
            t if t.starts_with("text/") || t.contains("xml") || t.contains("javascript") => {
                Sniffed::new("text/plain; charset=utf-8", "txt", Other)
            }
            other => {
                // Recognised but not inline-safe (pdf, zip, executables, other
                // image/video formats…): keep the real type, serve as download.
                let ext: String = t
                    .extension()
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .take(8)
                    .collect::<String>()
                    .to_ascii_lowercase();
                let ext = if ext.is_empty() { "bin".into() } else { ext };
                return Sniffed {
                    mime: other.to_string(),
                    ext,
                    category: Other,
                };
            }
        };
        return s;
    }
    if looks_like_text(data) {
        Sniffed::new("text/plain; charset=utf-8", "txt", Other)
    } else {
        Sniffed::new("application/octet-stream", "bin", Other)
    }
}

fn looks_like_text(data: &[u8]) -> bool {
    !data.is_empty() && !data.contains(&0) && std::str::from_utf8(data).is_ok()
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProcessError {
    #[error("unsupported file type: {0}")]
    Unsupported(String),
    #[error("invalid or corrupt file: {0}")]
    Invalid(String),
    #[error("image dimensions exceed {0}px")]
    TooLarge(u32),
}

/// How an image is going to be used.
#[derive(Clone, Copy, Debug)]
pub struct ImageSpec {
    /// Static images larger than this (either side) are downscaled.
    pub max_dim: u32,
    /// Keep animations (otherwise the first frame is used).
    pub allow_animated: bool,
    /// Produce a static WebP thumbnail.
    pub thumbnail: Thumbnail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thumbnail {
    Never,
    /// Only when the image is larger than [`THUMBNAIL_MAX`] or animated.
    IfLarge,
    Always,
}

#[derive(Debug)]
pub struct ProcessedImage {
    pub data: Vec<u8>,
    pub mime: &'static str,
    pub ext: &'static str,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    /// Frames validated (1 for static images; capped like the validation).
    pub frames: usize,
    /// Static WebP preview.
    pub thumbnail: Option<Vec<u8>>,
}

fn limits() -> Limits {
    let mut l = Limits::default();
    l.max_image_width = Some(IMAGE_MAX_DIMENSION);
    l.max_image_height = Some(IMAGE_MAX_DIMENSION);
    l.max_alloc = Some(MAX_DECODE_ALLOC);
    l
}

fn check_dims(w: u32, h: u32) -> Result<(), ProcessError> {
    if w == 0 || h == 0 {
        return Err(ProcessError::Invalid("empty image".into()));
    }
    if w > IMAGE_MAX_DIMENSION || h > IMAGE_MAX_DIMENSION || (w as u64) * (h as u64) > MAX_PIXELS {
        return Err(ProcessError::TooLarge(IMAGE_MAX_DIMENSION));
    }
    Ok(())
}

fn invalid(e: impl std::fmt::Display) -> ProcessError {
    let s = e.to_string();
    if s.contains("limit") {
        ProcessError::TooLarge(IMAGE_MAX_DIMENSION)
    } else {
        ProcessError::Invalid(s.chars().take(120).collect())
    }
}

/// Decode, validate and (re-)encode an image. `data` must already be sniffed
/// as one of png / jpeg / gif / webp.
pub fn process_image(data: &[u8], spec: ImageSpec) -> Result<ProcessedImage, ProcessError> {
    let sniffed = sniff(data);
    let fmt = sniffed
        .image_format()
        .ok_or_else(|| ProcessError::Unsupported(sniffed.mime.clone()))?;

    // Animated containers first: validate every frame, keep the original bytes.
    let animation = match fmt {
        ImageFormat::Gif => {
            let mut d = GifDecoder::new(Cursor::new(data)).map_err(invalid)?;
            d.set_limits(limits()).map_err(invalid)?;
            let (w, h) = d.dimensions();
            check_dims(w, h)?;
            Some(validate_frames(d.into_frames(), w, h)?)
        }
        ImageFormat::Png => {
            let mut d = PngDecoder::new(Cursor::new(data)).map_err(invalid)?;
            d.set_limits(limits()).map_err(invalid)?;
            let (w, h) = d.dimensions();
            check_dims(w, h)?;
            if d.is_apng().map_err(invalid)? {
                Some(validate_frames(
                    d.apng().map_err(invalid)?.into_frames(),
                    w,
                    h,
                )?)
            } else {
                None
            }
        }
        ImageFormat::WebP => {
            let mut d = WebPDecoder::new(Cursor::new(data)).map_err(invalid)?;
            d.set_limits(limits()).map_err(invalid)?;
            let (w, h) = d.dimensions();
            check_dims(w, h)?;
            if d.has_animation() {
                Some(validate_frames(d.into_frames(), w, h)?)
            } else {
                None
            }
        }
        _ => None,
    };

    if let Some(anim) = animation {
        if anim.frames > 1 && spec.allow_animated {
            let thumbnail = match spec.thumbnail {
                Thumbnail::Never => None,
                _ => Some(encode_thumbnail(&anim.first)?),
            };
            return Ok(ProcessedImage {
                data: data.to_vec(),
                mime: mime_of(fmt),
                ext: ext_of(fmt),
                width: anim.width,
                height: anim.height,
                animated: true,
                frames: anim.frames,
                thumbnail,
            });
        }
        // Single-frame "animation" or animations not allowed: use the first frame.
        return finish_static(anim.first, fmt, spec);
    }

    // Static path: decode with limits, honour EXIF orientation, re-encode.
    let mut reader = ImageReader::new(Cursor::new(data));
    reader.set_format(fmt);
    reader.limits(limits());
    let mut decoder = reader.into_decoder().map_err(invalid)?;
    let (w, h) = decoder.dimensions();
    check_dims(w, h)?;
    let orientation = decoder.orientation().map_err(invalid)?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(invalid)?;
    img.apply_orientation(orientation);
    finish_static(img, fmt, spec)
}

struct Animation {
    first: DynamicImage,
    frames: usize,
    width: u32,
    height: u32,
}

fn validate_frames<'a>(
    frames: image::Frames<'a>,
    width: u32,
    height: u32,
) -> Result<Animation, ProcessError> {
    let mut first = None;
    let mut n = 0usize;
    let canvas = (width as u64 * height as u64).max(1);
    for f in frames {
        let f = f.map_err(invalid)?;
        if first.is_none() {
            first = Some(DynamicImage::ImageRgba8(f.into_buffer()));
        }
        n += 1;
        if n >= MAX_VALIDATED_FRAMES || (n as u64 + 1) * canvas > MAX_VALIDATED_PIXELS {
            break;
        }
    }
    let first = first.ok_or_else(|| ProcessError::Invalid("no frames".into()))?;
    Ok(Animation {
        first,
        frames: n,
        width,
        height,
    })
}

fn finish_static(
    img: DynamicImage,
    src: ImageFormat,
    spec: ImageSpec,
) -> Result<ProcessedImage, ProcessError> {
    let img = if img.width() > spec.max_dim || img.height() > spec.max_dim {
        img.resize(
            spec.max_dim,
            spec.max_dim,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        img
    };
    let (width, height) = (img.width(), img.height());
    let (data, mime, ext) = match src {
        ImageFormat::Jpeg => {
            let mut out = Vec::new();
            let rgb = img.to_rgb8();
            JpegEncoder::new_with_quality(&mut out, 90)
                .encode_image(&rgb)
                .map_err(invalid)?;
            (out, "image/jpeg", "jpg")
        }
        ImageFormat::WebP => (encode_webp(&img)?, "image/webp", "webp"),
        _ => {
            let mut out = Vec::new();
            img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
                .map_err(invalid)?;
            (out, "image/png", "png")
        }
    };
    let thumbnail = match spec.thumbnail {
        Thumbnail::Always => Some(encode_thumbnail(&img)?),
        Thumbnail::IfLarge if width > THUMBNAIL_MAX || height > THUMBNAIL_MAX => {
            Some(encode_thumbnail(&img)?)
        }
        _ => None,
    };
    Ok(ProcessedImage {
        data,
        mime,
        ext,
        width,
        height,
        animated: false,
        frames: 1,
        thumbnail,
    })
}

fn encode_webp(img: &DynamicImage) -> Result<Vec<u8>, ProcessError> {
    let rgba = img.to_rgba8();
    let mut out = Vec::new();
    WebPEncoder::new_lossless(&mut out)
        .encode(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(invalid)?;
    Ok(out)
}

fn encode_thumbnail(img: &DynamicImage) -> Result<Vec<u8>, ProcessError> {
    let t = if img.width() > THUMBNAIL_MAX || img.height() > THUMBNAIL_MAX {
        img.thumbnail(THUMBNAIL_MAX, THUMBNAIL_MAX)
    } else {
        img.clone()
    };
    encode_webp(&t)
}

fn mime_of(f: ImageFormat) -> &'static str {
    match f {
        ImageFormat::Gif => "image/gif",
        ImageFormat::WebP => "image/webp",
        ImageFormat::Jpeg => "image/jpeg",
        _ => "image/png",
    }
}

fn ext_of(f: ImageFormat) -> &'static str {
    match f {
        ImageFormat::Gif => "gif",
        ImageFormat::WebP => "webp",
        ImageFormat::Jpeg => "jpg",
        _ => "png",
    }
}

// ─── GIF → animated WebP ──────────────────────────────────────────────────

/// Lossy quality for transcoded animations (libwebp scale, 0-100).
pub const WEBP_QUALITY: f32 = 75.0;
/// Default transcoding budget: source canvas pixels × frames. Lossy WebP
/// encoding costs orders of magnitude more per pixel than GIF decoding, so
/// this is much smaller than [`MAX_VALIDATED_PIXELS`] (≈ 480×270 × 380 frames).
pub const TRANSCODE_MAX_PIXELS: u64 = 50_000_000;
/// Default transcoding frame cap.
pub const TRANSCODE_MAX_FRAMES: usize = 1000;

/// Bounds for [`transcode_gif`].
#[derive(Clone, Copy, Debug)]
pub struct TranscodeLimits {
    /// Output canvas bound (both sides); larger animations are downscaled.
    pub max_dim: u32,
    /// Most frames that will be transcoded.
    pub max_frames: usize,
    /// Budget for source canvas pixels × frames.
    pub max_pixels: u64,
    /// Checked between frames: give up once this instant has passed.
    pub deadline: Option<std::time::Instant>,
}

impl TranscodeLimits {
    pub fn new(max_dim: u32) -> Self {
        Self {
            max_dim,
            max_frames: TRANSCODE_MAX_FRAMES,
            max_pixels: TRANSCODE_MAX_PIXELS,
            deadline: None,
        }
    }
}

/// An animated lossy WebP produced by [`transcode_gif`].
#[derive(Debug)]
pub struct Transcoded {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub frames: usize,
    /// Sum of the frame durations.
    pub duration_ms: u64,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TranscodeError {
    /// The animation is larger than the budget allows (caller keeps the original).
    #[error("animation exceeds the transcoding budget")]
    OverBudget,
    /// The deadline passed (caller keeps the original).
    #[error("transcoding took too long")]
    Timeout,
    /// The input is not a valid GIF.
    #[error(transparent)]
    Invalid(#[from] ProcessError),
    #[error("WebP encoder failed: {0}")]
    Encoder(String),
}

/// GIF frame delay as played back: browsers treat delays of 0-10 ms as 100 ms.
fn playback_delay_ms(delay: image::Delay) -> u64 {
    let (num, den) = delay.numer_denom_ms();
    let ms = (num as u64 + den.max(1) as u64 / 2) / den.max(1) as u64;
    if ms <= 10 { 100 } else { ms }
}

/// Fit `(w, h)` inside `max`×`max`, keeping the aspect ratio.
fn fit_within(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w <= max && h <= max {
        return (w, h);
    }
    let scale = max as f64 / w.max(h) as f64;
    let f = |v: u32| ((v as f64 * scale).round() as u32).clamp(1, max);
    (f(w), f(h))
}

/// Re-encode an animated GIF as an animated lossy WebP, preserving frame
/// timing and the loop count, downscaling to `limits.max_dim`. Frames are
/// decoded and encoded one at a time (memory stays at a few canvases), and the
/// pixel / frame budget and deadline are enforced before each frame. CPU-bound:
/// run on a blocking thread.
pub fn transcode_gif(data: &[u8], limits: TranscodeLimits) -> Result<Transcoded, TranscodeError> {
    use image::metadata::LoopCount;
    use webp_animation::{
        AnimParams, Encoder, EncoderOptions, EncodingConfig, EncodingType, LossyEncodingConfig,
    };

    let enc_err = |e: webp_animation::Error| TranscodeError::Encoder(e.to_string());
    let mut d = GifDecoder::new(Cursor::new(data)).map_err(invalid)?;
    d.set_limits(self::limits()).map_err(invalid)?;
    let (w, h) = d.dimensions();
    check_dims(w, h)?;
    let canvas = w as u64 * h as u64;
    if canvas > limits.max_pixels {
        return Err(TranscodeError::OverBudget);
    }
    // WebP stores the loop count in 16 bits (0 = forever).
    let loop_count = match d.loop_count() {
        LoopCount::Infinite => 0,
        LoopCount::Finite(n) => n.get().min(u16::MAX as u32) as i32,
    };
    let (ow, oh) = fit_within(w, h, limits.max_dim.max(1));
    let options = EncoderOptions {
        anim_params: AnimParams { loop_count },
        encoding_config: Some(EncodingConfig {
            // libwebp's default lossy preset (the crate's default uses 1 segment).
            encoding_type: EncodingType::Lossy(LossyEncodingConfig {
                segments: 4,
                ..LossyEncodingConfig::default()
            }),
            quality: WEBP_QUALITY,
            method: 4,
        }),
        ..EncoderOptions::default()
    };
    let mut encoder = Encoder::new_with_options((ow, oh), options).map_err(enc_err)?;
    let mut timestamp: u64 = 0;
    let mut frames = 0usize;
    for frame in d.into_frames() {
        if frames >= limits.max_frames || (frames as u64 + 1) * canvas > limits.max_pixels {
            return Err(TranscodeError::OverBudget);
        }
        if limits
            .deadline
            .is_some_and(|t| std::time::Instant::now() >= t)
        {
            return Err(TranscodeError::Timeout);
        }
        let frame = frame.map_err(invalid)?;
        let delay = playback_delay_ms(frame.delay());
        let mut rgba = frame.into_buffer();
        if (ow, oh) != (w, h) {
            rgba = image::imageops::resize(&rgba, ow, oh, image::imageops::FilterType::Triangle);
        }
        let ts = i32::try_from(timestamp).map_err(|_| TranscodeError::OverBudget)?;
        encoder.add_frame(rgba.as_raw(), ts).map_err(enc_err)?;
        timestamp += delay;
        frames += 1;
    }
    if frames == 0 {
        return Err(ProcessError::Invalid("no frames".into()).into());
    }
    let end = i32::try_from(timestamp).map_err(|_| TranscodeError::OverBudget)?;
    let out = encoder.finalize(end).map_err(enc_err)?;
    Ok(Transcoded {
        data: out.to_vec(),
        width: ow,
        height: oh,
        frames,
        duration_ms: timestamp,
    })
}

// ─── audio ────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioInfo {
    pub duration_secs: f32,
    /// A decoder exists for the codec and the first packets decoded cleanly.
    pub decoded: bool,
}

/// Validate audio (or the audio track of a video container) and measure its
/// duration. Fails if no playable track is found.
pub fn probe_audio(data: &[u8], ext: &str) -> Result<AudioInfo, ProcessError> {
    use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
    use symphonia::core::errors::Error as SymErr;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let mss = MediaSourceStream::new(Box::new(Cursor::new(data.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| ProcessError::Invalid(format!("audio: {e}")))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| ProcessError::Invalid("no audio track".into()))?
        .clone();
    let params = track.codec_params.clone();
    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .ok();

    let header_duration = match (params.n_frames, params.time_base, params.sample_rate) {
        (Some(n), Some(tb), _) => {
            let t = tb.calc_time(n);
            Some(t.seconds as f64 + t.frac)
        }
        (Some(n), None, Some(sr)) if sr > 0 => Some(n as f64 / sr as f64),
        _ => None,
    };

    // Walk packets: validates container structure, decodes the first few
    // packets when a decoder exists, and measures duration when the header
    // didn't say.
    let mut end_ts: u64 = 0;
    let mut decoded_ok = 0usize;
    let mut packets = 0usize;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymErr::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymErr::ResetRequired) => break,
            Err(e) => {
                if packets == 0 {
                    return Err(ProcessError::Invalid(format!("audio: {e}")));
                }
                break;
            }
        };
        if packet.track_id() != track.id {
            continue;
        }
        packets += 1;
        end_ts = end_ts.max(packet.ts().saturating_add(packet.dur()));
        if let Some(d) = decoder.as_mut()
            && decoded_ok < 4
        {
            match d.decode(&packet) {
                Ok(_) => decoded_ok += 1,
                Err(SymErr::DecodeError(_)) if decoded_ok > 0 => {}
                Err(e) => return Err(ProcessError::Invalid(format!("audio decode: {e}"))),
            }
        }
        if header_duration.is_some() && (decoder.is_none() || decoded_ok >= 4) {
            break;
        }
    }
    if packets == 0 {
        return Err(ProcessError::Invalid("no audio packets".into()));
    }
    let duration =
        header_duration.unwrap_or_else(|| match (params.time_base, params.sample_rate) {
            (Some(tb), _) => {
                let t = tb.calc_time(end_ts);
                t.seconds as f64 + t.frac
            }
            (None, Some(sr)) if sr > 0 => end_ts as f64 / sr as f64,
            _ => 0.0,
        });
    Ok(AudioInfo {
        duration_secs: duration as f32,
        decoded: decoded_ok > 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([x as u8, y as u8, 7, 255]));
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    fn gif(frames: usize) -> Vec<u8> {
        use image::codecs::gif::{GifEncoder, Repeat};
        let mut out = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut out);
            enc.set_repeat(Repeat::Infinite).unwrap();
            for i in 0..frames {
                let buf =
                    image::RgbaImage::from_pixel(16, 12, image::Rgba([i as u8 * 40, 0, 0, 255]));
                enc.encode_frame(image::Frame::new(buf)).unwrap();
            }
        }
        out
    }

    pub fn wav(ms: u32) -> Vec<u8> {
        let rate = 8000u32;
        let samples = rate * ms / 1000;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + samples * 2).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * 2).to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(samples * 2).to_le_bytes());
        for i in 0..samples {
            let s = ((i as f32 * 0.05).sin() * 8000.0) as i16;
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    #[test]
    fn sniff_ignores_names_and_detects_text() {
        assert_eq!(sniff(&png(2, 2)).mime, "image/png");
        assert_eq!(sniff(&gif(1)).ext, "gif");
        let html = b"<html><script>alert(1)</script></html>";
        let s = sniff(html);
        assert_eq!(s.category, Category::Other);
        assert!(s.mime.starts_with("text/plain"));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"/>"#;
        assert_eq!(sniff(svg).category, Category::Other);
        assert_eq!(sniff(&[0, 1, 2, 3, 0xff]).mime, "application/octet-stream");
        assert_eq!(sniff(b"%PDF-1.7\n...").mime, "application/pdf");
        assert_eq!(sniff(&wav(10)).mime, "audio/wav");
    }

    #[test]
    fn static_images_are_reencoded_and_resized() {
        let spec = ImageSpec {
            max_dim: 128,
            allow_animated: true,
            thumbnail: Thumbnail::IfLarge,
        };
        let p = process_image(&png(300, 150), spec).unwrap();
        assert_eq!((p.width, p.height), (128, 64));
        assert!(!p.animated);
        assert_eq!(p.mime, "image/png");
        assert!(p.thumbnail.is_none());

        let big = ImageSpec {
            max_dim: 4096,
            allow_animated: true,
            thumbnail: Thumbnail::IfLarge,
        };
        let p = process_image(&png(800, 200), big).unwrap();
        let thumb = image::load_from_memory(p.thumbnail.as_ref().unwrap()).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (400, 100));
    }

    #[test]
    fn png_text_chunks_are_stripped() {
        // Insert a tEXt chunk with "secret" after IHDR.
        let mut data = png(4, 4);
        let chunk_data = b"Comment\0secret-gps-data";
        let mut chunk = Vec::new();
        chunk.extend_from_slice(&(chunk_data.len() as u32).to_be_bytes());
        chunk.extend_from_slice(b"tEXt");
        chunk.extend_from_slice(chunk_data);
        let crc = crc32(&[b"tEXt".as_slice(), chunk_data].concat());
        chunk.extend_from_slice(&crc.to_be_bytes());
        let ihdr_end = 8 + 25;
        data.splice(ihdr_end..ihdr_end, chunk);
        assert!(data.windows(6).any(|w| w == b"secret"));
        let out = process_image(
            &data,
            ImageSpec {
                max_dim: 512,
                allow_animated: true,
                thumbnail: Thumbnail::Never,
            },
        )
        .unwrap();
        assert!(!out.data.windows(6).any(|w| w == b"secret"));
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn animated_gifs_kept_and_validated() {
        let data = gif(3);
        let spec = ImageSpec {
            max_dim: 512,
            allow_animated: true,
            thumbnail: Thumbnail::Always,
        };
        let p = process_image(&data, spec).unwrap();
        assert!(p.animated);
        assert_eq!(p.data, data);
        assert_eq!((p.width, p.height), (16, 12));
        assert!(p.thumbnail.is_some());
        // Truncated GIF fails validation.
        let truncated = &data[..data.len() / 2];
        assert!(process_image(truncated, spec).is_err());
        // Not an image at all.
        assert!(matches!(
            process_image(b"<svg/>", spec),
            Err(ProcessError::Unsupported(_))
        ));
    }

    /// Animated GIF of moving gradients (what lossy WebP is good at) with the
    /// given frame delays.
    fn gradient_gif(
        w: u32,
        h: u32,
        delays_ms: &[u32],
        repeat: image::codecs::gif::Repeat,
    ) -> Vec<u8> {
        use image::codecs::gif::GifEncoder;
        let mut out = Vec::new();
        {
            let mut enc = GifEncoder::new_with_speed(&mut out, 10);
            enc.set_repeat(repeat).unwrap();
            for (i, d) in delays_ms.iter().enumerate() {
                let shift = i as u32 * 9;
                let buf = image::RgbaImage::from_fn(w, h, |x, y| {
                    image::Rgba([
                        ((x + shift) * 255 / (w + shift)) as u8,
                        (y * 255 / h) as u8,
                        (((x + y + shift) * 3) % 256) as u8,
                        255,
                    ])
                });
                let delay = image::Delay::from_numer_denom_ms(*d, 1);
                enc.encode_frame(image::Frame::from_parts(buf, 0, 0, delay))
                    .unwrap();
            }
        }
        out
    }

    /// `(width, height, per-frame delays in ms, loop count; None = forever)`.
    fn decode_webp_animation(data: &[u8]) -> (u32, u32, Vec<u32>, Option<u32>) {
        let d = WebPDecoder::new(Cursor::new(data)).unwrap();
        assert!(d.has_animation());
        let (w, h) = d.dimensions();
        let loops = match d.loop_count() {
            image::metadata::LoopCount::Infinite => None,
            image::metadata::LoopCount::Finite(n) => Some(n.get()),
        };
        let delays = d
            .into_frames()
            .map(|f| {
                let (n, den) = f.unwrap().delay().numer_denom_ms();
                n / den
            })
            .collect();
        (w, h, delays, loops)
    }

    #[test]
    fn gifs_transcode_to_animated_webp() {
        use image::codecs::gif::Repeat;
        let gif = gradient_gif(160, 120, &[70, 120, 50, 0], Repeat::Infinite);
        let t = transcode_gif(&gif, TranscodeLimits::new(1024)).unwrap();
        assert_eq!(sniff(&t.data).mime, "image/webp");
        assert_eq!((t.width, t.height, t.frames), (160, 120, 4));
        // A 0 ms GIF delay plays as 100 ms in browsers; keep that timing.
        assert_eq!(t.duration_ms, 70 + 120 + 50 + 100);
        let (w, h, delays, loops) = decode_webp_animation(&t.data);
        assert_eq!((w, h), (160, 120));
        assert_eq!(delays, vec![70, 120, 50, 100]);
        assert_eq!(loops, None);
        assert!(
            t.data.len() < gif.len(),
            "webp {} vs gif {}",
            t.data.len(),
            gif.len()
        );
        // the WebP passes the regular upload validation as an animation
        let p = process_image(
            &t.data,
            ImageSpec {
                max_dim: 1024,
                allow_animated: true,
                thumbnail: Thumbnail::Never,
            },
        )
        .unwrap();
        assert!(p.animated);
        assert_eq!(p.frames, 4);

        // finite loop counts survive; oversized canvases are downscaled
        let gif = gradient_gif(300, 150, &[40, 40], Repeat::Finite(3));
        let t = transcode_gif(&gif, TranscodeLimits::new(100)).unwrap();
        assert_eq!((t.width, t.height), (100, 50));
        let (w, h, delays, loops) = decode_webp_animation(&t.data);
        assert_eq!((w, h, delays), (100, 50, vec![40, 40]));
        assert_eq!(loops, Some(3));
    }

    #[test]
    fn gif_transcoding_is_bounded() {
        let data = gif(3); // 16×12, 3 frames
        let mut l = TranscodeLimits::new(512);
        l.max_pixels = 16 * 12 * 2;
        assert_eq!(
            transcode_gif(&data, l).unwrap_err(),
            TranscodeError::OverBudget
        );
        l.max_pixels = 16 * 12 - 1;
        assert_eq!(
            transcode_gif(&data, l).unwrap_err(),
            TranscodeError::OverBudget
        );
        let mut l = TranscodeLimits::new(512);
        l.max_frames = 2;
        assert_eq!(
            transcode_gif(&data, l).unwrap_err(),
            TranscodeError::OverBudget
        );
        let mut l = TranscodeLimits::new(512);
        l.deadline = Some(std::time::Instant::now());
        assert_eq!(
            transcode_gif(&data, l).unwrap_err(),
            TranscodeError::Timeout
        );
        // exactly at the budget is fine
        let mut l = TranscodeLimits::new(512);
        l.max_pixels = 16 * 12 * 3;
        l.max_frames = 3;
        assert_eq!(transcode_gif(&data, l).unwrap().frames, 3);
    }

    #[test]
    fn malformed_gifs_fail_transcoding_cleanly() {
        let data = gradient_gif(64, 48, &[50, 50, 50], image::codecs::gif::Repeat::Infinite);
        for bad in [
            &data[..data.len() / 2],
            &data[..20],
            b"GIF89a\xff\xff\xff\xff garbage".as_slice(),
            png(4, 4).as_slice(),
            b"".as_slice(),
        ] {
            assert!(
                matches!(
                    transcode_gif(bad, TranscodeLimits::new(512)),
                    Err(TranscodeError::Invalid(_))
                ),
                "{:?}",
                &bad[..bad.len().min(12)]
            );
        }
    }

    #[test]
    fn rejects_huge_dimensions() {
        // PNG header claiming 20000x20000.
        let mut data = png(1, 1);
        data[16..20].copy_from_slice(&20000u32.to_be_bytes());
        data[20..24].copy_from_slice(&20000u32.to_be_bytes());
        let r = process_image(
            &data,
            ImageSpec {
                max_dim: 512,
                allow_animated: true,
                thumbnail: Thumbnail::Never,
            },
        );
        assert!(r.is_err());
    }

    #[test]
    fn audio_duration() {
        let info = probe_audio(&wav(1500), "wav").unwrap();
        assert!((info.duration_secs - 1.5).abs() < 0.05, "{info:?}");
        assert!(info.decoded);
        assert!(probe_audio(b"definitely not audio", "mp3").is_err());
    }
}
