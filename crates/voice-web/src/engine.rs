//! The browser engine: `RTCPeerConnection` + WebAudio.
//!
//! All state lives in one `Rc<RefCell<State>>`. Negotiation and capture run
//! sequentially in one `spawn_local` worker per session (ops queue), so SDP
//! operations never interleave; event handlers (ontrack, ICE, timers) only
//! touch state synchronously. No `RefCell` borrow is held across an `await`.

use crate::media::{self, CAMERA_LAYERS, MicConstraints};
use crate::negotiation::Negotiator;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use js_sys::{Array, Function, Reflect, Uint8Array};
use miackalvin_voice_api::tracks::{RemoteTracks, TrackChange, is_audio};
use miackalvin_voice_api::vad::{TransmitGate, Vad, rms_db};
use miackalvin_voice_api::{
    AudioSettings, ConnectionState, DeviceInfo, DeviceKind, EngineEvent, EngineEventSender,
    JoinOptions, TrackInfo, TrackKind, UserId, VoiceSignal, VoiceStats, clamp_volume,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AnalyserNode, AudioBuffer, AudioContext, DisplayMediaStreamConstraints, GainNode,
    HtmlAudioElement, MediaDeviceInfo, MediaDeviceKind, MediaStream, MediaStreamAudioSourceNode,
    MediaStreamConstraints, MediaStreamTrack, MediaTrackConstraints, RtcBundlePolicy,
    RtcConfiguration, RtcIceCandidateInit, RtcIceServer, RtcPeerConnection,
    RtcPeerConnectionIceEvent, RtcPeerConnectionState, RtcRtpEncodingParameters, RtcRtpTransceiver,
    RtcRtpTransceiverDirection, RtcRtpTransceiverInit, RtcSdpType, RtcSessionDescriptionInit,
    RtcTrackEvent,
};

/// Max soundboard clip size accepted for decoding.
const MAX_CLIP_BYTES: usize = 8 * 1024 * 1024;
const GATE_INTERVAL_MS: i32 = 20;
const STATS_INTERVAL_MS: i32 = 1000;

pub(crate) type Shared = Rc<RefCell<State>>;

pub(crate) enum Op {
    Start,
    Signal(VoiceSignal),
    StartVideo(Option<String>),
    StopVideo,
    StartScreen(bool),
    StopScreen,
    ReplaceMic,
}

struct Mic {
    stream: MediaStream,
    /// Sent track (gated with `enabled`).
    track: MediaStreamTrack,
    /// Independent clone feeding the analyser (gating must not blind the VAD).
    analysis: MediaStreamTrack,
    analyser: AnalyserNode,
    source: MediaStreamAudioSourceNode,
}

struct LocalMedia {
    transceiver: RtcRtpTransceiver,
    tracks: Vec<MediaStreamTrack>,
}

struct RemoteAudio {
    element: HtmlAudioElement,
    source: MediaStreamAudioSourceNode,
    gain: GainNode,
}

struct RemoteMedia {
    user: UserId,
    kind: TrackKind,
    stream: MediaStream,
    audio: Option<RemoteAudio>,
}

pub(crate) struct Session {
    generation: u64,
    me: UserId,
    pc: RtcPeerConnection,
    ctx: AudioContext,
    master: GainNode,
    ops: UnboundedSender<Op>,
    negotiator: Negotiator,
    mic: Option<Mic>,
    mic_transceiver: Option<RtcRtpTransceiver>,
    camera: Option<LocalMedia>,
    screen_video: Option<LocalMedia>,
    screen_audio: Option<LocalMedia>,
    tracks: RemoteTracks,
    incoming: HashMap<String, MediaStreamTrack>,
    remote: HashMap<String, RemoteMedia>,
    transmitting: bool,
    level_buf: Vec<f32>,
    intervals: Vec<i32>,
    handlers: Vec<Closure<dyn FnMut(JsValue)>>,
    /// Keeps the interval callbacks alive.
    _timers: Vec<Closure<dyn FnMut()>>,
}

pub(crate) struct State {
    pub(crate) events: EngineEventSender,
    pub(crate) settings: AudioSettings,
    pub(crate) gate: TransmitGate,
    pub(crate) vad: Vad,
    pub(crate) volumes: HashMap<UserId, f32>,
    pub(crate) stats: VoiceStats,
    pub(crate) session: Option<Session>,
    pub(crate) generation: u64,
}

impl State {
    pub(crate) fn new(events: EngineEventSender) -> Self {
        Self {
            events,
            settings: AudioSettings::default(),
            gate: TransmitGate::default(),
            vad: Vad::default(),
            volumes: HashMap::new(),
            stats: VoiceStats::default(),
            session: None,
            generation: 0,
        }
    }

    pub(crate) fn emit(&self, e: EngineEvent) {
        let _ = self.events.unbounded_send(e);
    }

    pub(crate) fn queue(&self, op: Op) {
        if let Some(s) = &self.session {
            let _ = s.ops.unbounded_send(op);
        }
    }

    /// Output gain: 0 while deafened.
    pub(crate) fn apply_master_gain(&self) {
        if let Some(s) = &self.session {
            let v = if self.gate.deafened {
                0.0
            } else {
                clamp_volume(self.settings.output_volume)
            };
            s.master.gain().set_value(v);
        }
    }

