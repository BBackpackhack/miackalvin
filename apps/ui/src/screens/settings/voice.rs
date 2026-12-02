//! Voice & Video settings: devices, output volume, mic test ("Let's
//! check" loopback) with a live level meter, input mode (voice activity
//! with manual / automatic sensitivity, or push-to-talk with keybind
//! capture — a global shortcut on desktop), audio processing, camera
//! preview, soundboard and join sounds. Everything is stored in
//! [`VoicePrefs`] (synced via `UserSettings.extra`) through
//! `ctx.voice.update_prefs`, which also applies it to the engine.
//! Desktop only: the audio engine choice ("Use native audio engine", kept
//! per device) — see `logic::voice_engine`.

use crate::components::*;
use crate::logic::voice_engine::EngineReason;
use crate::logic::voice_settings::{AutoSensitivity, Keybind, VoicePrefs, meter_fraction, percent};
use crate::state::use_app;
use crate::t;
use crate::voice::{DeviceKind, InputMode, dom};
use leptos::prelude::*;
use std::time::Duration;

/// Level meter range (dBFS).
const METER_MIN: f32 = -80.0;
const METER_MAX: f32 = 0.0;

fn device_options(
    devices: &[crate::voice::DeviceInfo],
    kind: DeviceKind,
    fallback: &str,
) -> Vec<(String, String)> {
    let mut out = vec![(
        String::new(),
        t!("voice.settings.default_device").to_string(),
    )];
    let mut n = 0;
    for d in devices.iter().filter(|d| d.kind == kind) {
        if d.id.is_empty() || d.id == "default" || d.id == "communications" {
            continue;
        }
        n += 1;
        let label = if d.label.trim().is_empty() {
            format!("{fallback} {n}")
        } else {
            d.label.clone()
        };
        out.push((d.id.clone(), label));
    }
    out
}

