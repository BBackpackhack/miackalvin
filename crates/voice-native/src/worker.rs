//! The engine thread: owns the peer, codecs, audio devices and the 20 ms
//! audio clock.

use crate::audio::{self, AudioBackend, AudioSink, AudioSource};
use crate::clips::{self, Playing};
use crate::jitter::{JitterBuffer, Next};
use crate::peer::{Peer, PeerConfig, PeerEvent};
use crate::{NativeConfig, VideoFrame};
use miackalvin_voice_api::tracks::{TrackChange, is_audio};
use miackalvin_voice_api::vad::{TransmitGate, Vad, rms_db};
use miackalvin_voice_api::{
    AudioSettings, ConnectionState, EngineEvent, EngineEventSender, FRAME_MS, FRAME_SAMPLES,
    InputMode, JoinOptions, SAMPLE_RATE, UserId, VoiceSignal, VoiceStats, clamp_volume,
};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(FRAME_MS as u64);
/// Jitter buffer target (frames).
const JITTER_TARGET: usize = 3;

pub(crate) enum Cmd {
    Join(JoinOptions),
    Leave,
    Signal(VoiceSignal),
    Mute(bool),
    Deaf(bool),
    InputMode(InputMode),
    Ptt(bool),
    VadThreshold(f32),
    NoiseSuppression(bool),
    Settings(AudioSettings),
    InputDevice(Option<String>),
    OutputDevice(Option<String>),
    RefreshDevices,
    UserVolume(UserId, f32),
    OutputVolume(f32),
    Clip(Vec<u8>, f32),
    Video(Vec<u8>),
    Shutdown,
}

struct Remote {
    user: Option<UserId>,
    jitter: JitterBuffer,
    decoder: opus::Decoder,
    fifo: VecDeque<f32>,
}

struct Session {
    peer: Peer,
    me: UserId,
    bitrate: u32,
    remotes: HashMap<String, Remote>,
    /// RTP clock of our outgoing audio (advances even while silent).
    rtp_time: u64,
    was_transmitting: bool,
    reported_state: ConnectionState,
}

/// Wrapper over nnnoiseless (480-sample frames, i16-scaled floats).
pub(crate) struct Denoiser {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    scratch_in: Vec<f32>,
    scratch_out: Vec<f32>,
}

impl Denoiser {
    pub(crate) fn new() -> Self {
        Self {
            state: nnnoiseless::DenoiseState::new(),
            scratch_in: vec![0.0; nnnoiseless::FRAME_SIZE],
            scratch_out: vec![0.0; nnnoiseless::FRAME_SIZE],
        }
    }

    pub(crate) fn process(&mut self, frame: &mut [f32]) {
        for chunk in frame.chunks_mut(nnnoiseless::FRAME_SIZE) {
            if chunk.len() != nnnoiseless::FRAME_SIZE {
                continue;
            }
            for (d, s) in self.scratch_in.iter_mut().zip(chunk.iter()) {
                *d = s * 32768.0;
            }
            self.state
                .process_frame(&mut self.scratch_out, &self.scratch_in);
            for (d, s) in chunk.iter_mut().zip(self.scratch_out.iter()) {
                *d = s / 32768.0;
            }
        }
    }
}

pub(crate) struct Worker {
    rx: Receiver<Cmd>,
    events: EngineEventSender,
    stats: Arc<Mutex<VoiceStats>>,
    video_tx: Sender<VideoFrame>,
    backend: Arc<dyn AudioBackend>,
    config: NativeConfig,
    settings: AudioSettings,
    gate: TransmitGate,
    vad: Vad,
    denoise: Option<Denoiser>,
    encoder: Option<opus::Encoder>,
    input: Option<Box<dyn AudioSource>>,
    output: Option<Box<dyn AudioSink>>,
    session: Option<Session>,
    clips: Vec<Playing>,
    volumes: HashMap<UserId, f32>,
    pending_video: VecDeque<Vec<u8>>,
    next_tick: Instant,
    level_db: f32,
    lost: u64,
}

impl Worker {
    pub(crate) fn new(
        rx: Receiver<Cmd>,
        events: EngineEventSender,
        stats: Arc<Mutex<VoiceStats>>,
        video_tx: Sender<VideoFrame>,
        backend: Arc<dyn AudioBackend>,
        config: NativeConfig,
    ) -> Self {
        let settings = config.settings.clone();
        let mut w = Self {
            rx,
            events,
            stats,
            video_tx,
            backend,
            gate: TransmitGate::default(),
            vad: Vad::default(),
            denoise: None,
            encoder: None,
            input: None,
            output: None,
            session: None,
            clips: vec![],
            volumes: HashMap::new(),
            pending_video: VecDeque::new(),
            next_tick: Instant::now(),
            level_db: miackalvin_voice_api::vad::SILENCE_DB,
            lost: 0,
            settings: settings.clone(),
            config,
        };
        w.apply_settings(settings);
        w
    }