    /// Apply mute / deafen / push-to-talk changes immediately (VAD mode is
    /// re-evaluated on the next gate tick).
    pub(crate) fn apply_gate_now(&mut self) {
        let gate = self.gate;
        let Some(s) = self.session.as_mut() else {
            return;
        };
        let Some(mic) = &s.mic else {
            return;
        };
        let should = if gate.muted || gate.deafened {
            false
        } else if gate.mode == miackalvin_voice_api::InputMode::PushToTalk {
            gate.ptt_active
        } else {
            s.transmitting
        };
        if should != s.transmitting {
            mic.track.set_enabled(should);
            s.transmitting = should;
            let _ = self
                .events
                .unbounded_send(EngineEvent::LocalSpeaking(should));
        }
    }

    pub(crate) fn set_user_volume(&mut self, user: UserId, v: f32) {
        let v = clamp_volume(v);
        self.volumes.insert(user, v);
        if let Some(s) = &self.session {
            for r in s.remote.values().filter(|r| r.user == user) {
                if let Some(a) = &r.audio {
                    a.gain.gain().set_value(v);
                }
            }
        }
    }

    fn try_attach(&mut self, mid: &str) {
        let State {
            session,
            volumes,
            events,
            stats,
            ..
        } = self;
        let Some(s) = session.as_mut() else {
            return;
        };
        if s.remote.contains_key(mid) {
            return;
        }
        let (Some(track), Some(info)) = (s.incoming.get(mid), s.tracks.get(mid)) else {
            return;
        };
        let Ok(stream) = MediaStream::new_with_tracks(&Array::of1(track)) else {
            return;
        };
        let audio = if is_audio(info.kind) {
            match remote_audio(
                &s.ctx,
                &s.master,
                &stream,
                volumes.get(&info.user_id).copied().unwrap_or(1.0),
            ) {
                Ok(a) => Some(a),
                Err(e) => {
                    let _ = events
                        .unbounded_send(EngineEvent::Error(format!("remote audio: {}", js_err(e))));
                    None
                }
            }
        } else {
            None
        };
        let (user_id, kind) = (info.user_id, info.kind);
        s.remote.insert(
            mid.to_string(),
            RemoteMedia {
                user: user_id,
                kind,
                stream,
                audio,
            },
        );
        stats.remote_tracks = s.remote.len();
        let _ = events.unbounded_send(EngineEvent::RemoteTrackAdded { user_id, kind });
    }

    fn detach(&mut self, mid: &str) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        if let Some(r) = s.remote.remove(mid) {
            if let Some(a) = r.audio {
                teardown_remote_audio(&a);
            }
            self.stats.remote_tracks = s.remote.len();
            self.emit(EngineEvent::RemoteTrackRemoved {
                user_id: r.user,
                kind: r.kind,
            });
        }
    }

    fn apply_track_map(&mut self, tracks: Vec<TrackInfo>) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        let changes = s.tracks.apply(tracks, Some(s.me));
        for c in changes {
            match c {
                TrackChange::Removed(t) => self.detach(&t.mid),
                TrackChange::Added(t) => self.try_attach(&t.mid),
            }
        }
    }

    /// One VAD/gating step (called every 20 ms).
    fn gate_tick(&mut self) {
        let State {
            session,
            gate,
            vad,
            events,
            stats,
            ..
        } = self;
        let Some(s) = session.as_mut() else {
            return;
        };
        let Session {
            mic,
            level_buf,
            transmitting,
            ..
        } = s;
        let Some(mic) = mic.as_ref() else {
            return;
        };
        mic.analyser.get_float_time_domain_data(level_buf);
        let level = rms_db(level_buf);
        let voice = vad.process(level);
        let tx = gate.transmit(voice);
        if tx != *transmitting {
            mic.track.set_enabled(tx);
            *transmitting = tx;
            let _ = events.unbounded_send(EngineEvent::LocalSpeaking(tx));
        }
        stats.input_level_db = level;
        stats.transmitting = tx;
    }

    /// Local tracks declared to the SFU (mid → kind).
    fn declarations(&self) -> Vec<TrackInfo> {
        let Some(s) = &self.session else {
            return vec![];
        };
        let mut out = vec![];
        let mut push = |t: Option<&RtcRtpTransceiver>, kind: TrackKind| {
            if let Some(mid) = t.and_then(|t| t.mid()) {
                out.push(TrackInfo {
                    mid,
                    user_id: s.me,
                    kind,
                });
            }
        };
        push(s.mic_transceiver.as_ref(), TrackKind::Audio);
        push(s.camera.as_ref().map(|c| &c.transceiver), TrackKind::Video);
        push(
            s.screen_video.as_ref().map(|c| &c.transceiver),
            TrackKind::ScreenVideo,
        );
        push(
            s.screen_audio.as_ref().map(|c| &c.transceiver),
            TrackKind::ScreenAudio,
        );
        out
    }

    /// Tear the session down; returns true if there was one.
    pub(crate) fn close_session(&mut self) -> bool {
        let Some(mut s) = self.session.take() else {
            return false;
        };
        s.pc.set_ontrack(None);
        s.pc.set_onicecandidate(None);
        s.pc.set_onconnectionstatechange(None);
        s.pc.close();
        if let Some(w) = web_sys::window() {
            for id in s.intervals.drain(..) {
                w.clear_interval_with_handle(id);
            }
        }
        if let Some(m) = s.mic.take() {
            m.track.stop();
            m.analysis.stop();
            let _ = m.source.disconnect();
            for t in m.stream.get_tracks().iter() {
                if let Ok(t) = t.dyn_into::<MediaStreamTrack>() {
                    t.stop();
                }
            }
        }
        for lm in [
            s.camera.take(),
            s.screen_video.take(),
            s.screen_audio.take(),
        ]
        .into_iter()
        .flatten()
        {
            for t in &lm.tracks {
                t.set_onended(None);
                t.stop();
            }
        }
        for (_, r) in s.remote.drain() {
            if let Some(a) = &r.audio {
                teardown_remote_audio(a);
            }
            self.emit(EngineEvent::RemoteTrackRemoved {
                user_id: r.user,
                kind: r.kind,
            });
        }
        let _ = s.ctx.close();
        if s.transmitting {
            self.emit(EngineEvent::LocalSpeaking(false));
        }
        self.stats = VoiceStats {
            state: ConnectionState::Closed,
            ..Default::default()
        };
        self.emit(EngineEvent::ConnectionState(ConnectionState::Closed));
        true
    }
}