#[component]
pub fn VoiceSettings() -> impl IntoView {
    let ctx = use_app();
    let prefs = ctx.voice.prefs;
    ctx.voice.engine().iter().for_each(|e| {
        use crate::voice::VoiceEngine;
        e.refresh_devices()
    });
    let pref = move |f: fn(&VoicePrefs) -> bool| Signal::derive(move || prefs.with(f));
    let devices = ctx.voice.devices;
    let inputs = move || {
        devices.with(|d| device_options(d, DeviceKind::AudioInput, t!("voice.settings.mic")))
    };
    let outputs = move || {
        devices.with(|d| device_options(d, DeviceKind::AudioOutput, t!("voice.settings.speaker")))
    };
    let cameras =
        move || devices.with(|d| device_options(d, DeviceKind::VideoInput, t!("voice.camera")));
    let input_value =
        Signal::derive(move || prefs.with(|p| p.input_device.clone().unwrap_or_default()));
    let output_value =
        Signal::derive(move || prefs.with(|p| p.output_device.clone().unwrap_or_default()));
    let camera_value =
        Signal::derive(move || prefs.with(|p| p.video_device.clone().unwrap_or_default()));
    let opt = |v: String| (!v.is_empty()).then_some(v);
    let vad_mode = move || prefs.with(|p| p.input_mode == InputMode::VoiceActivity);
    view! {
        <h1>{t!("settings.voice")}</h1>

        {crate::platform::is_desktop().then(|| view! { <EngineSettings/> })}

        <div class="settings-section card voice-settings">
            <div class="vs-devices">
                {move || view! { <Select label=t!("voice.settings.input") value=input_value options=inputs() on_change=move |v: String| ctx.voice.update_prefs(&ctx, |p| p.input_device = opt(v))/> }}
                {move || view! { <Select label=t!("voice.settings.output") value=output_value options=outputs() on_change=move |v: String| ctx.voice.update_prefs(&ctx, |p| p.output_device = opt(v))/> }}
            </div>
            <div class="field">
                <span class="field-label">{t!("voice.settings.output_volume")}</span>
                <Slider value=Signal::derive(move || prefs.with(|p| p.output_volume)) min=0.0 max=2.0 step=0.01 label=t!("voice.settings.output_volume") format=percent on_input=move |v: f32| ctx.voice.update_prefs(&ctx, |p| p.output_volume = v)/>
            </div>
            <MicCheck/>
        </div>

        <div class="settings-section">
            <h3>{t!("voice.settings.input_mode")}</h3>
            <div class="vs-modes" role="radiogroup" aria-label=t!("voice.settings.input_mode")>
                <button type="button" role="radio" class="vs-mode" aria-checked=move || if vad_mode() { "true" } else { "false" } on:click=move |_| ctx.voice.update_prefs(&ctx, |p| p.input_mode = InputMode::VoiceActivity)>
                    <span class="radio-dot" aria-hidden="true"></span>
                    <span><strong>{t!("voice.settings.vad")}</strong><small>{t!("voice.settings.vad_body")}</small></span>
                </button>
                <button type="button" role="radio" class="vs-mode" aria-checked=move || if vad_mode() { "false" } else { "true" } on:click=move |_| ctx.voice.update_prefs(&ctx, |p| p.input_mode = InputMode::PushToTalk)>
                    <span class="radio-dot" aria-hidden="true"></span>
                    <span><strong>{t!("voice.settings.ptt")}</strong><small>{t!("voice.settings.ptt_body")}</small></span>
                </button>
            </div>
            <Show when=move || !vad_mode()>
                <PttSettings/>
            </Show>
        </div>

        <div class="settings-section card">
            <h3>{t!("voice.settings.processing")}</h3>
            <SwitchRow title=t!("voice.settings.noise") description=t!("voice.settings.noise_body") checked=pref(|p| p.noise_suppression) on_toggle=move |v| ctx.voice.update_prefs(&ctx, |p| p.noise_suppression = v)/>
            <SwitchRow title=t!("voice.settings.echo") description=t!("voice.settings.echo_body") checked=pref(|p| p.echo_cancellation) disabled=Signal::derive(move || !ctx.voice.caps.get().echo_cancellation) on_toggle=move |v| ctx.voice.update_prefs(&ctx, |p| p.echo_cancellation = v)/>
            <Show when=move || !ctx.voice.caps.get().echo_cancellation>
                <p class="faint vs-hint">{t!("voice.settings.echo_native")}</p>
            </Show>
            <SwitchRow title=t!("voice.settings.agc") description=t!("voice.settings.agc_body") checked=pref(|p| p.auto_gain_control) on_toggle=move |v| ctx.voice.update_prefs(&ctx, |p| p.auto_gain_control = v)/>
        </div>

        <div class="settings-section card">
            <h3>{t!("voice.settings.video")}</h3>
            <Show when=move || !ctx.voice.caps.get().video>
                <p class="faint vs-hint">{t!("voice.settings.video_native")}</p>
            </Show>
            {move || view! { <Select label=t!("voice.camera") value=camera_value options=cameras() on_change=move |v: String| ctx.voice.update_prefs(&ctx, |p| p.video_device = opt(v))/> }}
            <CameraPreview/>
        </div>

        <div class="settings-section card">
            <h3>{t!("voice.settings.sounds")}</h3>
            <div class="field">
                <span class="field-label">{t!("voice.sb.volume")}</span>
                <Slider value=Signal::derive(move || prefs.with(|p| p.soundboard_volume)) min=0.0 max=1.0 step=0.01 label=t!("voice.sb.volume") format=percent on_input=move |v: f32| ctx.voice.update_prefs(&ctx, |p| p.soundboard_volume = v)/>
            </div>
            <SwitchRow title=t!("voice.sb.mute") description=t!("voice.settings.sb_mute_body") checked=pref(|p| p.soundboard_muted) on_toggle=move |v| ctx.voice.update_prefs(&ctx, |p| p.soundboard_muted = v)/>
            <SwitchRow title=t!("voice.settings.entry") description=t!("voice.settings.entry_body") checked=pref(|p| p.entry_sounds) on_toggle=move |v| ctx.voice.update_prefs(&ctx, |p| p.entry_sounds = v)/>
        </div>

        <div class="settings-section">
            <h3>{t!("voice.settings.reset")}</h3>
            <p class="faint">{t!("voice.settings.reset_body")}</p>
            <Button variant=Variant::DangerGhost on_click=move |_| {
                ctx.voice.update_prefs(&ctx, |p| {
                    *p = VoicePrefs {
                        user_volumes: std::mem::take(&mut p.user_volumes),
                        local_mutes: std::mem::take(&mut p.local_mutes),
                        soundboard_muted_users: std::mem::take(&mut p.soundboard_muted_users),
                        favourite_sounds: std::mem::take(&mut p.favourite_sounds),
                        ..VoicePrefs::default()
                    };
                });
                ctx.toaster.success(t!("voice.settings.reset_done"));
            }>{t!("voice.settings.reset")}</Button>
        </div>
    }
}

