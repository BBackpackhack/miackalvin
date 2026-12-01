//! Self-test helper (feature `self-test`): the other participant of the
//! desktop voice self-test, driven by `scripts/self-test.sh`.
//!
//! ```text
//! miackalvin-voice-peer <server-url> <dir> [timeout-secs]
//! ```
//!
//! 1. Registers two users on the (throwaway) server through the REST API:
//!    A for the desktop app and B for us; B creates a guild and A joins it
//!    through an invite.
//! 2. Writes `<dir>/voice-setup.json`: the server URL, A's credentials, the
//!    guild and its voice channel, B's user id.
//! 3. Joins the voice channel as B over the gateway with the native engine
//!    (`miackalvin-voice-native`, in-memory audio, a 440 Hz tone as the
//!    microphone) and relays the SFU signalling.
//! 4. Every 200 ms writes `<dir>/voice-peer.json`: connection state, how much
//!    of the received audio was audible, who the SFU says is speaking, the
//!    remote tracks.
//! 5. Leaves when `<dir>/voice-peer.stop` appears (or after the timeout) and
//!    exits.
//!
//! Nothing here touches sound hardware, X or D-Bus; it only talks to the
//! server on localhost.
#![forbid(unsafe_code)]

use miackalvin_proto::gateway::{ClientMessage, Event, Identify, ServerMessage, UpdateVoiceState};
use miackalvin_proto::models::{ChannelKind, GuildFull, Invite};
use miackalvin_proto::rest::{
    AuthResponse, CreateGuildRequest, CreateInviteRequest, RegisterRequest,
};
use miackalvin_proto::{ChannelId, GuildId, PROTOCOL_VERSION, UserId, routes};
use miackalvin_voice_api::vad::rms_db;
use miackalvin_voice_api::{
    AudioSettings, ConnectionState, EngineEvent, FRAME_SAMPLES, JoinOptions, VoiceEngine,
};
use miackalvin_voice_native::{MemoryAudio, NativeConfig, NativeEngine, audio};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

type Res<T> = Result<T, String>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(server), Some(dir)) = (args.first(), args.get(1)) else {
        eprintln!("usage: miackalvin-voice-peer <server-url> <dir> [timeout-secs]");
        std::process::exit(2);
    };
    let timeout = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(300));
    if let Err(e) = run(server.trim_end_matches('/'), Path::new(dir), timeout) {
        eprintln!("voice-peer: {e}");
        let _ = write_json(
            &Path::new(dir).join("voice-peer.json"),
            &json!({ "error": e }),
        );
        std::process::exit(1);
    }
}

// ── REST ───────────────────────────────────────────────────────────────────

struct Rest {
    base: String,
    agent: ureq::Agent,
}

impl Rest {
    fn new(base: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .into();
        Self {
            base: base.to_string(),
            agent,
        }
    }

    fn url(&self, pattern: &str, args: &[&dyn std::fmt::Display]) -> String {
        format!("{}{}", self.base, routes::path(pattern, args))
    }

    fn post<T: DeserializeOwned>(
        &self,
        token: Option<&str>,
        url: String,
        body: Option<&impl Serialize>,
    ) -> Res<T> {
        let mut req = self.agent.post(&url);
        if let Some(t) = token {
            req = req.header("Authorization", &format!("Bearer {t}"));
        }
        let res = match body {
            Some(b) => req.send_json(b),
            None => req.send_empty(),
        };
        let mut resp = res.map_err(|e| format!("POST {url}: {e}"))?;
        resp.body_mut()
            .read_json()
            .map_err(|e| format!("POST {url}: {e}"))
    }