fn remote_audio(
    ctx: &AudioContext,
    master: &GainNode,
    stream: &MediaStream,
    volume: f32,
) -> Result<RemoteAudio, JsValue> {
    // Chrome only feeds remote WebRTC audio into WebAudio while the stream
    // is attached to a media element; keep a muted one.
    let element = HtmlAudioElement::new()?;
    element.set_muted(true);
    element.set_autoplay(true);
    element.set_src_object(Some(stream));
    if let Ok(p) = element.play() {
        drop(p);
    }
    let source = ctx.create_media_stream_source(stream)?;
    let gain = ctx.create_gain()?;
    gain.gain().set_value(clamp_volume(volume));
    source.connect_with_audio_node(&gain)?;
    gain.connect_with_audio_node(master)?;
    Ok(RemoteAudio {
        element,
        source,
        gain,
    })
}

fn teardown_remote_audio(a: &RemoteAudio) {
    let _ = a.source.disconnect();
    let _ = a.gain.disconnect();
    a.element.set_src_object(None);
}

/// Human-readable message for a JS error value.
pub(crate) fn js_err(e: JsValue) -> String {
    if let Some(s) = e.as_string() {
        return s;
    }
    let name = Reflect::get(&e, &"name".into())
        .ok()
        .and_then(|v| v.as_string());
    let msg = Reflect::get(&e, &"message".into())
        .ok()
        .and_then(|v| v.as_string());
    match (name, msg) {
        (Some(n), Some(m)) => format!("{n}: {m}"),
        (None, Some(m)) => m,
        (Some(n), None) => n,
        (None, None) => format!("{e:?}"),
    }
}

fn session_alive(shared: &Shared, generation: u64) -> bool {
    shared
        .borrow()
        .session
        .as_ref()
        .is_some_and(|s| s.generation == generation)
}

fn with_session<R>(
    shared: &Shared,
    generation: u64,
    f: impl FnOnce(&mut Session) -> R,
) -> Option<R> {
    let mut st = shared.borrow_mut();
    st.session
        .as_mut()
        .filter(|s| s.generation == generation)
        .map(f)
}

fn emit(shared: &Shared, e: EngineEvent) {
    shared.borrow().emit(e);
}

fn media_devices() -> Result<web_sys::MediaDevices, JsValue> {
    web_sys::window()
        .ok_or_else(|| JsValue::from_str("no window"))?
        .navigator()
        .media_devices()
}

