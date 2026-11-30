//! Voice media end-to-end: gateway signalling + the str0m SFU + native
//! engines with in-memory audio, over real UDP on loopback.
#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::{ClientMessage, Event, UpdateVoiceState};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;
use miackalvin_voice_api::vad::rms_db;
use miackalvin_voice_api::{
    AudioSettings, ConnectionState, EngineEvent, EngineEvents, FRAME_SAMPLES, JoinOptions,
    VoiceEngine,
};
use miackalvin_voice_native::{MemoryAudio, NativeConfig, NativeEngine, VideoFrame, audio};
use std::sync::Arc;
use std::time::{Duration, Instant};

async fn voice_server() -> TestServer {
    TestServer::start_with(|c| {
        c.voice.enabled = true;
        c.voice.udp_bind = "127.0.0.1:0".parse().unwrap();
        c.voice.public_ip = Some("127.0.0.1".parse().unwrap());
    })
    .await
}

struct Setup {
    srv: TestServer,
    guild: GuildId,
    general: ChannelId,
    voice: ChannelId,
    alice: Client,
    bob: Client,
}

async fn setup() -> Setup {
    let srv = voice_server().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g: GuildFull = alice
        .post(
            routes::GUILDS,
            &[],
            &CreateGuildRequest {
                name: "Voice".into(),
                icon: None,
                template: None,
            },
        )
        .await
        .unwrap();
    let voice = g
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .expect("default guild has a voice channel")
        .id;
    let general = g.channels.iter().find(|c| c.name == "general").unwrap().id;
    join_guild(&alice, &bob, general).await;
    Setup {
        guild: g.guild.id,
        general,
        voice,
        alice,
        bob,
        srv,
    }
}

async fn join_guild(owner: &Client, who: &Client, general: ChannelId) {
    let inv: Invite = owner
        .post(
            routes::CHANNEL_INVITES,
            &[&general],
            &CreateInviteRequest {
                max_age_secs: None,
                max_uses: Some(1),
            },
        )
        .await
        .unwrap();
    let _: GuildFull = who.post_empty(routes::INVITE, &[&inv.code]).await.unwrap();
}

fn update(guild: GuildId, channel: Option<ChannelId>, video: bool) -> ClientMessage {
    ClientMessage::UpdateVoiceState(UpdateVoiceState {
        guild_id: Some(guild),
        channel_id: channel,
        self_mute: false,
        self_deaf: false,
        self_video: video,
        self_stream: false,
    })
}

/// A gateway connection plus a native voice engine with in-memory audio.
struct VoiceClient {
    me: UserId,
    gw: Gateway,
    engine: Option<NativeEngine>,
    events: Option<EngineEvents>,
    audio: MemoryAudio,
    video: Option<std::sync::mpsc::Receiver<VideoFrame>>,
    // observed
    ready: Option<VoiceJoinInfo>,
    state: ConnectionState,
    speaking: Vec<UserId>,
    tracks: Vec<(UserId, TrackKind)>,
    voice_states: Vec<VoiceState>,
    signals_seen: usize,
    loud_frames: usize,
    played_frames: usize,
    video_frames: Vec<VideoFrame>,
}

impl VoiceClient {
    async fn new(c: &Client) -> Self {
        let mut gw = c.gateway().await;
        let me = gw.take_ready().user.profile.user.id;
        Self {
            me,
            gw,
            engine: None,
            events: None,
            audio: MemoryAudio::new(),
            video: None,
            ready: None,
            state: ConnectionState::Idle,
            speaking: vec![],
            tracks: vec![],
            voice_states: vec![],
            signals_seen: 0,
            loud_frames: 0,
            played_frames: 0,
            video_frames: vec![],
        }
    }

