//! Voice messages: hold-to-record (or click to latch) with a live
//! waveform, upload as `UploadKind::VoiceMessage` with a 256-sample
//! waveform, and the compact player used when rendering them.

use crate::logic::composer::voice::{self, MAX_SECS, MIN_SECS, WAVEFORM_SAMPLES};
use crate::screens::pickers::{XButton, XIcon, XIconName, upload_data};
use crate::state::AppCtx;
use crate::t;
use leptos::leptos_dom::helpers::{IntervalHandle, WindowListenerHandle, set_interval_with_handle};
use leptos::prelude::*;
use miackalvin_client_core::{Draft, UploadFile};
use miackalvin_proto::models::Attachment;
use miackalvin_proto::rest::{AttachmentRef, UploadKind};
use miackalvin_proto::{ChannelId, MessageId};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen_futures::JsFuture;

/// Live bars shown while recording.
const LIVE_BARS: usize = 40;
/// Hold longer than this = hold-to-record (release sends).
const HOLD_MS: f64 = 350.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecState {
    Idle,
    Starting,
    /// `held`: the mic button is being held down.
    Recording {
        held: bool,
    },
    Sending,
}

struct Session {
    stream: web_sys::MediaStream,
    recorder: web_sys::MediaRecorder,
    audio: Option<web_sys::AudioContext>,
    chunks: Rc<RefCell<Vec<web_sys::Blob>>>,
    levels: Rc<RefCell<Vec<f32>>>,
    started: f64,
    mime: String,
    ext: &'static str,
    timer: Option<IntervalHandle>,
    _on_data: Closure<dyn FnMut(web_sys::BlobEvent)>,
}

impl Session {
    /// Stop without keeping the data: detach the handlers first — the
    /// recorder fires a last `dataavailable` after `stop()`, after this
    /// session (and its closures) may be gone.
    fn abort(mut self) {
        self.recorder.set_ondataavailable(None);
        self.recorder.set_onstop(None);
        let _ = self.recorder.stop();
        self.release();
    }

    fn release(&mut self) {
        if let Some(t) = self.timer.take() {
            t.clear();
        }
        let tracks = self.stream.get_tracks();
        for i in 0..tracks.length() {
            if let Ok(t) = tracks.get(i).dyn_into::<web_sys::MediaStreamTrack>() {
                t.stop();
            }
        }
        if let Some(a) = self.audio.take() {
            let _ = a.close();
        }
    }
}

/// The recorder state machine (Copy handle).
#[derive(Clone, Copy)]
pub struct Recorder {
    pub state: RwSignal<RecState>,
    pub elapsed: RwSignal<f64>,
    pub live: RwSignal<Vec<u8>>,
    session: StoredValue<Option<Session>, LocalStorage>,
    down_at: StoredValue<f64>,
    /// Released before the microphone was ready (then the recording latches).
    released_early: StoredValue<bool>,
    /// Window `pointerup` listener while the mic button is held (the button
    /// itself is replaced by the recording bar, so it never sees the release).
    hold: StoredValue<Option<WindowListenerHandle>>,
}

pub fn supported() -> bool {
    let has_devices = web_sys::window()
        .and_then(|w| w.navigator().media_devices().ok())
        .is_some();
    has_devices && js_sys::Reflect::has(&js_sys::global(), &"MediaRecorder".into()).unwrap_or(false)
}

impl Recorder {
    pub fn new() -> Self {
        Self {
            state: RwSignal::new(RecState::Idle),
            elapsed: RwSignal::new(0.0),
            live: RwSignal::new(vec![]),
            session: StoredValue::new_local(None),
            down_at: StoredValue::new(0.0),
            released_early: StoredValue::new(false),
            hold: StoredValue::new(None),
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.state.get_untracked(), RecState::Idle)
    }

