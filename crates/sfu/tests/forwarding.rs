//! SFU end-to-end tests over real UDP on loopback, using the native str0m
//! client peer from `miackalvin-voice-native` with synthetic payloads.

#![allow(clippy::unwrap_used)]

use miackalvin_proto::models::{TrackKind, VideoQuality, VoiceSignal};
use miackalvin_proto::{ChannelId, UserId};
use miackalvin_sfu::{ParticipantId, Publish, Sfu, SfuConfig, SfuEvent};
use miackalvin_voice_native::peer::{Peer, PeerConfig, PeerEvent};
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;

enum Cmd {
    Signal(VoiceSignal),
    /// Send this "Opus" payload every 20 ms (None = stop).
    Audio(Option<Vec<u8>>),
    /// Send synthetic VP8 frames every 50 ms (None = stop).
    Video(bool),
    Close,
}

#[derive(Default, Debug)]
struct Seen {
    audio: HashMap<UserId, u64>,
    video: HashMap<UserId, u64>,
    video_keyframes: u64,
    last_audio: Option<Vec<u8>>,
    last_video: Option<Vec<u8>>,
    speaking: Vec<UserId>,
    viewers: HashMap<UserId, u32>,
    connected: bool,
}

struct Client {
    id: ParticipantId,
    tx: mpsc::Sender<Cmd>,
    rx: mpsc::Receiver<PeerEvent>,
    seen: Seen,
}

/// A synthetic VP8 frame: keyframes carry a valid key-frame header.
fn vp8_frame(n: u64) -> Vec<u8> {
    let key = n.is_multiple_of(10);
    // frame tag: P bit (0 = key), version 0, show_frame, first partition size 10
    let tag: u32 = (u32::from(!key)) | (1 << 4) | (10 << 5);
    let mut v = vec![tag as u8, (tag >> 8) as u8, (tag >> 16) as u8];
    if key {
        v.extend_from_slice(&[0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00]);
    }
    v.extend((0..200u32).map(|i| (i as u8).wrapping_add(n as u8)));
    v
}