/// Create the peer connection and audio graph for a new session.
pub(crate) fn create_session(
    shared: &Shared,
    opts: &JoinOptions,
    generation: u64,
) -> Result<UnboundedReceiver<Op>, JsValue> {
    let cfg = RtcConfiguration::new();
    let servers = Array::new();
    for s in &opts.ice_servers {
        let srv = RtcIceServer::new();
        let urls = Array::new();
        for u in &s.urls {
            urls.push(&JsValue::from_str(u));
        }
        srv.set_urls_str_sequence(&urls);
        if let Some(u) = &s.username {
            srv.set_username(u);
        }
        if let Some(c) = &s.credential {
            srv.set_credential(c);
        }
        servers.push(&srv);
    }
    cfg.set_ice_servers(&servers);
    cfg.set_bundle_policy(RtcBundlePolicy::MaxBundle);
    let pc = RtcPeerConnection::new_with_configuration(&cfg)?;
    let ctx = AudioContext::new()?;
    let _ = ctx.resume();
    let master = ctx.create_gain()?;
    master.connect_with_audio_node(&ctx.destination())?;
    let (ops, rx) = unbounded();
    let weak = Rc::downgrade(shared);

    let mut handlers: Vec<Closure<dyn FnMut(JsValue)>> = vec![];
    // Remote tracks.
    let w = weak.clone();
    let ontrack = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
        let Some(rc) = w.upgrade() else { return };
        let Ok(ev) = ev.dyn_into::<RtcTrackEvent>() else {
            return;
        };
        let Some(mid) = ev.transceiver().mid() else {
            return;
        };
        let mut st = rc.borrow_mut();
        if let Some(s) = st.session.as_mut() {
            s.incoming.insert(mid.clone(), ev.track());
            // A recycled mid gets a fresh track: rebuild its media.
            if s.remote.contains_key(&mid) {
                st.detach(&mid);
            }
        }
        st.try_attach(&mid);
    });
    pc.set_ontrack(Some(ontrack.as_ref().unchecked_ref()));
    handlers.push(ontrack);
    // Trickle ICE to the SFU.
    let w = weak.clone();
    let onice = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
        let Some(rc) = w.upgrade() else { return };
        let Ok(ev) = ev.dyn_into::<RtcPeerConnectionIceEvent>() else {
            return;
        };
        let sig = match ev.candidate() {
            Some(c) => VoiceSignal::Candidate {
                candidate: c.candidate(),
                sdp_mid: c.sdp_mid(),
            },
            None => VoiceSignal::Candidate {
                candidate: String::new(),
                sdp_mid: None,
            },
        };
        rc.borrow().emit(EngineEvent::Signal(sig));
    });
    pc.set_onicecandidate(Some(onice.as_ref().unchecked_ref()));
    handlers.push(onice);
    // Connection state.
    let w = weak.clone();
    let onstate = Closure::<dyn FnMut(JsValue)>::new(move |_ev: JsValue| {
        let Some(rc) = w.upgrade() else { return };
        let mut st = rc.borrow_mut();
        let Some(s) = st.session.as_ref() else { return };
        let state = match s.pc.connection_state() {
            RtcPeerConnectionState::New | RtcPeerConnectionState::Connecting => {
                ConnectionState::Connecting
            }
            RtcPeerConnectionState::Connected => ConnectionState::Connected,
            RtcPeerConnectionState::Disconnected => ConnectionState::Disconnected,
            RtcPeerConnectionState::Failed => ConnectionState::Failed,
            RtcPeerConnectionState::Closed => ConnectionState::Closed,
            _ => ConnectionState::Connecting,
        };
        if st.stats.state != state {
            st.stats.state = state;
            st.emit(EngineEvent::ConnectionState(state));
        }
    });
    pc.set_onconnectionstatechange(Some(onstate.as_ref().unchecked_ref()));
    handlers.push(onstate);

    // Timers: VAD gate and stats.
    let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
    let mut timers: Vec<Closure<dyn FnMut()>> = vec![];
    let mut intervals = vec![];
    let w = weak.clone();
    let gate = Closure::<dyn FnMut()>::new(move || {
        if let Some(rc) = w.upgrade() {
            rc.borrow_mut().gate_tick();
        }
    });
    intervals.push(
        window.set_interval_with_callback_and_timeout_and_arguments_0(
            gate.as_ref().unchecked_ref(),
            GATE_INTERVAL_MS,
        )?,
    );
    timers.push(gate);
    let w = weak;
    let stats = Closure::<dyn FnMut()>::new(move || {
        if let Some(rc) = w.upgrade() {
            spawn_local(collect_stats(rc, generation));
        }
    });
    intervals.push(
        window.set_interval_with_callback_and_timeout_and_arguments_0(
            stats.as_ref().unchecked_ref(),
            STATS_INTERVAL_MS,
        )?,
    );
    timers.push(stats);

    let mut st = shared.borrow_mut();
    st.session = Some(Session {
        generation,
        me: opts.user_id,
        pc,
        ctx,
        master,
        ops,
        negotiator: Negotiator::new(),
        mic: None,
        mic_transceiver: None,
        camera: None,
        screen_video: None,
        screen_audio: None,
        tracks: RemoteTracks::new(),
        incoming: HashMap::new(),
        remote: HashMap::new(),
        transmitting: false,
        level_buf: vec![0.0; 1024],
        intervals,
        handlers,
        _timers: timers,
    });
    st.stats = VoiceStats {
        state: ConnectionState::Connecting,
        ..Default::default()
    };
    st.apply_master_gain();
    st.emit(EngineEvent::ConnectionState(ConnectionState::Connecting));
    Ok(rx)
}

/// Sequential per-session worker.
pub(crate) async fn worker(shared: Shared, mut rx: UnboundedReceiver<Op>, generation: u64) {
    while let Some(op) = rx.next().await {
        if !session_alive(&shared, generation) {
            break;
        }
        let res = match op {
            Op::Start => start(&shared, generation).await,
            Op::Signal(sig) => signal(&shared, generation, sig).await,
            Op::StartVideo(dev) => start_video(&shared, generation, dev).await,
            Op::StopVideo => stop_local(&shared, generation, TrackKind::Video).await,
            Op::StartScreen(audio) => start_screen(&shared, generation, audio).await,
            Op::StopScreen => stop_local(&shared, generation, TrackKind::ScreenVideo).await,
            Op::ReplaceMic => replace_mic(&shared, generation).await,
        };
        if let Err(e) = res {
            emit(&shared, EngineEvent::Error(js_err(e)));
        }
    }
}