    async fn open(&self) -> Result<Session, String> {
        let w = web_sys::window().ok_or("no window")?;
        let devices = w
            .navigator()
            .media_devices()
            .map_err(|_| "no media devices")?;
        let c = web_sys::MediaStreamConstraints::new();
        c.set_audio_bool(true);
        let p = devices
            .get_user_media_with_constraints(&c)
            .map_err(|_| "getUserMedia unavailable")?;
        let stream: web_sys::MediaStream = JsFuture::from(p)
            .await
            .map_err(|_| t!("composer.voice.denied").to_string())?
            .dyn_into()
            .map_err(|_| "bad stream")?;
        let (mime, ext) =
            voice::pick_format(web_sys::MediaRecorder::is_type_supported).unwrap_or(("", "webm"));
        let opts = web_sys::MediaRecorderOptions::new();
        if !mime.is_empty() {
            opts.set_mime_type(mime);
        }
        opts.set_audio_bits_per_second(48_000);
        let recorder = web_sys::MediaRecorder::new_with_media_stream_and_media_recorder_options(
            &stream, &opts,
        )
        .map_err(|_| "MediaRecorder failed")?;
        let chunks: Rc<RefCell<Vec<web_sys::Blob>>> = Rc::default();
        let ch = chunks.clone();
        let on_data =
            Closure::<dyn FnMut(web_sys::BlobEvent)>::new(move |e: web_sys::BlobEvent| {
                if let Some(b) = e.data()
                    && b.size() > 0.0
                {
                    ch.borrow_mut().push(b);
                }
            });
        recorder.set_ondataavailable(Some(on_data.as_ref().unchecked_ref()));
        recorder
            .start_with_time_slice(250)
            .map_err(|_| "couldn't start recording")?;
        // Level metering for the live waveform.
        let levels: Rc<RefCell<Vec<f32>>> = Rc::default();
        let mut audio = None;
        let mut timer = None;
        if let Ok(ac) = web_sys::AudioContext::new()
            && let Ok(src) = ac.create_media_stream_source(&stream)
            && let Ok(an) = ac.create_analyser()
        {
            an.set_fft_size(1024);
            let _ = src.connect_with_audio_node(&an);
            let lv = levels.clone();
            let this = *self;
            let started = js_sys::Date::now();
            let buf = RefCell::new(vec![0f32; 1024]);
            timer = set_interval_with_handle(
                move || {
                    let mut b = buf.borrow_mut();
                    an.get_float_time_domain_data(&mut b);
                    let rms = (b.iter().map(|v| v * v).sum::<f32>() / b.len() as f32).sqrt();
                    lv.borrow_mut().push(rms);
                    let secs = (js_sys::Date::now() - started) / 1000.0;
                    let _ = this.elapsed.try_set(secs);
                    let recent: Vec<f32> = {
                        let l = lv.borrow();
                        l[l.len().saturating_sub(LIVE_BARS * 2)..].to_vec()
                    };
                    let _ = this.live.try_set(voice::downsample(&recent, LIVE_BARS));
                },
                std::time::Duration::from_millis(60),
            )
            .ok();
            audio = Some(ac);
        }
        Ok(Session {
            stream,
            recorder,
            audio,
            chunks,
            levels,
            started: js_sys::Date::now(),
            mime: if mime.is_empty() {
                "audio/webm".into()
            } else {
                mime.to_string()
            },
            ext,
            timer,
            _on_data: on_data,
        })
    }

    /// Start recording (no-op if already active).
    pub fn start(&self, ctx: AppCtx, held: bool) {
        if self.is_active() {
            return;
        }
        self.state.set(RecState::Starting);
        self.elapsed.set(0.0);
        self.live.set(vec![]);
        self.down_at.set_value(js_sys::Date::now());
        self.released_early.set_value(false);
        let this = *self;
        leptos::task::spawn_local(async move {
            match this.open().await {
                Ok(s) => {
                    if this.state.try_get_untracked() == Some(RecState::Starting) {
                        this.session.set_value(Some(s));
                        let held = held && !this.released_early.try_get_value().unwrap_or(true);
                        let _ = this.state.try_set(RecState::Recording { held });
                    } else {
                        // Cancelled while the permission prompt was up.
                        s.abort();
                    }
                }
                Err(e) => {
                    let _ = this.state.try_set(RecState::Idle);
                    ctx.toaster.error(t!("composer.voice.failed"), e);
                }
            }
        });
    }