fn spawn_client(user: UserId, video: bool) -> Client {
    let (tx, cmd_rx) = mpsc::channel::<Cmd>();
    let (ev_tx, rx) = mpsc::channel();
    let cfg = PeerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        audio: true,
        video,
    };
    std::thread::spawn(move || {
        let mut peer = Peer::new(&cfg, Some(user)).unwrap();
        for e in peer.take_events() {
            let _ = ev_tx.send(e);
        }
        let mut audio: Option<Vec<u8>> = None;
        let mut video = false;
        let mut ts = 0u64;
        let mut vn = 0u64;
        let mut next_audio = Instant::now();
        let mut next_video = Instant::now();
        loop {
            loop {
                match cmd_rx.try_recv() {
                    Ok(Cmd::Signal(s)) => peer.handle_signal(s),
                    Ok(Cmd::Audio(a)) => audio = a,
                    Ok(Cmd::Video(v)) => video = v,
                    Ok(Cmd::Close) | Err(mpsc::TryRecvError::Disconnected) => {
                        peer.close();
                        return;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            let now = Instant::now();
            if now >= next_audio {
                next_audio += Duration::from_millis(20);
                if let Some(a) = &audio {
                    peer.send_audio(a, ts, -20.0, false);
                }
                ts += 960;
            }
            if now >= next_video {
                next_video += Duration::from_millis(50);
                if video {
                    peer.send_video(&vp8_frame(vn));
                    vn += 1;
                }
            }
            let until = next_audio
                .min(next_video)
                .min(Instant::now() + Duration::from_millis(5));
            for e in peer.poll(until) {
                if ev_tx.send(e).is_err() {
                    return;
                }
            }
        }
    });
    Client {
        id: ParticipantId::new(user, format!("gw-{user}")),
        tx,
        rx,
        seen: Seen::default(),
    }
}

struct World {
    sfu: Sfu,
    events: UnboundedReceiver<SfuEvent>,
    clients: Vec<Client>,
}

impl World {
    fn new() -> Self {
        let (sfu, events) = Sfu::start(SfuConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            public_ip: None,
            ..Default::default()
        })
        .unwrap();
        assert_ne!(sfu.local_addr().port(), 0);
        assert_eq!(sfu.candidate_addr().ip().to_string(), "127.0.0.1");
        Self {
            sfu,
            events,
            clients: vec![],
        }
    }

    async fn add(&mut self, room: ChannelId, video: bool) -> usize {
        let c = spawn_client(UserId::new(), video);
        self.sfu.join(room, c.id.clone()).await.unwrap();
        self.clients.push(c);
        self.clients.len() - 1
    }

    /// Route signals both ways and record media until `cond` holds.
    async fn pump_until(&mut self, what: &str, mut cond: impl FnMut(&World) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            while let Ok(ev) = self.events.try_recv() {
                if let SfuEvent::Signal { to, signal } = ev
                    && let Some(c) = self.clients.iter().find(|c| c.id == to)
                {
                    let _ = c.tx.send(Cmd::Signal(signal));
                }
            }
            let mut outgoing = vec![];
            for c in &mut self.clients {
                while let Ok(e) = c.rx.try_recv() {
                    match e {
                        PeerEvent::Signal(s) => outgoing.push((c.id.clone(), s)),
                        PeerEvent::Audio(f) => {
                            if let Some(u) = f.user_id {
                                *c.seen.audio.entry(u).or_default() += 1;
                            }
                            c.seen.last_audio = Some(f.data.to_vec());
                        }
                        PeerEvent::Video(f) => {
                            if let Some(u) = f.user_id {
                                *c.seen.video.entry(u).or_default() += 1;
                            }
                            if f.keyframe {
                                c.seen.video_keyframes += 1;
                            }
                            c.seen.last_video = Some(f.data.to_vec());
                        }
                        PeerEvent::Speaking(u) => c.seen.speaking = u,
                        PeerEvent::StreamViewers { user_id, count } => {
                            c.seen.viewers.insert(user_id, count);
                        }
                        PeerEvent::State(s) => {
                            c.seen.connected = s == miackalvin_voice_api::ConnectionState::Connected
                        }
                        PeerEvent::Tracks(_) => {}
                    }
                }
            }
            for (id, s) in outgoing {
                route(&self.sfu, id, s).await;
            }
            if cond(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn reset_counts(&mut self) {
        for c in &mut self.clients {
            c.seen.audio.clear();
            c.seen.video.clear();
            c.seen.video_keyframes = 0;
        }
    }
}

async fn route(sfu: &Sfu, id: ParticipantId, s: VoiceSignal) {
    let r = match s {
        VoiceSignal::Offer { sdp } => sfu.handle_offer(id, sdp).await,
        VoiceSignal::ClientAnswer { sdp } => sfu.handle_answer(id, sdp).await,
        VoiceSignal::Candidate { candidate, .. } => sfu.handle_candidate(id, candidate).await,
        VoiceSignal::TrackMap { tracks } => {
            sfu.declare_tracks(id, tracks.into_iter().map(|t| (t.mid, t.kind)).collect())
                .await
        }
        VoiceSignal::WatchStream { user_id, watch } => sfu.watch_stream(id, user_id, watch).await,
        VoiceSignal::SetVideoQuality { user_id, quality } => {
            sfu.set_video_quality(id, user_id, quality).await
        }
        _ => Ok(()),
    };
    r.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn audio_forwarding_mute_deaf_speaking_and_leave() {
    let room = ChannelId::new();
    let mut w = World::new();
    let a = w.add(room, false).await;
    let b = w.add(room, false).await;
    let ua = w.clients[a].id.user;
    let ub = w.clients[b].id.user;

    w.pump_until("both connected", |w| {
        w.clients.iter().all(|c| c.seen.connected)
    })
    .await;
    // B sees A's track in its forwarded set.
    let sfu = w.sfu.clone();
    let bid = w.clients[b].id.clone();
    w.pump_until("track forwarded", |_| true).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let info = sfu.info(bid.clone()).await.unwrap().unwrap();
        if info
            .tracks_out
            .iter()
            .any(|t| t.user_id == ua && t.kind == TrackKind::Audio)
        {
            break;
        }
        assert!(Instant::now() < deadline, "A's track never opened for B");
        w.pump_until("tick", |_| true).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // A talks: B receives the exact payload; B speaking list contains A.
    let payload = vec![0xAB; 120];
    w.clients[a]
        .tx
        .send(Cmd::Audio(Some(payload.clone())))
        .unwrap();
    w.pump_until("B hears A", |w| {
        w.clients[b].seen.audio.get(&ua).copied().unwrap_or(0) > 10
    })
    .await;
    assert_eq!(w.clients[b].seen.last_audio.as_deref(), Some(&payload[..]));
    assert!(
        !w.clients[a].seen.audio.contains_key(&ua),
        "no echo to self"
    );
    w.pump_until("speaking", |w| w.clients[b].seen.speaking.contains(&ua))
        .await;

    // Server mute: A's audio is dropped and A stops speaking.
    w.sfu
        .set_server_mute(w.clients[a].id.clone(), true)
        .await
        .unwrap();
    w.pump_until("not speaking", |w| w.clients[b].seen.speaking.is_empty())
        .await;
    w.reset_counts();
    w.pump_until("settle", |_| true).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    w.pump_until("drain", |_| true).await;
    assert_eq!(w.clients[b].seen.audio.get(&ua).copied().unwrap_or(0), 0);

    // Unmute; deafen B: still nothing for B.
    w.sfu
        .set_server_mute(w.clients[a].id.clone(), false)
        .await
        .unwrap();
    w.sfu.set_deaf(w.clients[b].id.clone(), true).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    w.reset_counts();
    tokio::time::sleep(Duration::from_millis(300)).await;
    w.pump_until("drain", |_| true).await;
    assert_eq!(w.clients[b].seen.audio.get(&ua).copied().unwrap_or(0), 0);
    w.sfu
        .set_deaf(w.clients[b].id.clone(), false)
        .await
        .unwrap();
    w.pump_until("B hears A again", |w| {
        w.clients[b].seen.audio.get(&ua).copied().unwrap_or(0) > 5
    })
    .await;

    // B talks too; A hears B.
    w.clients[b]
        .tx
        .send(Cmd::Audio(Some(vec![0xCD; 90])))
        .unwrap();
    w.pump_until("A hears B", |w| {
        w.clients[a].seen.audio.get(&ub).copied().unwrap_or(0) > 5
    })
    .await;

    // A leaves: B's track map no longer has A, nothing more arrives.
    let aid = w.clients[a].id.clone();
    w.sfu.leave(aid.clone()).await.unwrap();
    assert!(w.sfu.info(aid).await.unwrap().is_none());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        w.pump_until("tick", |_| true).await;
        let info = sfu.info(bid.clone()).await.unwrap().unwrap();
        if info.tracks_out.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "A's track not removed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.reset_counts();
    tokio::time::sleep(Duration::from_millis(300)).await;
    w.pump_until("drain", |_| true).await;
    assert_eq!(w.clients[b].seen.audio.get(&ua).copied().unwrap_or(0), 0);
    let stats = w.sfu.stats().await.unwrap();
    assert_eq!(stats.participants, 1);
    assert!(stats.frames_forwarded > 10);
    for c in &w.clients {
        let _ = c.tx.send(Cmd::Close);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn video_forwarding_requires_publish_permission_and_keyframe() {
    let room = ChannelId::new();
    let mut w = World::new();
    let a = w.add(room, true).await;
    let b = w.add(room, false).await;
    let ua = w.clients[a].id.user;
    w.pump_until("both connected", |w| {
        w.clients.iter().all(|c| c.seen.connected)
    })
    .await;
    w.clients[a].tx.send(Cmd::Video(true)).unwrap();
    // Not allowed to publish video yet (voice state video=false).
    tokio::time::sleep(Duration::from_millis(500)).await;
    w.pump_until("drain", |_| true).await;
    assert_eq!(w.clients[b].seen.video.get(&ua).copied().unwrap_or(0), 0);

    w.sfu
        .set_publish(
            w.clients[a].id.clone(),
            Publish {
                audio: true,
                video: true,
                screen: false,
            },
        )
        .await
        .unwrap();
    w.pump_until("B receives A's video", |w| {
        w.clients[b].seen.video.get(&ua).copied().unwrap_or(0) > 5
    })
    .await;
    // The first forwarded frame is a keyframe (SFU waits for one).
    assert!(w.clients[b].seen.video_keyframes >= 1);
    let last = w.clients[b].seen.last_video.clone().unwrap();
    assert!(last.len() > 200, "payload forwarded intact");
    let info = w.sfu.info(w.clients[b].id.clone()).await.unwrap().unwrap();
    assert!(
        info.tracks_out
            .iter()
            .any(|t| t.kind == TrackKind::Video && t.user_id == ua)
    );
    // Quality preference on a non-simulcast stream keeps forwarding.
    w.sfu
        .set_video_quality(w.clients[b].id.clone(), ua, VideoQuality::Low)
        .await
        .unwrap();
    w.reset_counts();
    w.pump_until("still forwarding", |w| {
        w.clients[b].seen.video.get(&ua).copied().unwrap_or(0) > 3
    })
    .await;
    for c in &w.clients {
        let _ = c.tx.send(Cmd::Close);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screen_share_only_reaches_watchers() {
    let room = ChannelId::new();
    let mut w = World::new();
    let a = w.add(room, true).await;
    let b = w.add(room, false).await;
    let c = w.add(room, false).await;
    let ua = w.clients[a].id.user;
    // A declares its video m-line as a screen share.
    let aid = w.clients[a].id.clone();
    w.pump_until("all connected", |w| {
        w.clients.iter().all(|c| c.seen.connected)
    })
    .await;
    let info = w.sfu.info(aid.clone()).await.unwrap().unwrap();
    let video_mid = info
        .tracks_in
        .iter()
        .find(|(_, k, _)| *k == TrackKind::Video)
        .map(|(m, _, _)| m.clone())
        .unwrap();
    w.sfu
        .declare_tracks(aid.clone(), vec![(video_mid, TrackKind::ScreenVideo)])
        .await
        .unwrap();
    w.sfu
        .set_publish(
            aid.clone(),
            Publish {
                audio: true,
                video: false,
                screen: true,
            },
        )
        .await
        .unwrap();
    w.clients[a].tx.send(Cmd::Video(true)).unwrap();
    // Only B watches.
    w.sfu
        .watch_stream(w.clients[b].id.clone(), ua, true)
        .await
        .unwrap();
    w.pump_until("B gets the stream", |w| {
        w.clients[b].seen.video.get(&ua).copied().unwrap_or(0) > 5
    })
    .await;
    assert_eq!(w.clients[c].seen.video.get(&ua).copied().unwrap_or(0), 0);
    // Everyone in the room (incl. the streamer) learns the viewer count.
    w.pump_until("viewer count 1", |w| {
        [a, c]
            .iter()
            .all(|&i| w.clients[i].seen.viewers.get(&ua) == Some(&1))
    })
    .await;
    let cinfo = w.sfu.info(w.clients[c].id.clone()).await.unwrap().unwrap();
    assert!(
        !cinfo
            .tracks_out
            .iter()
            .any(|t| t.kind == TrackKind::ScreenVideo)
    );
    // B stops watching → its m-line is stopped and the count drops to 0.
    w.sfu
        .watch_stream(w.clients[b].id.clone(), ua, false)
        .await
        .unwrap();
    w.pump_until("viewer count 0", |w| {
        w.clients[a].seen.viewers.get(&ua) == Some(&0)
    })
    .await;
    let bid = w.clients[b].id.clone();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        w.pump_until("tick", |_| true).await;
        let info = w.sfu.info(bid.clone()).await.unwrap().unwrap();
        if !info
            .tracks_out
            .iter()
            .any(|t| t.kind == TrackKind::ScreenVideo)
        {
            break;
        }
        assert!(Instant::now() < deadline, "screen track not stopped");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for c in &w.clients {
        let _ = c.tx.send(Cmd::Close);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_timeout_and_room_bookkeeping() {
    let (sfu, mut events) = Sfu::start(SfuConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_ip: Some("127.0.0.1".parse().unwrap()),
        connect_timeout: Duration::from_millis(300),
        ..Default::default()
    })
    .unwrap();
    let r1 = ChannelId::new();
    let r2 = ChannelId::new();
    let p = ParticipantId::new(UserId::new(), "s1");
    let q = ParticipantId::new(UserId::new(), "s2");
    sfu.join(r1, p.clone()).await.unwrap();
    sfu.join(r1, q.clone()).await.unwrap();
    assert_eq!(sfu.room(r1).await.unwrap().len(), 2);
    // moving rooms
    sfu.join(r2, q.clone()).await.unwrap();
    assert_eq!(sfu.room(r1).await.unwrap(), vec![p.clone()]);
    assert_eq!(sfu.info(q.clone()).await.unwrap().unwrap().room, r2);
    // same user from another session replaces the old participant
    let p2 = ParticipantId::new(p.user, "s3");
    sfu.join(r1, p2.clone()).await.unwrap();
    assert!(sfu.info(p.clone()).await.unwrap().is_none());
    // unknown participant errors
    assert!(sfu.handle_offer(p.clone(), "v=0".into()).await.is_err());
    // invalid SDP is rejected
    assert!(
        sfu.handle_offer(p2.clone(), "garbage".into())
            .await
            .is_err()
    );
    // never-connected participants time out
    let mut timed_out = vec![];
    let deadline = Instant::now() + Duration::from_secs(5);
    while timed_out.len() < 2 {
        let ev = tokio::time::timeout_at(deadline.into(), events.recv())
            .await
            .expect("timeout events")
            .unwrap();
        if let SfuEvent::TimedOut(id) = ev {
            timed_out.push(id);
        }
    }
    assert!(timed_out.contains(&p2) && timed_out.contains(&q));
    assert_eq!(sfu.stats().await.unwrap().participants, 0);
}

/// Audit 2026-12 (SFU-01): a client can't make the SFU hold unbounded remote
/// ICE candidates.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_candidates_are_capped_per_session() {
    let room = ChannelId::new();
    let mut w = World::new();
    let a = w.add(room, false).await;
    w.pump_until("connected", |w| w.clients[a].seen.connected)
        .await;
    let id = w.clients[a].id.clone();
    let mut accepted = 0;
    let mut rejected = 0;
    for port in 0..100u16 {
        let c = format!(
            "candidate:{port} 1 udp 2130706431 127.0.0.1 {} typ host",
            20_000 + port
        );
        match w.sfu.handle_candidate(id.clone(), c).await {
            Ok(()) => accepted += 1,
            Err(_) => rejected += 1,
        }
    }
    assert!(accepted <= 32, "accepted {accepted}");
    assert!(rejected >= 68, "rejected {rejected}");
    // The session itself is unaffected.
    w.pump_until("still connected", |w| w.clients[a].seen.connected)
        .await;
}
