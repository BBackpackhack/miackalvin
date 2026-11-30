//! DOM glue for the voice UI: attaching `MediaStream`s to `<video>`,
//! fullscreen / picture-in-picture, element size observation, the settings
//! page's microphone monitor ("Let's check" loopback) and camera preview,
//! and local soundboard previews. Browser-only at runtime; compiles natively.

use crate::logic::voice_settings::VoicePrefs;
use js_sys::{Function, Reflect};
use miackalvin_voice_api::vad::rms_db;
use std::cell::RefCell;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AnalyserNode, AudioContext, GainNode, HtmlAudioElement, HtmlVideoElement, MediaStream,
    MediaStreamAudioSourceNode, MediaStreamConstraints, MediaStreamTrack, MediaTrackConstraints,
};

fn js_err(e: JsValue) -> String {
    if let Some(s) = e.as_string() {
        return s;
    }
    let get = |k: &str| Reflect::get(&e, &k.into()).ok().and_then(|v| v.as_string());
    match (get("name"), get("message")) {
        (Some(n), Some(m)) => format!("{n}: {m}"),
        (Some(n), None) => n,
        (None, Some(m)) => m,
        (None, None) => format!("{e:?}"),
    }
}

/// Await a promise and swallow its rejection (avoids "uncaught in promise"
/// noise for `play()` interruptions).
fn settle(p: js_sys::Promise) {
    wasm_bindgen_futures::spawn_local(async move {
        let _ = JsFuture::from(p).await;
    });
}

fn first_track_id(s: &MediaStream) -> Option<String> {
    s.get_tracks()
        .get(0)
        .dyn_into::<MediaStreamTrack>()
        .ok()
        .map(|t| t.id())
}

/// Show `stream` in a (muted) video element; a no-op when it already does.
/// Audio always plays through the engine's WebAudio graph.
pub fn attach_stream(el: &HtmlVideoElement, stream: Option<&MediaStream>) {
    let current = el.src_object();
    let same = match (&current, stream) {
        (Some(a), Some(b)) => first_track_id(a) == first_track_id(b),
        (None, None) => true,
        _ => false,
    };
    if same {
        return;
    }
    el.set_muted(true);
    el.set_src_object(stream);
    if stream.is_some()
        && let Ok(p) = el.play()
    {
        settle(p);
    }
}

pub fn is_fullscreen() -> bool {
    crate::platform::document().is_some_and(|d| d.fullscreen_element().is_some())
}

/// Toggle fullscreen for `el` (or leave fullscreen if anything is).
pub fn toggle_fullscreen(el: &web_sys::Element) {
    let Some(doc) = crate::platform::document() else {
        return;
    };
    if doc.fullscreen_element().is_some() {
        doc.exit_fullscreen();
    } else {
        let _ = el.request_fullscreen();
    }
}

/// Picture-in-picture is available (Chromium, Safari).
pub fn pip_supported() -> bool {
    crate::platform::document()
        .and_then(|d| Reflect::get(&d, &"pictureInPictureEnabled".into()).ok())
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Pop a video out into a picture-in-picture window (or back in).
pub fn toggle_pip(video: &HtmlVideoElement) {
    let Some(doc) = crate::platform::document() else {
        return;
    };
    let current = Reflect::get(&doc, &"pictureInPictureElement".into()).unwrap_or(JsValue::NULL);
    let call = |target: &JsValue, name: &str| {
        if let Some(f) = Reflect::get(target, &name.into())
            .ok()
            .and_then(|f| f.dyn_into::<Function>().ok())
            && let Ok(p) = f.call0(target)
            && let Ok(p) = p.dyn_into::<js_sys::Promise>()
        {
            settle(p);
        }
    };
    if current.is_null() || current.is_undefined() {
        call(video.as_ref(), "requestPictureInPicture");
    } else {
        call(doc.as_ref(), "exitPictureInPicture");
    }
}

/// Is a text field focused (so plain-key push-to-talk shouldn't fire)?
pub fn is_typing_target(ev: &web_sys::KeyboardEvent) -> bool {
    let Some(t) = ev.target() else { return false };
    if t.dyn_ref::<web_sys::HtmlInputElement>().is_some()
        || t.dyn_ref::<web_sys::HtmlTextAreaElement>().is_some()
        || t.dyn_ref::<web_sys::HtmlSelectElement>().is_some()
    {
        return true;
    }
    t.dyn_ref::<web_sys::HtmlElement>()
        .is_some_and(|e| e.is_content_editable())
}

/// Calls `f(width, height)` whenever `el` is resized (until dropped).
pub struct SizeObserver {
    observer: web_sys::ResizeObserver,
    _callback: Closure<dyn FnMut(JsValue)>,
}

impl Drop for SizeObserver {
    fn drop(&mut self) {
        self.observer.disconnect();
    }
}

pub fn observe_size(el: &web_sys::Element, f: impl Fn(f64, f64) + 'static) -> Option<SizeObserver> {
    let target = el.clone();
    let report = move || {
        f(
            f64::from(target.client_width()),
            f64::from(target.client_height()),
        )
    };
    report();
    let callback = Closure::<dyn FnMut(JsValue)>::new(move |_entries: JsValue| report());
    let observer = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()).ok()?;
    observer.observe(el);
    Some(SizeObserver {
        observer,
        _callback: callback,
    })
}