    /// Discard the recording.
    pub fn cancel(&self) {
        if let Some(s) = self.session.try_update_value(Option::take).flatten() {
            s.abort();
        }
        self.state.set(RecState::Idle);
        self.live.set(vec![]);
    }

    /// Mic button pressed: start recording and watch for the release.
    pub fn press(&self, ctx: AppCtx, channel: ChannelId, reply: Option<MessageId>) {
        if self.is_active() {
            return;
        }
        self.start(ctx, true);
        let this = *self;
        let on_release = move || {
            this.release_hold(ctx, channel, reply);
            if let Some(h) = this.hold.try_update_value(Option::take).flatten() {
                h.remove();
            }
        };
        let h = window_event_listener(leptos::ev::pointerup, move |_| on_release());
        if let Some(old) = self.hold.try_update_value(|v| v.replace(h)).flatten() {
            old.remove();
        }
    }

    /// Pointer released after holding: send if it was a real hold,
    /// otherwise latch (keep recording with explicit send / cancel).
    pub fn release_hold(&self, ctx: AppCtx, channel: ChannelId, reply: Option<MessageId>) {
        let held_for = js_sys::Date::now() - self.down_at.get_value();
        match self.state.get_untracked() {
            RecState::Recording { held: true } if held_for >= HOLD_MS => {
                self.finish(ctx, channel, reply)
            }
            RecState::Recording { .. } => self.state.set(RecState::Recording { held: false }),
            RecState::Starting => self.released_early.set_value(true),
            _ => {}
        }
    }

    /// Stop, upload and send.
    pub fn finish(&self, ctx: AppCtx, channel: ChannelId, reply: Option<MessageId>) {
        let Some(mut s) = self.session.try_update_value(Option::take).flatten() else {
            self.state.set(RecState::Idle);
            return;
        };
        let secs = (js_sys::Date::now() - s.started) / 1000.0;
        self.state.set(RecState::Sending);
        let this = *self;
        leptos::task::spawn_local(async move {
            // Wait for the final chunk.
            let (tx, rx) = futures::channel::oneshot::channel::<()>();
            let tx = Rc::new(RefCell::new(Some(tx)));
            let on_stop = Closure::<dyn FnMut()>::new(move || {
                if let Some(t) = tx.borrow_mut().take() {
                    let _ = t.send(());
                }
            });
            s.recorder
                .set_onstop(Some(on_stop.as_ref().unchecked_ref()));
            let _ = s.recorder.stop();
            let _ = rx.await;
            s.recorder.set_ondataavailable(None);
            s.recorder.set_onstop(None);
            s.release();
            let _ = this.live.try_set(vec![]);
            if secs < MIN_SECS {
                let _ = this.state.try_set(RecState::Idle);
                ctx.toaster.info(t!("composer.voice.too_short"));
                return;
            }
            let parts = js_sys::Array::new();
            for b in s.chunks.borrow().iter() {
                parts.push(b);
            }
            let bag = web_sys::BlobPropertyBag::new();
            bag.set_type(s.mime.split(';').next().unwrap_or("audio/webm"));
            let Ok(blob) = web_sys::Blob::new_with_blob_sequence_and_options(&parts, &bag) else {
                let _ = this.state.try_set(RecState::Idle);
                return;
            };
            let waveform = voice::downsample(&s.levels.borrow(), WAVEFORM_SAMPLES);
            let r = send_voice(ctx, channel, reply, &blob, s.ext, waveform).await;
            if let Err(e) = r {
                ctx.toaster.error(t!("composer.voice.failed"), e);
            }
            let _ = this.state.try_set(RecState::Idle);
            drop(on_stop);
        });
    }