    fn emit(&self, e: EngineEvent) {
        let _ = self.events.unbounded_send(e);
    }

    pub(crate) fn run(mut self) {
        loop {
            // Commands.
            loop {
                match self.rx.try_recv() {
                    Ok(Cmd::Shutdown) | Err(TryRecvError::Disconnected) => {
                        self.leave();
                        return;
                    }
                    Ok(cmd) => self.command(cmd),
                    Err(TryRecvError::Empty) => break,
                }
            }
            if self.session.is_none() {
                // Idle: wait for a command.
                match self.rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(Cmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                        self.leave();
                        return;
                    }
                    Ok(cmd) => self.command(cmd),
                    Err(RecvTimeoutError::Timeout) => {}
                }
                continue;
            }
            // Network until the next audio tick.
            let until = self.next_tick;
            let events = match self.session.as_mut() {
                Some(s) => s.peer.poll(until),
                None => vec![],
            };
            for e in events {
                self.peer_event(e);
            }
            let now = Instant::now();
            if now >= self.next_tick {
                self.audio_tick();
                self.next_tick += FRAME;
                if now.saturating_duration_since(self.next_tick) > FRAME * 5 {
                    // We fell far behind (suspend, debugger): resync the clock.
                    self.next_tick = now + FRAME;
                }
            }
        }
    }

    fn apply_settings(&mut self, s: AudioSettings) {
        self.gate.mode = s.input_mode;
        self.vad.set_threshold_db(s.vad_threshold_db);
        self.denoise = s.noise_suppression.then(Denoiser::new);
        let input_changed = s.input_device != self.settings.input_device;
        let output_changed = s.output_device != self.settings.output_device;
        self.settings = s;
        if self.session.is_some() {
            if input_changed {
                self.open_input();
            }
            if output_changed {
                self.open_output();
            }
        }
    }

    fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Join(opts) => self.join(opts),
            Cmd::Leave => self.leave(),
            Cmd::Signal(sig) => {
                if let Some(s) = self.session.as_mut() {
                    s.peer.handle_signal(sig);
                    let events = s.peer.take_events();
                    for e in events {
                        self.peer_event(e);
                    }
                }
            }
            Cmd::Mute(m) => self.gate.muted = m,
            Cmd::Deaf(d) => self.gate.deafened = d,
            Cmd::InputMode(m) => {
                self.gate.mode = m;
                self.settings.input_mode = m;
            }
            Cmd::Ptt(a) => self.gate.ptt_active = a,
            Cmd::VadThreshold(t) => {
                self.vad.set_threshold_db(t);
                self.settings.vad_threshold_db = self.vad.threshold_db();
            }
            Cmd::NoiseSuppression(on) => {
                self.settings.noise_suppression = on;
                if on && self.denoise.is_none() {
                    self.denoise = Some(Denoiser::new());
                } else if !on {
                    self.denoise = None;
                }
            }
            Cmd::Settings(s) => self.apply_settings(s),
            Cmd::InputDevice(d) => {
                self.settings.input_device = d;
                if self.session.is_some() {
                    self.open_input();
                }
            }
            Cmd::OutputDevice(d) => {
                self.settings.output_device = d;
                if self.session.is_some() {
                    self.open_output();
                }
            }
            Cmd::RefreshDevices => {
                let devices = self.backend.devices();
                self.emit(EngineEvent::Devices(devices));
            }
            Cmd::UserVolume(u, v) => {
                self.volumes.insert(u, clamp_volume(v));
            }
            Cmd::OutputVolume(v) => self.settings.output_volume = clamp_volume(v),
            Cmd::Clip(bytes, volume) => match clips::decode(&bytes) {
                Ok(samples) => {
                    if self.clips.len() < 8 {
                        self.clips.push(Playing::new(samples, clamp_volume(volume)));
                    }
                }
                Err(e) => self.emit(EngineEvent::Error(format!("soundboard clip: {e}"))),
            },
            Cmd::Video(frame) => {
                if self.pending_video.len() < 30 {
                    self.pending_video.push_back(frame);
                }
            }
            Cmd::Shutdown => {}
        }
    }

    fn open_input(&mut self) {
        match self
            .backend
            .open_input(self.settings.input_device.as_deref())
        {
            Ok(i) => self.input = Some(i),
            Err(e) => {
                self.input = None;
                self.emit(EngineEvent::Error(format!("microphone: {e}")));
            }
        }
    }

    fn open_output(&mut self) {
        match self
            .backend
            .open_output(self.settings.output_device.as_deref())
        {
            Ok(o) => self.output = Some(o),
            Err(e) => {
                self.output = None;
                self.emit(EngineEvent::Error(format!("speaker: {e}")));
            }
        }
    }

    fn join(&mut self, opts: JoinOptions) {
        self.leave();
        let cfg = PeerConfig {
            bind: self.config.bind,
            audio: true,
            video: self.config.publish_video,
        };
        let peer = match Peer::new(&cfg, Some(opts.user_id)) {
            Ok(p) => p,
            Err(e) => {
                self.emit(EngineEvent::Error(format!("voice connection: {e}")));
                self.emit(EngineEvent::ConnectionState(ConnectionState::Failed));
                return;
            }
        };
        let encoder =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)
                .and_then(|mut e| {
                    e.set_bitrate(opus::Bitrate::Bits(
                        opts.bitrate.clamp(8_000, 510_000) as i32
                    ))?;
                    e.set_inband_fec(true)?;
                    e.set_packet_loss_perc(5)?;
                    Ok(e)
                });
        match encoder {
            Ok(e) => self.encoder = Some(e),
            Err(e) => {
                self.emit(EngineEvent::Error(format!("opus encoder: {e}")));
                return;
            }
        }
        self.session = Some(Session {
            peer,
            me: opts.user_id,
            bitrate: opts.bitrate,
            remotes: HashMap::new(),
            rtp_time: 0,
            was_transmitting: false,
            reported_state: ConnectionState::Idle,
        });
        self.open_input();
        self.open_output();
        self.vad.reset();
        self.next_tick = Instant::now() + FRAME;
        self.emit(EngineEvent::ConnectionState(ConnectionState::Connecting));
        let events = self
            .session
            .as_mut()
            .map(|s| s.peer.take_events())
            .unwrap_or_default();
        for e in events {
            self.peer_event(e);
        }
    }

    fn leave(&mut self) {
        let Some(mut s) = self.session.take() else {
            return;
        };
        s.peer.close();
        for (_, r) in s.remotes.drain() {
            let _ = r;
        }
        for t in s.peer.tracks().iter() {
            self.emit(EngineEvent::RemoteTrackRemoved {
                user_id: t.user_id,
                kind: t.kind,
            });
        }
        if s.was_transmitting {
            self.emit(EngineEvent::LocalSpeaking(false));
        }
        self.input = None;
        self.output = None;
        self.encoder = None;
        self.clips.clear();
        self.pending_video.clear();
        self.emit(EngineEvent::ConnectionState(ConnectionState::Closed));
        if let Ok(mut st) = self.stats.lock() {
            *st = VoiceStats {
                state: ConnectionState::Closed,
                ..Default::default()
            };
        }
    }

    fn peer_event(&mut self, e: PeerEvent) {
        match e {
            PeerEvent::Signal(sig) => self.emit(EngineEvent::Signal(sig)),
            PeerEvent::State(st) => {
                if let Some(s) = self.session.as_mut()
                    && s.reported_state != st
                {
                    s.reported_state = st;
                    self.emit(EngineEvent::ConnectionState(st));
                }
            }
            PeerEvent::Audio(f) => {
                let Some(s) = self.session.as_mut() else {
                    return;
                };
                if !s.remotes.contains_key(&f.mid) && s.remotes.len() >= 64 {
                    return;
                }
                let remote = match s.remotes.get_mut(&f.mid) {
                    Some(r) => r,
                    None => {
                        let Ok(decoder) = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono)
                        else {
                            return;
                        };
                        s.remotes.entry(f.mid.clone()).or_insert(Remote {
                            user: f.user_id,
                            jitter: JitterBuffer::new(JITTER_TARGET),
                            decoder,
                            fifo: VecDeque::new(),
                        })
                    }
                };
                if remote.user.is_none() {
                    remote.user = f.user_id;
                }
                remote.jitter.push(f.timestamp, f.data.to_vec());
            }
            PeerEvent::Video(f) => {
                let (Some(user_id), Some(kind)) = (f.user_id, f.kind) else {
                    return;
                };
                let _ = self.video_tx.send(VideoFrame {
                    user_id,
                    kind,
                    keyframe: f.keyframe,
                    data: f.data.to_vec(),
                });
            }
            PeerEvent::Tracks(changes) => {
                for c in changes {
                    match c {
                        TrackChange::Added(t) => {
                            if let Some(s) = self.session.as_mut()
                                && let Some(r) = s.remotes.get_mut(&t.mid)
                            {
                                r.user = Some(t.user_id);
                            }
                            self.emit(EngineEvent::RemoteTrackAdded {
                                user_id: t.user_id,
                                kind: t.kind,
                            });
                        }
                        TrackChange::Removed(t) => {
                            if let Some(s) = self.session.as_mut()
                                && is_audio(t.kind)
                            {
                                s.remotes.remove(&t.mid);
                            }
                            self.emit(EngineEvent::RemoteTrackRemoved {
                                user_id: t.user_id,
                                kind: t.kind,
                            });
                        }
                    }
                }
            }
            PeerEvent::Speaking(users) => self.emit(EngineEvent::Speaking(users)),
            PeerEvent::StreamViewers { user_id, count } => {
                self.emit(EngineEvent::StreamViewers { user_id, count })
            }
        }
    }

    fn audio_tick(&mut self) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        // ---- capture
        let mut frame = audio::frame();
        if let Some(input) = self.input.as_mut() {
            input.read_frame(&mut frame);
        }
        if (self.settings.input_volume - 1.0).abs() > f32::EPSILON {
            let g = clamp_volume(self.settings.input_volume);
            frame.iter_mut().for_each(|x| *x *= g);
        }
        if let Some(d) = self.denoise.as_mut() {
            d.process(&mut frame);
        }
        let level = rms_db(&frame);
        self.level_db = level;
        let voice = self.vad.process(level);
        let transmit = self.gate.transmit(voice);
        if transmit != s.was_transmitting {
            let _ = self
                .events
                .unbounded_send(EngineEvent::LocalSpeaking(transmit));
        }
        if transmit
            && s.peer.is_connected()
            && let Some(enc) = self.encoder.as_mut()
        {
            let mut out = [0u8; 1500];
            match enc.encode_float(&frame, &mut out) {
                Ok(n) => {
                    s.peer
                        .send_audio(&out[..n], s.rtp_time, level, !s.was_transmitting);
                }
                Err(e) => tracing::debug!(?e, "opus encode failed"),
            }
        }
        s.was_transmitting = transmit;
        s.rtp_time += FRAME_SAMPLES as u64;

        // ---- external video
        while let Some(v) = self.pending_video.pop_front() {
            s.peer.send_video(&v);
        }

        // ---- playback
        let mut mix = audio::frame();
        let mut decoded = vec![0f32; 5760];
        for r in s.remotes.values_mut() {
            while r.fifo.len() < FRAME_SAMPLES {
                match r.jitter.pop() {
                    Next::Packet(p) => match r.decoder.decode_float(&p, &mut decoded, false) {
                        Ok(n) => {
                            r.fifo.extend(&decoded[..n]);
                            r.jitter.advance(n as u64);
                        }
                        Err(_) => r.jitter.advance(FRAME_SAMPLES as u64),
                    },
                    Next::Lost => {
                        if let Ok(n) =
                            r.decoder
                                .decode_float(&[], &mut decoded[..FRAME_SAMPLES], false)
                        {
                            r.fifo.extend(&decoded[..n]);
                        }
                        self.lost += 1;
                    }
                    Next::Empty => break,
                }
            }
            let n = r.fifo.len().min(FRAME_SAMPLES);
            let gain = r
                .user
                .and_then(|u| self.volumes.get(&u).copied())
                .unwrap_or(1.0);
            for (i, x) in r.fifo.drain(..n).enumerate() {
                mix[i] += x * gain;
            }
        }
        let sfx = clamp_volume(self.settings.soundboard_volume);
        self.clips.retain_mut(|c| c.mix(&mut mix, sfx));
        if self.gate.deafened {
            mix.fill(0.0);
        } else {
            let master = clamp_volume(self.settings.output_volume);
            mix.iter_mut().for_each(|x| *x *= master);
        }
        audio::clip(&mut mix);
        if let Some(out) = self.output.as_mut() {
            out.write_frame(&mix);
        }

        // ---- stats
        if let Ok(mut st) = self.stats.lock() {
            let ps = s.peer.stats();
            *st = VoiceStats {
                state: s.peer.state(),
                packets_sent: ps.packets_sent,
                packets_received: ps.packets_received,
                bytes_sent: ps.bytes_sent,
                bytes_received: ps.bytes_received,
                packets_lost: self.lost,
                rtt_ms: None,
                input_level_db: self.level_db,
                transmitting: transmit,
                remote_tracks: s.peer.tracks().len(),
            };
        }
        let _ = (s.me, s.bitrate);
    }
}