fn mic_constraints(c: &MicConstraints) -> MediaStreamConstraints {
    let a = MediaTrackConstraints::new();
    a.set_echo_cancellation_bool(c.echo_cancellation);
    a.set_noise_suppression_bool(c.noise_suppression);
    a.set_auto_gain_control_bool(c.auto_gain_control);
    if let Some(d) = &c.device_id {
        a.set_device_id_str(d);
    }
    let cons = MediaStreamConstraints::new();
    cons.set_audio_media_track_constraints(&a);
    cons
}

async fn get_mic(shared: &Shared, generation: u64) -> Result<Mic, JsValue> {
    let constraints = MicConstraints::from_settings(&shared.borrow().settings);
    let stream: MediaStream = JsFuture::from(
        media_devices()?.get_user_media_with_constraints(&mic_constraints(&constraints))?,
    )
    .await?
    .dyn_into()?;
    let track: MediaStreamTrack = stream
        .get_audio_tracks()
        .get(0)
        .dyn_into()
        .map_err(|_| JsValue::from_str("no microphone track"))?;
    let ctx = with_session(shared, generation, |s| s.ctx.clone())
        .ok_or_else(|| JsValue::from_str("session closed"))?;
    // JS `MediaStreamTrack.clone()`: an independent track for the analyser.
    let analysis = track.clone();
    let analysis_stream = MediaStream::new_with_tracks(&Array::of1(&analysis))?;
    let source = ctx.create_media_stream_source(&analysis_stream)?;
    let analyser = ctx.create_analyser()?;
    analyser.set_fft_size(1024);
    source.connect_with_audio_node(&analyser)?;
    track.set_enabled(false);
    Ok(Mic {
        stream,
        track,
        analysis,
        analyser,
        source,
    })
}

async fn start(shared: &Shared, generation: u64) -> Result<(), JsValue> {
    let mic = get_mic(shared, generation).await;
    let pc = with_session(shared, generation, |s| s.pc.clone())
        .ok_or_else(|| JsValue::from_str("session closed"))?;
    match mic {
        Ok(mic) => {
            let init = RtcRtpTransceiverInit::new();
            init.set_direction(RtcRtpTransceiverDirection::Sendonly);
            init.set_streams(&Array::of1(&mic.stream));
            let t = pc.add_transceiver_with_media_stream_track_and_init(&mic.track, &init);
            with_session(shared, generation, |s| {
                s.mic_transceiver = Some(t);
                s.mic = Some(mic);
            });
            emit(shared, EngineEvent::LocalTrackStarted(TrackKind::Audio));
        }
        Err(e) => {
            emit(
                shared,
                EngineEvent::Error(format!("microphone: {}", js_err(e))),
            );
            // Listen-only: a receive-only m-line keeps the offer valid.
            let init = RtcRtpTransceiverInit::new();
            init.set_direction(RtcRtpTransceiverDirection::Recvonly);
            pc.add_transceiver_with_str_and_init("audio", &init);
        }
    }
    negotiate(shared, generation).await
}

/// Create and send an offer (or queue one if an offer is in flight).
async fn negotiate(shared: &Shared, generation: u64) -> Result<(), JsValue> {
    let Some((pc, go)) = with_session(shared, generation, |s| {
        (s.pc.clone(), s.negotiator.want_offer())
    }) else {
        return Ok(());
    };
    if !go {
        return Ok(());
    }
    with_session(shared, generation, |s| s.negotiator.offer_sent());
    let result: Result<String, JsValue> = async {
        let offer = JsFuture::from(pc.create_offer()).await?;
        let sdp = Reflect::get(&offer, &"sdp".into())?
            .as_string()
            .ok_or_else(|| JsValue::from_str("offer without sdp"))?;
        let init = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
        init.set_sdp(&sdp);
        JsFuture::from(pc.set_local_description(&init)).await?;
        Ok(pc.local_description().map(|d| d.sdp()).unwrap_or(sdp))
    }
    .await;
    match result {
        Ok(sdp) => {
            if !session_alive(shared, generation) {
                return Ok(());
            }
            let st = shared.borrow();
            // Declarations first so the SFU labels our tracks correctly.
            st.emit(EngineEvent::Signal(VoiceSignal::TrackMap {
                tracks: st.declarations(),
            }));
            st.emit(EngineEvent::Signal(VoiceSignal::Offer { sdp }));
            Ok(())
        }
        Err(e) => {
            with_session(shared, generation, |s| s.negotiator.offer_failed());
            Err(e)
        }
    }
}