/// Desktop: which engine runs voice, and the "Use native audio engine"
/// switch (on and locked when the webview has no WebRTC).
#[component]
fn EngineSettings() -> impl IntoView {
    let ctx = use_app();
    let v = ctx.voice;
    let no_webrtc = move || v.engine_reason.get() == Some(EngineReason::NoWebRtc);
    view! {
        <div class="settings-section card vs-engine">
            <h3>{t!("voice.settings.engine")}</h3>
            <SwitchRow
                title=t!("voice.settings.native")
                description=t!("voice.settings.native_body")
                checked=Signal::derive(move || v.prefer_native.get() || no_webrtc())
                disabled=Signal::derive(no_webrtc)
                on_toggle=move |on| v.set_prefer_native(&ctx, on)
            />
            <p class="faint vs-hint vs-engine-status">{move || {
                if no_webrtc() {
                    t!("voice.settings.engine_no_webrtc")
                } else if v.is_native() {
                    t!("voice.settings.engine_native")
                } else {
                    t!("voice.settings.engine_web")
                }
            }}</p>
            <Show when=move || v.engine_swap_pending.get()>
                <p class="faint vs-hint">{t!("voice.settings.engine_pending")}</p>
            </Show>
            {move || v.audio_warning.get().map(|w| view! { <p class="vs-hint vs-engine-warning" role="status">{w}</p> })}
        </div>
    }
}

/// "Let's check" source: the webview's microphone, or — when voice runs on
/// the desktop's native engine — the native audio path a call would use.
enum Mic {
    Web(dom::MicMonitor),
    Native(crate::voice::native::NativeMicMonitor),
}

impl Mic {
    async fn start(
        native: bool,
        p: &crate::logic::voice_settings::VoicePrefs,
    ) -> Result<Self, String> {
        if native {
            crate::voice::native::NativeMicMonitor::start(p)
                .await
                .map(Mic::Native)
        } else {
            dom::MicMonitor::start(p).await.map(Mic::Web)
        }
    }
    fn level_db(&self) -> f32 {
        match self {
            Mic::Web(m) => m.level_db(),
            Mic::Native(m) => m.level_db(),
        }
    }
    fn set_loopback(&self, v: f32) {
        match self {
            Mic::Web(m) => m.set_loopback(v),
            Mic::Native(m) => m.set_loopback(v),
        }
    }
}