    fn start_engine(&mut self, publish_video: bool) {
        let cfg = NativeConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            settings: AudioSettings {
                // A pure tone is "noise" to RNNoise; keep the signal intact.
                noise_suppression: false,
                vad_threshold_db: -60.0,
                ..Default::default()
            },
            publish_video,
        };
        let engine = NativeEngine::new(cfg, Arc::new(self.audio.clone())).unwrap();
        self.events = engine.take_events();
        self.video = engine.take_video_frames();
        let info = self.ready.clone().expect("VOICE_READY before engine start");
        engine.join(JoinOptions::from_ready(&info, self.me));
        self.engine = Some(engine);
    }

    fn engine(&self) -> &NativeEngine {
        self.engine.as_ref().unwrap()
    }

    /// One pump step: relay signals both ways and record observations.
    async fn step(&mut self) {
        // engine → gateway
        let mut out = vec![];
        if let Some(ev) = self.events.as_mut() {
            while let Ok(e) = ev.try_recv() {
                out.push(e);
            }
        }
        for e in out {
            match e {
                EngineEvent::Signal(s) => self.gw.send(&ClientMessage::VoiceSignal(s)).await,
                EngineEvent::ConnectionState(s) => self.state = s,
                EngineEvent::Speaking(u) => self.speaking = u,
                EngineEvent::RemoteTrackAdded { user_id, kind } => {
                    self.tracks.push((user_id, kind))
                }
                EngineEvent::RemoteTrackRemoved { user_id, kind } => {
                    self.tracks.retain(|t| *t != (user_id, kind))
                }
                _ => {}
            }
        }
        // gateway → engine
        while let Ok(ev) =
            tokio::time::timeout(Duration::from_millis(2), self.gw.next_event()).await
        {
            match ev {
                Event::VoiceSignal(s) => {
                    self.signals_seen += 1;
                    if let Some(e) = self.engine.as_ref() {
                        e.handle_signal(s);
                    }
                }
                Event::VoiceReady(info) => self.ready = Some(info),
                Event::VoiceStateUpdate(vs) => self.voice_states.push(vs),
                _ => {}
            }
        }
        // speaker output
        let pcm = self.audio.take_output();
        for f in pcm.chunks(FRAME_SAMPLES) {
            self.played_frames += 1;
            if rms_db(f) > -35.0 {
                self.loud_frames += 1;
            }
        }
        if let Some(v) = self.video.as_ref() {
            while let Ok(f) = v.try_recv() {
                self.video_frames.push(f);
            }
        }
    }

    fn reset_audio(&mut self) {
        self.loud_frames = 0;
        self.played_frames = 0;
        let _ = self.audio.take_output();
    }
}