    /// Wait until the server answers.
    fn wait_ready(&self, deadline: Instant) -> Res<()> {
        let url = self.url(routes::INSTANCE, &[]);
        loop {
            match self.agent.get(&url).call() {
                Ok(_) => return Ok(()),
                Err(e) if Instant::now() > deadline => {
                    return Err(format!("server at {} not ready: {e}", self.base));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    fn register(&self, username: &str, display: &str, password: &str) -> Res<AuthResponse> {
        let req = RegisterRequest {
            username: username.into(),
            password: password.into(),
            email: None,
            display_name: Some(display.into()),
            invite_code: None,
            device_name: "self-test".into(),
        };
        self.post(None, self.url(routes::AUTH_REGISTER, &[]), Some(&req))
    }
}

// ── gateway ────────────────────────────────────────────────────────────────

struct Gateway {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
    heartbeat: Duration,
    last_beat: Instant,
    seq: Option<u64>,
}

impl Gateway {
    fn connect(base: &str, token: &str) -> Res<Self> {
        let url = format!("{}/gateway?encoding=json", base.replacen("http", "ws", 1));
        let (ws, _) = tungstenite::connect(url.as_str()).map_err(|e| format!("{url}: {e}"))?;
        let mut gw = Self {
            ws,
            heartbeat: Duration::from_secs(30),
            last_beat: Instant::now(),
            seq: None,
        };
        if let MaybeTlsStream::Plain(s) = gw.ws.get_mut() {
            s.set_read_timeout(Some(Duration::from_millis(5)))
                .map_err(|e| e.to_string())?;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match gw.next_message(deadline)? {
                Some(ServerMessage::Hello { heartbeat_ms, .. }) => {
                    gw.heartbeat = Duration::from_millis(heartbeat_ms.max(1000)) / 2;
                    break;
                }
                Some(_) => {}
                None => return Err("no gateway HELLO".into()),
            }
        }
        gw.send(&ClientMessage::Identify(Identify {
            token: token.into(),
            protocol_version: PROTOCOL_VERSION,
            properties: Default::default(),
            presence: None,
        }))?;
        Ok(gw)
    }

    fn send(&mut self, m: &ClientMessage) -> Res<()> {
        let text = serde_json::to_string(m).map_err(|e| e.to_string())?;
        self.ws
            .send(Message::text(text))
            .map_err(|e| format!("gateway send: {e}"))
    }

    /// The next server message, or `None` once `until` has passed.
    fn next_message(&mut self, until: Instant) -> Res<Option<ServerMessage>> {
        loop {
            if self.last_beat.elapsed() >= self.heartbeat {
                self.last_beat = Instant::now();
                let seq = self.seq;
                self.send(&ClientMessage::Heartbeat { seq })?;
            }
            match self.ws.read() {
                Ok(Message::Text(t)) => {
                    let msg: ServerMessage =
                        serde_json::from_str(t.as_str()).map_err(|e| e.to_string())?;
                    if let ServerMessage::Dispatch { seq, .. } = &msg {
                        self.seq = Some(*seq);
                    }
                    return Ok(Some(msg));
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    if Instant::now() >= until {
                        return Ok(None);
                    }
                }
                Err(e) => return Err(format!("gateway: {e}")),
            }
        }
    }

    /// The next dispatched event before `until`.
    fn next_event(&mut self, until: Instant) -> Res<Option<Event>> {
        while let Some(m) = self.next_message(until)? {
            match m {
                ServerMessage::Dispatch { event, .. } => return Ok(Some(*event)),
                ServerMessage::InvalidSession { .. } | ServerMessage::Reconnect => {
                    return Err("gateway session ended".into());
                }
                _ => {}
            }
        }
        Ok(None)
    }
}

// ── the run ────────────────────────────────────────────────────────────────

fn write_json(path: &Path, v: &serde_json::Value) -> Res<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, v.to_string()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

struct Setup {
    guild: GuildId,
    voice: ChannelId,
    b_token: String,
    b_id: UserId,
    a_id: UserId,
}

fn setup(rest: &Rest, dir: &Path) -> Res<Setup> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let a_password = format!("desktop-a-{nonce:x}");
    let a = rest.register("desktop_a", "Desktop A", &a_password)?;
    let b = rest.register("voice_peer_b", "Peer B", &format!("peer-b-{nonce:x}"))?;
    let g: GuildFull = rest.post(
        Some(&b.token),
        rest.url(routes::GUILDS, &[]),
        Some(&CreateGuildRequest {
            name: "Voice Self-Test".into(),
            icon: None,
            template: None,
        }),
    )?;
    let voice = g
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .ok_or("the default guild template has no voice channel")?;
    let text = g
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .ok_or("the default guild template has no text channel")?;
    let invite: Invite = rest.post(
        Some(&b.token),
        rest.url(routes::CHANNEL_INVITES, &[&text.id]),
        Some(&CreateInviteRequest {
            max_age_secs: None,
            max_uses: Some(1),
        }),
    )?;
    let _: GuildFull = rest.post(
        Some(&a.token),
        rest.url(routes::INVITE, &[&invite.code]),
        None::<&()>,
    )?;
    write_json(
        &dir.join("voice-setup.json"),
        &json!({
            "server": rest.base,
            "a": { "username": "desktop_a", "password": a_password, "user_id": a.user_id },
            "b": { "username": "voice_peer_b", "display_name": "Peer B", "user_id": b.user_id },
            "guild": { "id": g.guild.id, "name": g.guild.name },
            "voice_channel": { "id": voice.id, "name": voice.name },
        }),
    )?;
    Ok(Setup {
        guild: g.guild.id,
        voice: voice.id,
        b_token: b.token,
        b_id: b.user_id,
        a_id: a.user_id,
    })
}

#[derive(Default, Serialize)]
struct Status {
    phase: &'static str,
    state: Option<ConnectionState>,
    /// 20 ms frames played (received audio, mixed).
    played_frames: u64,
    /// …of which audible (> -35 dBFS): the desktop app's tone.
    loud_frames: u64,
    /// Users the SFU reported speaking (latest).
    speaking: Vec<UserId>,
    /// The desktop user (A) was reported speaking at least once.
    heard_a_speaking: bool,
    remote_tracks: Vec<String>,
    /// A's voice state was seen in our channel.
    a_in_channel: bool,
    packets_sent: u64,
    packets_received: u64,
    errors: Vec<String>,
}

fn update(gw: &mut Gateway, guild: GuildId, channel: Option<ChannelId>) -> Res<()> {
    gw.send(&ClientMessage::UpdateVoiceState(UpdateVoiceState {
        guild_id: Some(guild),
        channel_id: channel,
        self_mute: false,
        self_deaf: false,
        self_video: false,
        self_stream: false,
    }))
}

fn run(server: &str, dir: &Path, timeout: Duration) -> Res<()> {
    let deadline = Instant::now() + timeout;
    let status_path: PathBuf = dir.join("voice-peer.json");
    let stop_path = dir.join("voice-peer.stop");
    let rest = Rest::new(server);
    rest.wait_ready(Instant::now() + Duration::from_secs(60))?;
    let s = setup(&rest, dir)?;
    let mut status = Status {
        phase: "joining",
        ..Default::default()
    };
    write_json(&status_path, &json!(status))?;

    let mut gw = Gateway::connect(server, &s.b_token)?;
    // READY first.
    loop {
        match gw.next_event(Instant::now() + Duration::from_secs(15))? {
            Some(Event::Ready(_)) => break,
            Some(_) => {}
            None => return Err("no READY".into()),
        }
    }
    update(&mut gw, s.guild, Some(s.voice))?;

    let mic = MemoryAudio::new();
    // 440 Hz, -13.5 dBFS; no noise suppression (a pure tone is "noise" to RNNoise).
    mic.set_generator(Some(audio::tone(440.0, 0.3)));
    let cfg = NativeConfig {
        bind: "127.0.0.1:0".parse().map_err(|e| format!("{e}"))?,
        settings: AudioSettings {
            noise_suppression: false,
            vad_threshold_db: -60.0,
            ..Default::default()
        },
        publish_video: false,
    };
    let engine = NativeEngine::new(cfg, Arc::new(mic.clone())).map_err(|e| e.to_string())?;
    let mut events = engine.take_events().ok_or("engine events taken")?;
    let mut joined = false;
    let mut last_write = Instant::now();

    loop {
        // gateway → engine
        while let Some(ev) = gw.next_event(Instant::now() + Duration::from_millis(5))? {
            match ev {
                Event::VoiceReady(info) => {
                    engine.join(JoinOptions::from_ready(&info, s.b_id));
                    joined = true;
                    status.phase = "connecting";
                }
                Event::VoiceSignal(sig) if joined => engine.handle_signal(sig),
                Event::VoiceStateUpdate(v) if v.user_id == s.a_id => {
                    status.a_in_channel = v.channel_id == Some(s.voice);
                }
                _ => {}
            }
        }
        // engine → gateway
        while let Ok(ev) = events.try_recv() {
            match ev {
                EngineEvent::Signal(sig) => gw.send(&ClientMessage::VoiceSignal(sig))?,
                EngineEvent::ConnectionState(st) => {
                    status.state = Some(st);
                    if st == ConnectionState::Connected {
                        status.phase = "connected";
                    }
                }
                EngineEvent::Speaking(users) => {
                    status.heard_a_speaking |= users.contains(&s.a_id);
                    status.speaking = users;
                }
                EngineEvent::RemoteTrackAdded { user_id, kind } => {
                    status.remote_tracks.push(format!("{user_id}:{kind:?}"));
                }
                EngineEvent::RemoteTrackRemoved { user_id, kind } => {
                    let t = format!("{user_id}:{kind:?}");
                    status.remote_tracks.retain(|x| *x != t);
                }
                EngineEvent::Error(e) if status.errors.len() < 20 => status.errors.push(e),
                _ => {}
            }
        }
        // speaker
        for f in mic.take_output().chunks(FRAME_SAMPLES) {
            status.played_frames += 1;
            if rms_db(f) > -35.0 {
                status.loud_frames += 1;
            }
        }
        if last_write.elapsed() >= Duration::from_millis(200) {
            last_write = Instant::now();
            let st = engine.stats();
            status.packets_sent = st.packets_sent;
            status.packets_received = st.packets_received;
            write_json(&status_path, &json!(status))?;
        }
        if stop_path.exists() || Instant::now() > deadline {
            break;
        }
    }

    // Leave like a client would: media first, then the voice state.
    engine.leave();
    update(&mut gw, s.guild, None)?;
    status.phase = "left";
    let until = Instant::now() + Duration::from_millis(500);
    while gw.next_event(until)?.is_some() {}
    write_json(&status_path, &json!(status))?;
    let _ = gw.ws.close(None);
    Ok(())
}