async fn signal(shared: &Shared, generation: u64, sig: VoiceSignal) -> Result<(), JsValue> {
    match sig {
        VoiceSignal::Answer { sdp } => {
            let Some((pc, ok)) = with_session(shared, generation, |s| {
                (s.pc.clone(), s.negotiator.accept_answer())
            }) else {
                return Ok(());
            };
            if !ok {
                return Ok(());
            }
            let init = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
            init.set_sdp(&sdp);
            let res = JsFuture::from(pc.set_remote_description(&init)).await;
            let again = with_session(shared, generation, |s| s.negotiator.answer_applied())
                .unwrap_or(false);
            res?;
            if again {
                negotiate(shared, generation).await?;
            }
        }
        VoiceSignal::ServerOffer { sdp } => {
            let Some((pc, ok)) = with_session(shared, generation, |s| {
                (s.pc.clone(), s.negotiator.accept_server_offer())
            }) else {
                return Ok(());
            };
            if !ok {
                // Glare: the SFU re-offers after answering our offer.
                return Ok(());
            }
            let init = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
            init.set_sdp(&sdp);
            JsFuture::from(pc.set_remote_description(&init)).await?;
            let answer = JsFuture::from(pc.create_answer()).await?;
            let asdp = Reflect::get(&answer, &"sdp".into())?
                .as_string()
                .ok_or_else(|| JsValue::from_str("answer without sdp"))?;
            let ainit = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
            ainit.set_sdp(&asdp);
            JsFuture::from(pc.set_local_description(&ainit)).await?;
            let sdp = pc.local_description().map(|d| d.sdp()).unwrap_or(asdp);
            if session_alive(shared, generation) {
                emit(
                    shared,
                    EngineEvent::Signal(VoiceSignal::ClientAnswer { sdp }),
                );
            }
        }
        VoiceSignal::TrackMap { tracks } => shared.borrow_mut().apply_track_map(tracks),
        VoiceSignal::StreamViewers { user_id, count } => {
            shared
                .borrow()
                .emit(EngineEvent::StreamViewers { user_id, count });
        }
        VoiceSignal::Speaking { users } => {
            let st = shared.borrow();
            let me = st.session.as_ref().map(|s| s.me);
            st.emit(EngineEvent::Speaking(
                users.into_iter().filter(|u| Some(*u) != me).collect(),
            ));
        }
        VoiceSignal::Candidate { candidate, sdp_mid } => {
            if candidate.is_empty() {
                return Ok(());
            }
            let Some(pc) = with_session(shared, generation, |s| s.pc.clone()) else {
                return Ok(());
            };
            let init = RtcIceCandidateInit::new(&candidate);
            init.set_sdp_mid(sdp_mid.as_deref());
            // The SFU is ICE-lite; candidate errors are not fatal.
            let _ =
                JsFuture::from(pc.add_ice_candidate_with_opt_rtc_ice_candidate_init(Some(&init)))
                    .await;
        }
        VoiceSignal::Offer { .. }
        | VoiceSignal::ClientAnswer { .. }
        | VoiceSignal::SetVideoQuality { .. }
        | VoiceSignal::WatchStream { .. } => {}
    }
    Ok(())
}

/// Attach `tracks` as a local publication of `kind`, reusing its transceiver.
async fn publish_local(
    shared: &Shared,
    generation: u64,
    kind: TrackKind,
    track: MediaStreamTrack,
    stream: &MediaStream,
) -> Result<(), JsValue> {
    let existing = with_session(shared, generation, |s| {
        local_slot(s, kind).as_ref().map(|l| l.transceiver.clone())
    })
    .ok_or_else(|| JsValue::from_str("session closed"))?;
    // When the browser's "stop sharing" bar or a device unplug ends the track.
    let w = Rc::downgrade(shared);
    let ended = Closure::<dyn FnMut(JsValue)>::new(move |_e: JsValue| {
        if let Some(rc) = w.upgrade() {
            let stop = if kind == TrackKind::Video {
                Op::StopVideo
            } else {
                Op::StopScreen
            };
            rc.borrow().queue(stop);
        }
    });
    if kind != TrackKind::ScreenAudio {
        track.set_onended(Some(ended.as_ref().unchecked_ref::<Function>()));
    }
    let transceiver = match existing {
        Some(t) => {
            JsFuture::from(t.sender().replace_track(Some(&track))).await?;
            t.set_direction(RtcRtpTransceiverDirection::Sendonly);
            t
        }
        None => {
            let init = RtcRtpTransceiverInit::new();
            init.set_direction(RtcRtpTransceiverDirection::Sendonly);
            init.set_streams(&Array::of1(stream));
            let encodings = Array::new();
            match kind {
                TrackKind::Video => {
                    for l in CAMERA_LAYERS {
                        let e = RtcRtpEncodingParameters::new();
                        e.set_rid(l.rid);
                        e.set_scale_resolution_down_by(l.scale_down_by as f32);
                        e.set_max_bitrate(l.max_bitrate);
                        encodings.push(&e);
                    }
                }
                TrackKind::ScreenVideo => {
                    let e = RtcRtpEncodingParameters::new();
                    e.set_max_bitrate(media::SCREEN_MAX_BITRATE);
                    encodings.push(&e);
                }
                _ => {}
            }
            if encodings.length() > 0 {
                init.set_send_encodings(&encodings);
            }
            let pc = with_session(shared, generation, |s| s.pc.clone())
                .ok_or_else(|| JsValue::from_str("session closed"))?;
            pc.add_transceiver_with_media_stream_track_and_init(&track, &init)
        }
    };
    with_session(shared, generation, |s| {
        s.handlers.push(ended);
        *local_slot(s, kind) = Some(LocalMedia {
            transceiver,
            tracks: vec![track],
        });
    });
    Ok(())
}

fn local_slot(s: &mut Session, kind: TrackKind) -> &mut Option<LocalMedia> {
    match kind {
        TrackKind::Audio | TrackKind::Video => &mut s.camera,
        TrackKind::ScreenVideo => &mut s.screen_video,
        TrackKind::ScreenAudio => &mut s.screen_audio,
    }
}