/// Sensitivity slider on top of a live level meter + "Let's check".
#[component]
fn MicCheck() -> impl IntoView {
    let ctx = use_app();
    let prefs = ctx.voice.prefs;
    let monitor = StoredValue::new_local(None::<Mic>);
    let testing = RwSignal::new(false);
    let starting = RwSignal::new(false);
    let local_level = RwSignal::new(-100.0f32);
    let local_auto = StoredValue::new(AutoSensitivity::new());
    let local_threshold = RwSignal::new(prefs.with_untracked(|p| p.vad_threshold_db));
    let timer = StoredValue::new(None::<IntervalHandle>);

    let stop = move || {
        if let Some(h) = timer.get_value() {
            h.clear();
        }
        timer.set_value(None);
        monitor.set_value(None);
        testing.set(false);
        local_level.set(-100.0);
    };
    let start = move || {
        if starting.get_untracked() {
            return;
        }
        starting.set(true);
        let p = prefs.get_untracked();
        let native = ctx.voice.is_native_untracked();
        leptos::task::spawn_local(async move {
            let res = Mic::start(native, &p).await;
            let _ = starting.try_set(false);
            match res {
                Ok(m) => {
                    m.set_loopback(p.output_volume);
                    if monitor.try_set_value(Some(m)).is_some() {
                        return; // unmounted meanwhile: dropping it stops the mic
                    }
                    testing.set(true);
                    local_auto.update_value(|a| a.reset());
                    ctx.voice.engine().iter().for_each(|e| {
                        use crate::voice::VoiceEngine;
                        e.refresh_devices()
                    });
                    let h = set_interval_with_handle(
                        move || {
                            let Some(level) = monitor
                                .try_with_value(|m| m.as_ref().map(|m| m.level_db()))
                                .flatten()
                            else {
                                return;
                            };
                            local_level.set(level);
                            let t = local_auto
                                .try_update_value(|a| a.feed(level, 50.0))
                                .unwrap_or(level);
                            if prefs.with_untracked(|p| p.auto_sensitivity) {
                                local_threshold.set(t);
                            }
                        },
                        Duration::from_millis(50),
                    )
                    .ok();
                    timer.set_value(h);
                }
                Err(e) => {
                    use crate::logic::voice_media::{
                        MediaSource, classify_media_error, media_error_keys,
                    };
                    let (title, body) = media_error_keys(
                        MediaSource::Microphone,
                        classify_media_error(MediaSource::Microphone, &e),
                    );
                    ctx.toaster
                        .error(crate::i18n::tr(title), crate::i18n::tr(body));
                }
            }
        });
    };
    on_cleanup(move || {
        if let Some(h) = timer.try_get_value().flatten() {
            h.clear();
        }
        let _ = monitor.try_set_value(None);
    });
    // Restart the test when the device or processing changes.
    Effect::new(move |prev: Option<(Option<String>, bool, bool, bool)>| {
        let key = prefs.with(|p| {
            (
                p.input_device.clone(),
                p.noise_suppression,
                p.echo_cancellation,
                p.auto_gain_control,
            )
        });
        if prev.is_some_and(|p| p != key) && testing.get_untracked() {
            stop();
            start();
        }
        key
    });
    // Loopback follows the output volume.
    Effect::new(move |_| {
        let v = prefs.with(|p| p.output_volume);
        monitor.with_value(|m| {
            if let Some(m) = m {
                m.set_loopback(v);
            }
        });
    });

    let in_call = move || {
        ctx.voice.media_state.get() != crate::voice::MediaState::Idle && ctx.voice.is_joined()
    };
    let level = move || {
        if testing.get() {
            local_level.get()
        } else if in_call() {
            ctx.voice.input_level.get()
        } else {
            -100.0
        }
    };
    let auto = Signal::derive(move || prefs.with(|p| p.auto_sensitivity));
    let threshold = move || {
        if !auto.get() {
            prefs.with(|p| p.vad_threshold_db)
        } else if testing.get() {
            local_threshold.get()
        } else {
            ctx.voice.vad_threshold.get()
        }
    };
    let ptt = move || prefs.with(|p| p.input_mode == InputMode::PushToTalk);
    let meter_style = move || {
        let l = meter_fraction(level(), METER_MIN, METER_MAX) * 100.0;
        let th = meter_fraction(threshold(), METER_MIN, METER_MAX) * 100.0;
        format!("--level:{l:.1}%;--threshold:{th:.1}%")
    };
    let open = move || ptt() || level() >= threshold();
    view! {
        <div class="vs-mic">
            <div class="vs-mic-head">
                <span class="field-label">{t!("voice.settings.sensitivity")}</span>
                <Show when=move || !ptt()>
                    <label class="vs-auto">
                        <Switch checked=auto label=t!("voice.settings.auto_sensitivity") on_toggle=move |v| ctx.voice.update_prefs(&ctx, |p| p.auto_sensitivity = v)/>
                        <span>{t!("voice.settings.auto_sensitivity")}</span>
                    </label>
                </Show>
            </div>
            <div class=move || format!("vu{}{}", if open() { " open" } else { "" }, if auto.get() || ptt() { " auto" } else { "" }) style=meter_style>
                <div class="vu-fill" aria-hidden="true"></div>
                <div class="vu-threshold" aria-hidden="true"></div>
                <input
                    type="range"
                    class="vu-range"
                    aria-label=t!("voice.settings.sensitivity")
                    // Same scale as the meter so the thumb sits on the marker;
                    // `VoicePrefs::sanitized` clamps to the usable range.
                    min=METER_MIN.to_string()
                    max=METER_MAX.to_string()
                    step="1"
                    disabled=move || auto.get() || ptt()
                    prop:value=move || threshold().round().to_string()
                    on:input=move |ev| {
                        if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                            ctx.voice.update_prefs(&ctx, |p| p.vad_threshold_db = v);
                        }
                    }
                />
            </div>
            <div class="vs-mic-foot">
                <span class="faint">{move || if testing.get() || in_call() {
                    format!("{:.0} dB · {} {:.0} dB", level().max(METER_MIN), t!("voice.settings.threshold"), threshold())
                } else {
                    t!("voice.settings.meter_idle").to_string()
                }}</span>
                <div class="spacer"></div>
                {move || if testing.get() {
                    view! { <Button variant=Variant::Secondary icon=IconName::X on_click=move |_| stop()>{t!("voice.settings.stop_check")}</Button> }.into_any()
                } else {
                    view! { <Button icon=IconName::Mic loading=starting on_click=move |_| start()>{t!("voice.settings.check")}</Button> }.into_any()
                }}
            </div>
            <Show when=move || testing.get()>
                <p class="faint vs-hint">{t!("voice.settings.check_hint")}</p>
            </Show>
        </div>
    }
}