    /// Auto-stop at the length cap.
    pub fn over_limit(&self) -> bool {
        self.elapsed.get_untracked() >= MAX_SECS
    }
}

async fn send_voice(
    ctx: AppCtx,
    channel: ChannelId,
    reply_to: Option<MessageId>,
    blob: &web_sys::Blob,
    ext: &str,
    waveform: Vec<u8>,
) -> Result<(), String> {
    let c = ctx.client().ok_or("offline")?;
    let filename = format!("voice-message.{ext}");
    let up = c
        .http()
        .upload(
            UploadKind::VoiceMessage,
            UploadFile {
                filename: filename.clone(),
                content_type: blob.type_(),
                data: upload_data(blob),
            },
        )
        .await
        .map_err(|e| e.user_message())?;
    c.send_message(
        channel,
        Draft {
            reply_to,
            attachments: vec![AttachmentRef {
                upload_id: up.upload_id,
                filename: Some(filename),
                spoiler: false,
                description: None,
                waveform: Some(waveform.into()),
            }],
            ..Default::default()
        },
    )
    .await
    .map(|_| ())
    .map_err(|e| e.user_message())
}

/// The recording bar shown in place of the editor.
#[component]
pub fn RecordingBar(rec: Recorder, #[prop(into)] on_send: Callback<()>) -> impl IntoView {
    view! {
        <div class="xv-rec" role="status" aria-live="polite">
            <span class="xv-dot" aria-hidden="true"></span>
            <span class="xv-time">{move || voice::fmt_duration(rec.elapsed.get())}</span>
            <div class="xv-live" aria-hidden="true">
                {move || {
                    let bars = rec.live.get();
                    let pad = LIVE_BARS.saturating_sub(bars.len());
                    (0..pad).map(|_| 0u8).chain(bars).map(|b| {
                        let h = 12.0 + b as f32 / 255.0 * 88.0;
                        view! { <i style=format!("height:{h:.0}%")></i> }
                    }).collect_view()
                }}
            </div>
            <span class="xv-hint faint">
                {move || match rec.state.get() {
                    RecState::Recording { held: true } => t!("composer.voice.release"),
                    RecState::Sending => t!("chat.sending"),
                    RecState::Starting => t!("composer.voice.starting"),
                    _ => t!("composer.voice.recording"),
                }}
            </span>
            <XButton icon=XIconName::Trash label=t!("composer.voice.cancel") class="danger"
                disabled=Signal::derive(move || rec.state.get() == RecState::Sending)
                on_click=move |_| rec.cancel()/>
            <XButton icon=XIconName::Send label=t!("composer.voice.send") class="xv-send"
                disabled=Signal::derive(move || !matches!(rec.state.get(), RecState::Recording { .. }))
                on_click=move |_| on_send.run(())/>
        </div>
    }
}

thread_local! {
    /// The player currently playing (only one at a time).
    static PLAYING: RefCell<Option<web_sys::HtmlAudioElement>> = const { RefCell::new(None) };
}