fn media_devices() -> Result<web_sys::MediaDevices, String> {
    web_sys::window()
        .ok_or_else(|| "no window".to_string())?
        .navigator()
        .media_devices()
        .map_err(js_err)
}

pub fn stop_stream(s: &MediaStream) {
    for t in s.get_tracks().iter() {
        if let Ok(t) = t.dyn_into::<MediaStreamTrack>() {
            t.stop();
        }
    }
}

/// `setSinkId` on an `AudioContext` / media element when supported.
fn set_sink(target: &JsValue, device: Option<&str>) {
    let Some(device) = device else { return };
    if let Some(f) = Reflect::get(target, &"setSinkId".into())
        .ok()
        .and_then(|f| f.dyn_into::<Function>().ok())
        && let Ok(p) = f.call1(target, &JsValue::from_str(device))
        && let Ok(p) = p.dyn_into::<js_sys::Promise>()
    {
        settle(p);
    }
}

/// Microphone capture for the settings page: level meter + optional
/// loopback ("Let's check") through the selected output device.
pub struct MicMonitor {
    ctx: AudioContext,
    stream: MediaStream,
    _source: MediaStreamAudioSourceNode,
    analyser: AnalyserNode,
    loopback: GainNode,
    buf: RefCell<Vec<f32>>,
}

impl MicMonitor {
    pub async fn start(p: &VoicePrefs) -> Result<MicMonitor, String> {
        let a = MediaTrackConstraints::new();
        a.set_echo_cancellation_bool(p.echo_cancellation);
        a.set_noise_suppression_bool(p.noise_suppression);
        a.set_auto_gain_control_bool(p.auto_gain_control);
        if let Some(d) = &p.input_device {
            a.set_device_id_str(d);
        }
        let cons = MediaStreamConstraints::new();
        cons.set_audio_media_track_constraints(&a);
        let promise = media_devices()?
            .get_user_media_with_constraints(&cons)
            .map_err(js_err)?;
        let stream: MediaStream = JsFuture::from(promise)
            .await
            .map_err(js_err)?
            .dyn_into()
            .map_err(js_err)?;
        let build = || -> Result<MicMonitor, JsValue> {
            let ctx = AudioContext::new()?;
            let _ = ctx.resume();
            let source = ctx.create_media_stream_source(&stream)?;
            let analyser = ctx.create_analyser()?;
            analyser.set_fft_size(1024);
            source.connect_with_audio_node(&analyser)?;
            let loopback = ctx.create_gain()?;
            loopback.gain().set_value(0.0);
            source.connect_with_audio_node(&loopback)?;
            loopback.connect_with_audio_node(&ctx.destination())?;
            set_sink(ctx.as_ref(), p.output_device.as_deref());
            Ok(MicMonitor {
                ctx,
                stream: stream.clone(),
                _source: source,
                analyser,
                loopback,
                buf: RefCell::new(vec![0.0; 1024]),
            })
        };
        build().map_err(|e| {
            stop_stream(&stream);
            js_err(e)
        })
    }

    /// Current RMS level (dBFS).
    pub fn level_db(&self) -> f32 {
        let mut buf = self.buf.borrow_mut();
        self.analyser.get_float_time_domain_data(&mut buf);
        rms_db(&buf)
    }

    /// Hear yourself (0 = off).
    pub fn set_loopback(&self, volume: f32) {
        let v = if volume.is_finite() {
            volume.clamp(0.0, 2.0)
        } else {
            0.0
        };
        self.loopback.gain().set_value(v);
    }
}

impl Drop for MicMonitor {
    fn drop(&mut self) {
        stop_stream(&self.stream);
        let _ = self.loopback.disconnect();
        let _ = self.ctx.close();
    }
}

/// Open the camera for a settings preview.
pub async fn open_camera(device: Option<String>) -> Result<MediaStream, String> {
    let v = MediaTrackConstraints::new();
    v.set_width(&JsValue::from(1280));
    v.set_height(&JsValue::from(720));
    if let Some(d) = device.as_deref().filter(|d| !d.is_empty()) {
        v.set_device_id_str(d);
    }
    let cons = MediaStreamConstraints::new();
    cons.set_video_media_track_constraints(&v);
    let promise = media_devices()?
        .get_user_media_with_constraints(&cons)
        .map_err(js_err)?;
    JsFuture::from(promise)
        .await
        .map_err(js_err)?
        .dyn_into()
        .map_err(js_err)
}

/// Play a soundboard clip locally (works outside of calls).
pub fn preview_clip(url: &str, volume: f32, sink: Option<&str>) {
    let Ok(audio) = HtmlAudioElement::new_with_src(url) else {
        return;
    };
    audio.set_volume(f64::from(if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        1.0
    }));
    set_sink(audio.as_ref(), sink);
    if let Ok(p) = audio.play() {
        settle(p);
    }
}