/// Push-to-talk keybind capture and release delay.
#[component]
fn PttSettings() -> impl IntoView {
    let ctx = use_app();
    let prefs = ctx.voice.prefs;
    let recording = ctx.voice.recording_key;
    let mac = crate::platform::is_mac();
    let desktop = crate::platform::is_desktop();
    let label = move || {
        if recording.get() {
            t!("voice.settings.ptt_recording").to_string()
        } else {
            prefs
                .with(|p| p.ptt_key.as_ref().map(|k| k.label(mac)))
                .unwrap_or_else(|| t!("voice.settings.ptt_none").to_string())
        }
    };
    let stop = move || recording.set(false);
    on_cleanup(move || {
        let _ = recording.try_set(false);
    });
    let conflict = move || {
        prefs.with(|p| {
            p.ptt_key
                .as_ref()
                .is_some_and(Keybind::conflicts_with_typing)
        })
    };
    view! {
        <div class="card vs-ptt">
            <div class="row" style="gap:12px;flex-wrap:wrap;align-items:center">
                <span class="field-label grow">{t!("voice.settings.ptt_key")}</span>
                <button
                    type="button"
                    class=move || if recording.get() { "keybind-capture recording" } else { "keybind-capture" }
                    aria-live="polite"
                    on:click=move |_| recording.update(|r| *r = !*r)
                    on:blur=move |_| stop()
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        if !recording.get_untracked() {
                            return;
                        }
                        ev.prevent_default();
                        ev.stop_propagation();
                        if ev.key() == "Escape" {
                            stop();
                            return;
                        }
                        if let Some(k) = Keybind::from_event(&ev.code(), ev.ctrl_key(), ev.alt_key(), ev.shift_key(), ev.meta_key()) {
                            ctx.voice.update_prefs(&ctx, |p| p.ptt_key = Some(k));
                            stop();
                        }
                    }
                >
                    <Icon name=IconName::Keyboard class="icon-sm"/>
                    <span>{label}</span>
                </button>
                <Show when=move || prefs.with(|p| p.ptt_key.is_some())>
                    <IconButton icon=IconName::X label=t!("voice.settings.ptt_clear") small=true on_click=move |_| ctx.voice.update_prefs(&ctx, |p| p.ptt_key = None)/>
                </Show>
            </div>
            <p class="faint vs-hint">{if desktop { t!("voice.settings.ptt_desktop") } else { t!("voice.settings.ptt_web") }}</p>
            <Show when=conflict>
                <p class="faint vs-hint">{t!("voice.settings.ptt_typing")}</p>
            </Show>
            <div class="field">
                <span class="field-label">{t!("voice.settings.ptt_release")}</span>
                <Slider
                    value=Signal::derive(move || prefs.with(|p| p.ptt_release_ms as f32))
                    min=0.0 max=1000.0 step=10.0
                    label=t!("voice.settings.ptt_release")
                    format=|v| format!("{} ms", v.round() as i32)
                    on_input=move |v: f32| ctx.voice.update_prefs(&ctx, |p| p.ptt_release_ms = v.round().max(0.0) as u32)
                />
            </div>
        </div>
    }
}