/// Pump all clients until `cond` holds (panics after `secs`).
async fn wait(
    clients: &mut [&mut VoiceClient],
    what: &str,
    secs: u64,
    mut cond: impl FnMut(&[&mut VoiceClient]) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        for c in clients.iter_mut() {
            c.step().await;
        }
        if cond(clients) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Pump for a fixed duration.
async fn pump_for(clients: &mut [&mut VoiceClient], ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        for c in clients.iter_mut() {
            c.step().await;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_users_talk_through_the_sfu() {
    let s = setup().await;
    let mut a = VoiceClient::new(&s.alice).await;
    let mut b = VoiceClient::new(&s.bob).await;
    let (ua, ub) = (a.me, b.me);

    a.gw.send(&update(s.guild, Some(s.voice), false)).await;
    b.gw.send(&update(s.guild, Some(s.voice), false)).await;
    wait(&mut [&mut a, &mut b], "VOICE_READY for both", 10, |c| {
        c.iter().all(|c| c.ready.is_some())
    })
    .await;
    assert_eq!(a.ready.as_ref().unwrap().channel_id, s.voice);
    assert!(a.ready.as_ref().unwrap().bitrate > 0);

    a.audio.set_generator(Some(audio::tone(440.0, 0.3)));
    a.start_engine(false);
    b.start_engine(false);

    // ICE + DTLS up on both sides.
    wait(&mut [&mut a, &mut b], "media connected", 20, |c| {
        c.iter().all(|c| c.state == ConnectionState::Connected)
    })
    .await;
    // B's track map lists A's microphone (and vice versa).
    wait(&mut [&mut a, &mut b], "track maps", 20, |c| {
        c[1].tracks.contains(&(ua, TrackKind::Audio))
            && c[0].tracks.contains(&(ub, TrackKind::Audio))
    })
    .await;
    // A's tone reaches B as non-silent decoded audio.
    wait(&mut [&mut a, &mut b], "B hears A", 20, |c| {
        c[1].loud_frames > 25
    })
    .await;
    // B is silent, so A hears nothing loud.
    assert!(
        a.loud_frames < 5,
        "A should not hear itself: {}",
        a.loud_frames
    );
    // The SFU reports A speaking.
    wait(&mut [&mut a, &mut b], "speaking", 10, |c| {
        c[1].speaking.contains(&ua)
    })
    .await;
    let stats = b.engine().stats();
    assert!(stats.packets_received > 0);
    assert_eq!(stats.remote_tracks, 1);

    // Server mute A: VOICE_STATE_UPDATE, speaking clears, audio stops.
    s.srv
        .state
        .voice
        .moderate(&s.srv.state, s.guild, ua, Some(true), None, None, None)
        .await
        .unwrap();
    wait(&mut [&mut a, &mut b], "mute broadcast", 10, |c| {
        c[1].voice_states.iter().any(|v| v.user_id == ua && v.mute)
    })
    .await;
    wait(&mut [&mut a, &mut b], "speaking cleared", 10, |c| {
        !c[1].speaking.contains(&ua)
    })
    .await;
    pump_for(&mut [&mut a, &mut b], 300).await;
    b.reset_audio();
    pump_for(&mut [&mut a, &mut b], 800).await;
    assert!(b.played_frames > 10, "B's output keeps running");
    assert_eq!(b.loud_frames, 0, "server-muted audio must not be forwarded");

    // Unmute: audio flows again.
    s.srv
        .state
        .voice
        .moderate(&s.srv.state, s.guild, ua, Some(false), None, None, None)
        .await
        .unwrap();
    b.reset_audio();
    wait(&mut [&mut a, &mut b], "B hears A again", 20, |c| {
        c[1].loud_frames > 10
    })
    .await;

    // A self-mutes in the engine: nothing is sent.
    a.engine().set_mute(true);
    pump_for(&mut [&mut a, &mut b], 300).await;
    b.reset_audio();
    pump_for(&mut [&mut a, &mut b], 600).await;
    assert_eq!(b.loud_frames, 0, "self-muted engine must not transmit");
    a.engine().set_mute(false);

    // A leaves: B sees the voice state with no channel and loses the track.
    a.gw.send(&update(s.guild, None, false)).await;
    wait(&mut [&mut a, &mut b], "leave broadcast", 10, |c| {
        c[1].voice_states
            .iter()
            .any(|v| v.user_id == ua && v.channel_id.is_none())
    })
    .await;
    wait(&mut [&mut a, &mut b], "track removed", 20, |c| {
        !c[1].tracks.iter().any(|t| t.0 == ua)
    })
    .await;
    pump_for(&mut [&mut a, &mut b], 300).await;
    b.reset_audio();
    pump_for(&mut [&mut a, &mut b], 600).await;
    assert_eq!(b.loud_frames, 0, "no packets after leave");
    assert!(s.srv.state.voice.user_voice_state(ua).is_none());
    a.engine().leave();
    assert_eq!(s.srv.state.voice.connected_count(), 1);
    let _ = s.general;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connect_permission_is_enforced() {
    let s = setup().await;
    let carol = s.srv.user("carol").await;
    let dave = s.srv.user("dave").await; // not a member
    join_guild(&s.alice, &carol, s.general).await;
    let mut a = VoiceClient::new(&s.alice).await;
    let mut c = VoiceClient::new(&carol).await;
    let mut d = VoiceClient::new(&dave).await;
    let uc = c.me;

    // Deny CONNECT for carol on the voice channel.
    sqlx::query(
        "INSERT INTO permission_overwrites (channel_id, target_kind, target_id, allow, deny) \
         VALUES ($1, 'member', $2, 0, $3)",
    )
    .bind(s.voice.0)
    .bind(uc.0)
    .bind(Permissions::CONNECT.bits() as i64)
    .execute(&s.srv.state.db)
    .await
    .unwrap();
    s.srv.state.perms.invalidate_guild(s.guild);

    c.gw.send(&update(s.guild, Some(s.voice), false)).await;
    d.gw.send(&update(s.guild, Some(s.voice), false)).await;
    // Even unsolicited signalling from users not in voice is ignored.
    c.gw.send(&ClientMessage::VoiceSignal(VoiceSignal::Offer {
        sdp: "v=0".into(),
    }))
    .await;
    pump_for(&mut [&mut a, &mut c, &mut d], 1000).await;
    assert!(c.ready.is_none(), "carol must not get VOICE_READY");
    assert!(d.ready.is_none(), "non-member must not get VOICE_READY");
    assert_eq!(c.signals_seen, 0);
    assert!(!a.voice_states.iter().any(|v| v.user_id == uc));
    assert!(s.srv.state.voice.user_voice_state(uc).is_none());

    // Alice can still join.
    a.gw.send(&update(s.guild, Some(s.voice), false)).await;
    wait(&mut [&mut a], "alice ready", 10, |c| c[0].ready.is_some()).await;
}

/// A synthetic VP8 frame; every 10th is a keyframe.
fn vp8_frame(n: u64) -> Vec<u8> {
    let key = n.is_multiple_of(10);
    let tag: u32 = u32::from(!key) | (1 << 4) | (10 << 5);
    let mut v = vec![tag as u8, (tag >> 8) as u8, (tag >> 16) as u8];
    if key {
        v.extend_from_slice(&[0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00]);
    }
    v.extend((0..300u32).map(|i| (i as u8) ^ (n as u8)));
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn camera_video_is_forwarded_when_enabled() {
    let s = setup().await;
    let mut a = VoiceClient::new(&s.alice).await;
    let mut b = VoiceClient::new(&s.bob).await;
    let ua = a.me;
    // Join with video off first.
    a.gw.send(&update(s.guild, Some(s.voice), false)).await;
    b.gw.send(&update(s.guild, Some(s.voice), false)).await;
    wait(&mut [&mut a, &mut b], "ready", 10, |c| {
        c.iter().all(|c| c.ready.is_some())
    })
    .await;
    a.start_engine(true);
    b.start_engine(false);
    wait(&mut [&mut a, &mut b], "connected", 20, |c| {
        c.iter().all(|c| c.state == ConnectionState::Connected)
    })
    .await;

    // Frames are dropped while the voice state says video = false.
    let mut n = 0u64;
    let end = Instant::now() + Duration::from_millis(600);
    while Instant::now() < end {
        a.engine().push_video_frame(vp8_frame(n));
        n += 1;
        pump_for(&mut [&mut a, &mut b], 30).await;
    }
    assert!(b.video_frames.is_empty(), "video must require self_video");

    // Turn the camera on (requires STREAM): frames reach B, keyframe first.
    a.gw.send(&update(s.guild, Some(s.voice), true)).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while b.video_frames.len() < 15 {
        assert!(Instant::now() < deadline, "video never arrived");
        a.engine().push_video_frame(vp8_frame(n));
        n += 1;
        pump_for(&mut [&mut a, &mut b], 30).await;
    }
    assert!(b.tracks.contains(&(ua, TrackKind::Video)));
    let first = &b.video_frames[0];
    assert_eq!(first.user_id, ua);
    assert_eq!(first.kind, TrackKind::Video);
    assert!(first.keyframe, "SFU starts a subscriber on a keyframe");
    assert!(b.video_frames.iter().all(|f| f.data.len() >= 303));
}