async fn start_video(
    shared: &Shared,
    generation: u64,
    device: Option<String>,
) -> Result<(), JsValue> {
    let v = MediaTrackConstraints::new();
    v.set_width(&JsValue::from(media::CAMERA_WIDTH));
    v.set_height(&JsValue::from(media::CAMERA_HEIGHT));
    v.set_frame_rate_f64(media::CAMERA_FPS);
    if let Some(d) = device.as_deref().filter(|d| !d.is_empty()) {
        v.set_device_id_str(d);
    }
    let cons = MediaStreamConstraints::new();
    cons.set_video_media_track_constraints(&v);
    let stream: MediaStream =
        JsFuture::from(media_devices()?.get_user_media_with_constraints(&cons)?)
            .await?
            .dyn_into()?;
    let track: MediaStreamTrack = stream
        .get_video_tracks()
        .get(0)
        .dyn_into()
        .map_err(|_| JsValue::from_str("no camera track"))?;
    publish_local(shared, generation, TrackKind::Video, track, &stream).await?;
    emit(shared, EngineEvent::LocalTrackStarted(TrackKind::Video));
    negotiate(shared, generation).await
}

async fn start_screen(shared: &Shared, generation: u64, with_audio: bool) -> Result<(), JsValue> {
    let v = MediaTrackConstraints::new();
    v.set_frame_rate_f64(media::SCREEN_FPS);
    let cons = DisplayMediaStreamConstraints::new();
    cons.set_video_media_track_constraints(&v);
    cons.set_audio_bool(with_audio);
    let stream: MediaStream =
        JsFuture::from(media_devices()?.get_display_media_with_constraints(&cons)?)
            .await?
            .dyn_into()?;
    let video: MediaStreamTrack = stream
        .get_video_tracks()
        .get(0)
        .dyn_into()
        .map_err(|_| JsValue::from_str("no screen track"))?;
    publish_local(shared, generation, TrackKind::ScreenVideo, video, &stream).await?;
    emit(
        shared,
        EngineEvent::LocalTrackStarted(TrackKind::ScreenVideo),
    );
    if let Ok(audio) = stream
        .get_audio_tracks()
        .get(0)
        .dyn_into::<MediaStreamTrack>()
    {
        publish_local(shared, generation, TrackKind::ScreenAudio, audio, &stream).await?;
        emit(
            shared,
            EngineEvent::LocalTrackStarted(TrackKind::ScreenAudio),
        );
    }
    negotiate(shared, generation).await
}

/// Stop the camera (`Video`) or the whole screen share (`ScreenVideo`).
async fn stop_local(shared: &Shared, generation: u64, kind: TrackKind) -> Result<(), JsValue> {
    let kinds: &[TrackKind] = if kind == TrackKind::Video {
        &[TrackKind::Video]
    } else {
        &[TrackKind::ScreenVideo, TrackKind::ScreenAudio]
    };
    let mut stopped = vec![];
    for k in kinds {
        let t = with_session(shared, generation, |s| {
            local_slot(s, *k).as_mut().and_then(|l| {
                if l.tracks.is_empty() {
                    return None;
                }
                for t in l.tracks.drain(..) {
                    t.set_onended(None);
                    t.stop();
                }
                Some(l.transceiver.clone())
            })
        })
        .flatten();
        if let Some(t) = t {
            JsFuture::from(t.sender().replace_track(None)).await?;
            t.set_direction(RtcRtpTransceiverDirection::Inactive);
            stopped.push(*k);
        }
    }
    if stopped.is_empty() {
        return Ok(());
    }
    for k in stopped {
        emit(shared, EngineEvent::LocalTrackStopped(k));
    }
    negotiate(shared, generation).await
}

/// Re-acquire the microphone (device or processing settings changed).
async fn replace_mic(shared: &Shared, generation: u64) -> Result<(), JsValue> {
    let Some(sender) = with_session(shared, generation, |s| {
        s.mic_transceiver.as_ref().map(|t| t.sender())
    })
    .flatten() else {
        return Ok(());
    };
    let mic = get_mic(shared, generation).await?;
    JsFuture::from(sender.replace_track(Some(&mic.track))).await?;
    let old = with_session(shared, generation, |s| {
        s.transmitting = false;
        s.mic.replace(mic)
    })
    .flatten();
    if let Some(old) = old {
        old.track.stop();
        old.analysis.stop();
        let _ = old.source.disconnect();
    }
    Ok(())
}