/// Camera preview with the selected device.
#[component]
fn CameraPreview() -> impl IntoView {
    let ctx = use_app();
    let prefs = ctx.voice.prefs;
    let stream = StoredValue::new_local(None::<web_sys::MediaStream>);
    let on = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let video = NodeRef::<leptos::html::Video>::new();
    let stop = move || {
        if let Some(Some(s)) = stream.try_get_value() {
            dom::stop_stream(&s);
        }
        let _ = stream.try_set_value(None);
        if let Some(v) = video.get_untracked() {
            dom::attach_stream(&v, None);
        }
        on.set(false);
    };
    let start = move || {
        busy.set(true);
        let device = prefs.with_untracked(|p| p.video_device.clone());
        leptos::task::spawn_local(async move {
            let res = dom::open_camera(device).await;
            let _ = busy.try_set(false);
            match res {
                Ok(s) => {
                    if stream.try_set_value(Some(s.clone())).is_some() {
                        dom::stop_stream(&s);
                        return;
                    }
                    on.set(true);
                    if let Some(v) = video.get_untracked() {
                        dom::attach_stream(&v, Some(&s));
                    }
                    ctx.voice.engine().iter().for_each(|e| {
                        use crate::voice::VoiceEngine;
                        e.refresh_devices()
                    });
                }
                Err(e) => {
                    use crate::logic::voice_media::{
                        MediaSource, classify_media_error, media_error_keys,
                    };
                    let (title, body) = media_error_keys(
                        MediaSource::Camera,
                        classify_media_error(MediaSource::Camera, &e),
                    );
                    ctx.toaster
                        .error(crate::i18n::tr(title), crate::i18n::tr(body));
                }
            }
        });
    };
    on_cleanup(move || {
        if let Some(Some(s)) = stream.try_get_value() {
            dom::stop_stream(&s);
        }
    });
    Effect::new(move |prev: Option<Option<String>>| {
        let dev = prefs.with(|p| p.video_device.clone());
        if prev.is_some_and(|p| p != dev) && on.get_untracked() {
            stop();
            start();
        }
        dev
    });
    view! {
        <div class="vs-camera">
            <div class=move || if on.get() { "vs-camera-frame on" } else { "vs-camera-frame" }>
                <video node_ref=video class="mirror" autoplay=true playsinline=true prop:muted=true aria-label=t!("voice.settings.preview")></video>
                <Show when=move || !on.get()>
                    <div class="vs-camera-off"><Icon name=IconName::Video class="icon-lg"/></div>
                </Show>
            </div>
            {move || if on.get() {
                view! { <Button variant=Variant::Secondary icon=IconName::X on_click=move |_| stop()>{t!("voice.settings.stop_video")}</Button> }.into_any()
            } else {
                view! { <Button icon=IconName::Video loading=busy on_click=move |_| start()>{t!("voice.settings.test_video")}</Button> }.into_any()
            }}
        </div>
    }
}