/// Compact voice message player with a scrubbable waveform.
#[component]
pub fn VoiceMessagePlayer(attachment: Attachment, url: String) -> impl IntoView {
    let audio = NodeRef::<leptos::html::Audio>::new();
    let playing = RwSignal::new(false);
    let current = RwSignal::new(0.0f64);
    let duration = RwSignal::new(attachment.duration_secs.unwrap_or(0.0) as f64);
    let rate = RwSignal::new(1.0f64);
    let bars = voice::bars(
        attachment
            .waveform
            .as_ref()
            .map(|w| w.as_slice())
            .unwrap_or(&[]),
        48,
    );
    let n = bars.len().max(1);
    let wave = NodeRef::<leptos::html::Div>::new();
    let dragging = StoredValue::new(false);
    let progress = move || {
        let d = duration.get();
        if d > 0.0 {
            (current.get() / d).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let toggle = move |_| {
        let Some(a) = audio.get_untracked() else {
            return;
        };
        if a.paused() {
            PLAYING.with(|p| {
                let mut p = p.borrow_mut();
                if let Some(prev) = p.as_ref()
                    && *prev != a
                {
                    let _ = prev.pause();
                }
                *p = Some(a.clone());
            });
            let _ = a.play();
        } else {
            let _ = a.pause();
        }
    };
    let seek = move |ev: &web_sys::PointerEvent| {
        let (Some(a), Some(w)) = (audio.get_untracked(), wave.get_untracked()) else {
            return;
        };
        let r = w.get_bounding_client_rect();
        let f = voice::seek_fraction(ev.client_x() as f64 - r.left(), r.width());
        let d = duration.get_untracked();
        if d > 0.0 {
            a.set_current_time(f * d);
            current.set(f * d);
        }
    };
    let label = attachment.filename.clone();
    view! {
        <div class="xv-player" role="group" aria-label=t!("composer.voice.message")>
            <audio
                node_ref=audio
                src=url
                preload="metadata"
                on:play=move |_| playing.set(true)
                on:pause=move |_| playing.set(false)
                on:ended=move |_| { playing.set(false); current.set(0.0); }
                on:timeupdate=move |ev| {
                    let a: web_sys::HtmlMediaElement = event_target(&ev);
                    if !dragging.get_value() { current.set(a.current_time()); }
                }
                on:loadedmetadata=move |ev| {
                    let a: web_sys::HtmlMediaElement = event_target(&ev);
                    let d = a.duration();
                    if d.is_finite() && d > 0.0 { duration.set(d); }
                }
            ></audio>
            <button type="button" class="xv-play" aria-label=move || if playing.get() { t!("composer.voice.pause") } else { t!("composer.voice.play") } on:click=toggle>
                {move || if playing.get() {
                    view! { <XIcon name=XIconName::Pause/> }.into_any()
                } else {
                    view! { <XIcon name=XIconName::Play/> }.into_any()
                }}
            </button>
            <div
                class="xv-wave"
                node_ref=wave
                role="slider"
                tabindex="0"
                aria-label=label
                aria-valuemin="0"
                aria-valuemax=move || format!("{:.0}", duration.get())
                aria-valuenow=move || format!("{:.0}", current.get())
                aria-valuetext=move || voice::fmt_duration(current.get())
                on:pointerdown=move |ev: web_sys::PointerEvent| {
                    dragging.set_value(true);
                    if let Some(w) = wave.get_untracked() { let _ = w.set_pointer_capture(ev.pointer_id()); }
                    seek(&ev);
                }
                on:pointermove=move |ev: web_sys::PointerEvent| if dragging.get_value() { seek(&ev) }
                on:pointerup=move |_| dragging.set_value(false)
                on:pointercancel=move |_| dragging.set_value(false)
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    let Some(a) = audio.get_untracked() else { return };
                    let step = match ev.key().as_str() { "ArrowRight" => 5.0, "ArrowLeft" => -5.0, _ => return };
                    ev.prevent_default();
                    let t = (a.current_time() + step).clamp(0.0, duration.get_untracked().max(0.0));
                    a.set_current_time(t);
                    current.set(t);
                }
            >
                {bars.into_iter().enumerate().map(|(i, b)| {
                    let h = 14.0 + b as f32 / 255.0 * 86.0;
                    let at = (i as f64 + 0.5) / n as f64;
                    view! { <i class=move || if at <= progress() { "on" } else { "" } style=format!("height:{h:.0}%")></i> }
                }).collect_view()}
            </div>
            <span class="xv-time">
                {move || if playing.get() || current.get() > 0.0 { voice::fmt_duration(current.get()) } else { voice::fmt_duration(duration.get()) }}
            </span>
            <button type="button" class="xv-rate" aria-label=t!("composer.voice.speed")
                on:click=move |_| {
                    let r = voice::next_rate(rate.get_untracked());
                    rate.set(r);
                    if let Some(a) = audio.get_untracked() { a.set_playback_rate(r); }
                }
            >{move || format!("{}×", rate.get())}</button>
        </div>
    }
}