async fn collect_stats(shared: Shared, generation: u64) {
    let Some(pc) = with_session(&shared, generation, |s| s.pc.clone()) else {
        return;
    };
    let Ok(report) = JsFuture::from(pc.get_stats()).await else {
        return;
    };
    let Ok(Some(iter)) = js_sys::try_iter(&report) else {
        return;
    };
    let num = |v: &JsValue, k: &str| -> f64 {
        Reflect::get(v, &k.into())
            .ok()
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0)
    };
    let (mut ps, mut pr, mut bs, mut br, mut lost) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let mut rtt = None;
    for entry in iter.flatten() {
        // maplike entries are [id, stats]
        let stats = Reflect::get(&entry, &1.into()).unwrap_or(entry);
        let ty = Reflect::get(&stats, &"type".into())
            .ok()
            .and_then(|t| t.as_string())
            .unwrap_or_default();
        match ty.as_str() {
            "outbound-rtp" => {
                ps += num(&stats, "packetsSent");
                bs += num(&stats, "bytesSent");
            }
            "inbound-rtp" => {
                pr += num(&stats, "packetsReceived");
                br += num(&stats, "bytesReceived");
                lost += num(&stats, "packetsLost").max(0.0);
            }
            "candidate-pair" => {
                let nominated = Reflect::get(&stats, &"nominated".into())
                    .ok()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let r = num(&stats, "currentRoundTripTime");
                if nominated && r > 0.0 {
                    rtt = Some((r * 1000.0) as f32);
                }
            }
            _ => {}
        }
    }
    let mut st = shared.borrow_mut();
    if st
        .session
        .as_ref()
        .is_some_and(|s| s.generation == generation)
    {
        st.stats.packets_sent = ps as u64;
        st.stats.packets_received = pr as u64;
        st.stats.bytes_sent = bs as u64;
        st.stats.bytes_received = br as u64;
        st.stats.packets_lost = lost as u64;
        st.stats.rtt_ms = rtt;
    }
}

pub(crate) async fn play_clip(shared: Shared, bytes: Vec<u8>, volume: f32) {
    if bytes.len() > MAX_CLIP_BYTES {
        emit(
            &shared,
            EngineEvent::Error("soundboard clip too large".into()),
        );
        return;
    }
    let Some((ctx, master, gain)) = shared.borrow().session.as_ref().map(|s| {
        (
            s.ctx.clone(),
            s.master.clone(),
            clamp_volume(volume) * clamp_volume(shared.borrow().settings.soundboard_volume),
        )
    }) else {
        return;
    };
    let res: Result<(), JsValue> = async {
        let buf = Uint8Array::from(bytes.as_slice()).buffer();
        let decoded: AudioBuffer = JsFuture::from(ctx.decode_audio_data(&buf)?)
            .await?
            .dyn_into()?;
        let src = ctx.create_buffer_source()?;
        src.set_buffer(Some(&decoded));
        let g = ctx.create_gain()?;
        g.gain().set_value(gain);
        src.connect_with_audio_node(&g)?;
        g.connect_with_audio_node(&master)?;
        src.start()?;
        Ok(())
    }
    .await;
    if let Err(e) = res {
        emit(
            &shared,
            EngineEvent::Error(format!("soundboard clip: {}", js_err(e))),
        );
    }
}

pub(crate) async fn enumerate_devices(shared: Shared) {
    let res: Result<Vec<DeviceInfo>, JsValue> = async {
        let list = JsFuture::from(media_devices()?.enumerate_devices()?).await?;
        let list: Array = list.dyn_into()?;
        let mut out = vec![];
        for d in list.iter() {
            let Ok(d) = d.dyn_into::<MediaDeviceInfo>() else {
                continue;
            };
            let kind = match d.kind() {
                MediaDeviceKind::Audioinput => DeviceKind::AudioInput,
                MediaDeviceKind::Audiooutput => DeviceKind::AudioOutput,
                MediaDeviceKind::Videoinput => DeviceKind::VideoInput,
                _ => continue,
            };
            let id = d.device_id();
            out.push(DeviceInfo {
                is_default: id == "default" || id.is_empty(),
                label: d.label(),
                id,
                kind,
            });
        }
        Ok(out)
    }
    .await;
    match res {
        Ok(d) => emit(&shared, EngineEvent::Devices(d)),
        Err(e) => emit(
            &shared,
            EngineEvent::Error(format!("devices: {}", js_err(e))),
        ),
    }
}

/// `AudioContext.setSinkId` where supported (Chromium).
pub(crate) fn set_sink(shared: &Shared, device: Option<String>) {
    let Some(ctx) = shared.borrow().session.as_ref().map(|s| s.ctx.clone()) else {
        return;
    };
    let f = Reflect::get(&ctx, &"setSinkId".into())
        .ok()
        .and_then(|f| f.dyn_into::<Function>().ok());
    match f {
        Some(f) => {
            let _ = f.call1(&ctx, &JsValue::from_str(device.as_deref().unwrap_or("")));
        }
        None => emit(
            shared,
            EngineEvent::Error("this browser cannot choose the output device".into()),
        ),
    }
}

pub(crate) fn remote_stream(shared: &Shared, user: UserId, kind: TrackKind) -> Option<MediaStream> {
    let st = shared.borrow();
    st.session
        .as_ref()?
        .remote
        .values()
        .find(|r| r.user == user && r.kind == kind)
        .map(|r| r.stream.clone())
}

pub(crate) fn local_stream(shared: &Shared, kind: TrackKind) -> Option<MediaStream> {
    let mut st = shared.borrow_mut();
    let s = st.session.as_mut()?;
    let tracks = match kind {
        TrackKind::Audio => vec![Clone::clone(&s.mic.as_ref()?.track)],
        k => local_slot(s, k).as_ref()?.tracks.clone(),
    };
    if tracks.is_empty() {
        return None;
    }
    let arr = Array::new();
    for t in &tracks {
        arr.push(t);
    }
    MediaStream::new_with_tracks(&arr).ok()
}

pub(crate) fn resume_audio(shared: &Shared) {
    if let Some(s) = shared.borrow().session.as_ref() {
        let _ = s.ctx.resume();
    }
}
