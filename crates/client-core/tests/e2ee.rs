//! End-to-end encryption against the real in-process server: client-core
//! [`E2eeManager`]s on several users / devices talking MLS through the
//! server's relay. Everything here is what the UI does, minus the UI.
#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use miackalvin_client_core::e2ee::{
    E2eeConfig, E2eeManager, E2eeStatus, MemoryCryptoStore, RestoreSecret,
};
use miackalvin_client_core::proto::gateway::Event;
use miackalvin_client_core::proto::models::*;
use miackalvin_client_core::proto::rest::*;
use miackalvin_client_core::proto::{ChannelId, DeviceId, MessageId, UserId};
use miackalvin_client_core::store::{Decrypted, Store};
use miackalvin_client_core::{Client, ClientConfig, Credentials, Draft, UploadData, UploadFile};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(45);

struct Dev {
    name: String,
    client: Client,
    e2ee: E2eeManager,
    store: MemoryCryptoStore,
    token: String,
}

impl Dev {
    fn user_id(&self) -> UserId {
        self.client.store().read(|s| s.my_user_id()).unwrap()
    }

    async fn device_id(&self) -> DeviceId {
        self.e2ee.device_id().await.unwrap()
    }

    fn decrypted(&self, m: MessageId) -> Option<Decrypted> {
        self.client.store().read(|s| s.decrypted(m).cloned())
    }

    async fn sees_text(&self, m: MessageId, text: &str) {
        let what = format!("{} decrypts {m} as {text:?}", self.name);
        eventually(
            &what,
            || matches!(self.decrypted(m), Some(Decrypted::Ok(b)) if b.content == text),
        )
        .await;
    }

    async fn send(&self, channel: ChannelId, text: &str) -> Message {
        self.client
            .send_message(channel, Draft::text(text))
            .await
            .unwrap_or_else(|e| panic!("{} sending {text:?}: {e}", self.name))
    }

    async fn member_of(&self, channel: ChannelId) {
        let what = format!("{} joins the group of {channel}", self.name);
        until(&what, || self.e2ee.is_member(channel)).await;
    }

    fn shutdown(&self) {
        self.e2ee.shutdown();
        self.client.disconnect();
    }
}

async fn until<F, Fut>(what: &str, f: F)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !f().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn eventually(what: &str, cond: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !cond() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn config(name: &str) -> E2eeConfig {
    E2eeConfig {
        device_name: name.into(),
        key_packages_min: 6,
        key_packages_target: 12,
        reconcile_step: Duration::from_millis(250),
        reconcile_max_delay: Duration::from_secs(2),
        ..Default::default()
    }
}

fn token_of(c: &Client) -> String {
    match c.http().credentials() {
        Credentials::Bearer(t) => t,
        other => panic!("unexpected credentials {other:?}"),
    }
}

/// Start an E2EE client for an existing session and wait until its device is set up.
async fn device(
    srv: &TestServer,
    name: &str,
    token: String,
    store: MemoryCryptoStore,
    cfg: E2eeConfig,
) -> Dev {
    let e2ee = E2eeManager::new(Arc::new(store.clone()), cfg);
    let mut cc = ClientConfig::new(srv.base.clone(), Credentials::Bearer(token.clone()));
    cc.e2ee = Arc::new(e2ee.clone());
    let client = Client::new(cc);
    client.connect();
    let what = format!("{name}: E2EE ready");
    eventually(&what, || {
        client
            .store()
            .read(|s: &Store| s.e2ee().status == E2eeStatus::Ready)
    })
    .await;
    Dev {
        name: name.into(),
        client,
        e2ee,
        store,
        token,
    }
}

/// A new session (= a new device) for an existing user.
async fn login(srv: &TestServer, username: &str, device_name: &str) -> String {
    let r = srv
        .anon()
        .login(&LoginRequest {
            username: username.into(),
            password: PASSWORD.into(),
            device_name: device_name.into(),
        })
        .await
        .unwrap();
    let LoginResponse::Success(auth) = r else {
        panic!("no MFA expected")
    };
    auth.token
}

/// Users who share a guild (so they may DM each other), each with one
/// E2EE device.
async fn users(srv: &TestServer, names: &[&str]) -> Vec<Dev> {
    let mut plain = Vec::new();
    for n in names {
        plain.push(srv.user(n).await);
    }
    let g = plain[0]
        .create_guild(&CreateGuildRequest {
            name: "Crypto club".into(),
            icon: None,
            template: None,
        })
        .await
        .unwrap();
    let general = g.channels.iter().find(|c| c.name == "general").unwrap().id;
    let inv = plain[0]
        .http()
        .create_invite(general, &CreateInviteRequest::default())
        .await
        .unwrap();
    for p in &plain[1..] {
        p.join_invite(&inv.code).await.unwrap();
    }
    let mut out = Vec::new();
    for (n, p) in names.iter().zip(plain) {
        let token = token_of(&p);
        p.disconnect();
        out.push(
            device(
                srv,
                &format!("{n}-1"),
                token,
                MemoryCryptoStore::new(),
                config(n),
            )
            .await,
        );
    }
    out
}

/// `a` opens an E2EE DM with `b`; returns once both devices are in the group.
async fn dm(a: &Dev, b: &Dev) -> ChannelId {
    let ch = a.client.open_dm(b.user_id()).await.unwrap();
    assert!(a.client.store().read(|s| s.channel(ch).unwrap().e2ee));
    eventually("DM reaches the recipient", || {
        b.client.store().read(|s| s.channel(ch).is_some())
    })
    .await;
    a.member_of(ch).await;
    b.member_of(ch).await;
    ch
}

// ─── (a) ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn dm_messages_round_trip_and_server_sees_only_ciphertext() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob"]).await;
    let bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    // Both devices were registered; the first device of each account also
    // published a cross-signing key and signed itself.
    for d in [&alice, &bob] {
        let view = d.client.store().read(|s| s.e2ee().clone());
        let dev = view.device.expect("device view");
        assert!(dev.cross_signed, "{}: first device is cross-signed", d.name);
        assert!(view.holds_master_key);
        assert_eq!(dev.fingerprint.split(' ').count(), 8);
    }
    let ch = dm(&alice, &bob).await;
    // Bob's device acknowledged the welcome it joined with: nothing pending.
    until("bob's welcome is acknowledged", || async {
        bob.client
            .http()
            .welcomes(&WelcomesQuery::default())
            .await
            .unwrap()
            .is_empty()
    })
    .await;

    let m1 = alice.send(ch, "hello bob 🔐").await;
    assert_eq!(m1.content, "", "server copy has no plaintext");
    assert!(m1.encrypted.is_some());
    bob.sees_text(m1.id, "hello bob 🔐").await;
    alice.sees_text(m1.id, "hello bob 🔐").await;

    let m2 = bob.send(ch, "hi alice").await;
    alice.sees_text(m2.id, "hi alice").await;
    bob.sees_text(m2.id, "hi alice").await;

    // Several in a row (ratchet advances, ordering preserved).
    let mut ids = vec![];
    for i in 0..5 {
        ids.push(alice.send(ch, &format!("burst {i}")).await.id);
    }
    for (i, id) in ids.iter().enumerate() {
        bob.sees_text(*id, &format!("burst {i}")).await;
    }

    // Edits are encrypted too and replace the plaintext on the other side.
    alice
        .client
        .edit_message(ch, m1.id, "hello bob (edited)".into())
        .await
        .unwrap();
    bob.sees_text(m1.id, "hello bob (edited)").await;

    // Mentions travel inside the ciphertext only: Bob's client finds his
    // after decrypting and counts it locally (badge + mention highlight).
    let bob_id = bob.user_id();
    let local_pings = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let lp = local_pings.clone();
    let _hook = bob.client.store().on_local_mention(move |lm| {
        assert!(
            lm.server_counted,
            "the server counts every DM message itself"
        );
        lp.fetch_add(1, Ordering::SeqCst);
    });
    let ping_text = format!("look <@{bob_id}> 👀");
    let ping = alice.send(ch, &ping_text).await;
    bob.sees_text(ping.id, &ping_text).await;
    eventually("bob's store counts the encrypted mention", || {
        bob.client.store().read(|s| s.local_mention_count(ch) == 1)
    })
    .await;
    bob.client.store().read(|s| {
        let m = s.messages(ch).and_then(|w| w.get(ping.id)).unwrap();
        assert!(s.mentions_me(m), "highlighted as a mention");
        assert!(s.mention_count(ch) >= 1, "mention badge on the DM");
        assert!(s.dm_badge().mentions >= 1);
        assert!(s.total_badge().mentions >= 1);
        assert!(matches!(
            s.decrypted(ping.id),
            Some(Decrypted::Ok(b)) if b.mentions == vec![bob_id]
        ));
    });
    assert_eq!(local_pings.load(Ordering::SeqCst), 1);
    // Alice's own copy isn't a mention for her.
    assert_eq!(alice.client.store().read(|s| s.local_mention_count(ch)), 0);
    // The server stored no mention metadata for it.
    let (mentions, everyone, ct): (Vec<uuid::Uuid>, bool, Option<Vec<u8>>) = sqlx::query_as(
        "SELECT mentions, mention_everyone, enc_ciphertext FROM messages WHERE id = $1",
    )
    .bind(ping.id.0)
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    assert!(mentions.is_empty() && !everyone);
    let needle = bob_id.to_string();
    let ct = ct.unwrap();
    assert!(!ct.windows(needle.len()).any(|w| w == needle.as_bytes()));
    // Reading the DM clears the local count like the server's.
    bob.client.ack(ch).await.unwrap();
    bob.client.store().read(|s| {
        assert_eq!(s.local_mention_count(ch), 0);
        assert_eq!(s.mention_count(ch), 0);
    });

    // History reload: fetched from the server again, shown from the cache.
    bob.client.load_latest(ch).await.unwrap();
    bob.sees_text(m2.id, "hi alice").await;
    bob.sees_text(ids[4], "burst 4").await;

    // Straight from Postgres: no plaintext, only ciphertext.
    for id in [m1.id, m2.id, ids[0]] {
        let (content, ct, sender): (String, Option<Vec<u8>>, Option<uuid::Uuid>) = sqlx::query_as(
            "SELECT content, enc_ciphertext, enc_sender_device FROM messages WHERE id = $1",
        )
        .bind(id.0)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
        assert_eq!(content, "");
        let ct = ct.expect("ciphertext stored");
        assert!(ct.len() > 32);
        for needle in [&b"hello bob"[..], b"hi alice", b"burst 0", b"edited"] {
            assert!(
                !ct.windows(needle.len()).any(|w| w == needle),
                "plaintext leaked into the database"
            );
        }
        assert!(sender.is_some());
    }
    // A sender_device spoof is rejected by the server.
    let mut forged = m2.encrypted.clone().unwrap();
    forged.sender_device = bob.device_id().await;
    let err = alice
        .client
        .http()
        .create_message(
            ch,
            &CreateMessageRequest {
                encrypted: Some(forged),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.status(), Some(400));
}

/// In an encrypted guild channel the server can't count mentions at all:
/// the badge comes from Bob's client alone, which also raises the usual
/// MENTION_CREATE notification locally.
#[tokio::test]
async fn mentions_in_encrypted_guild_channels_are_counted_locally() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob"]).await;
    let bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    let guild = alice
        .client
        .store()
        .read(|s| s.guilds().next().map(|g| g.guild.id))
        .unwrap();
    let ch = alice
        .client
        .http()
        .create_channel(
            guild,
            &CreateChannelRequest {
                name: "vault".into(),
                kind: ChannelKind::Text,
                topic: None,
                parent_id: None,
                position: None,
                nsfw: false,
                e2ee: true,
                overwrites: vec![],
                bitrate: None,
                user_limit: None,
                slowmode_secs: 0,
                available_tags: vec![],
            },
        )
        .await
        .unwrap()
        .id;
    for d in [&alice, &bob] {
        eventually("the channel reaches both", || {
            d.client.store().read(|s| s.channel(ch).is_some())
        })
        .await;
        d.client.ensure_loaded(ch).await.unwrap();
    }
    alice.member_of(ch).await;
    bob.member_of(ch).await;

    let notified = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n = notified.clone();
    let _hook = bob.client.on_event(move |ev| {
        if matches!(ev, Event::MentionCreate { channel_id, .. } if *channel_id == ch) {
            n.fetch_add(1, Ordering::SeqCst);
        }
    });

    let quiet = alice.send(ch, "just chatting").await;
    bob.sees_text(quiet.id, "just chatting").await;
    let text = format!("<@{}> the vault is open", bob.user_id());
    let ping = alice.send(ch, &text).await;
    bob.sees_text(ping.id, &text).await;
    eventually("bob's mention badge", || {
        bob.client.store().read(|s| s.mention_count(ch) == 1)
    })
    .await;
    bob.client.store().read(|s| {
        assert_eq!(s.local_mention_count(ch), 1);
        assert_eq!(s.guild_badge(guild).mentions, 1);
        let quiet = s.messages(ch).and_then(|w| w.get(quiet.id)).unwrap();
        assert!(!s.mentions_me(quiet));
    });
    assert_eq!(
        notified.load(Ordering::SeqCst),
        1,
        "local notification raised"
    );
    // The server knows nothing about it.
    let server: Option<i32> = sqlx::query_scalar(
        "SELECT mention_count FROM read_states WHERE user_id = $1 AND channel_id = $2",
    )
    .bind(bob.user_id().0)
    .bind(ch.0)
    .fetch_optional(&srv.state.db)
    .await
    .unwrap();
    assert_eq!(server.unwrap_or(0), 0);

    bob.client.ack(ch).await.unwrap();
    assert_eq!(bob.client.store().read(|s| s.mention_count(ch)), 0);
    assert_eq!(
        bob.client.store().read(|s| s.guild_badge(guild).mentions),
        0
    );
}

// ─── (b) ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn group_dm_multi_device_and_removed_member_cannot_read_on() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob", "carol"]).await;
    let carol = devs.pop().unwrap();
    let bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    let bob2 = device(
        &srv,
        "bob-2",
        login(&srv, "bob", "bob phone").await,
        MemoryCryptoStore::new(),
        config("bob phone"),
    )
    .await;
    assert_ne!(bob.device_id().await, bob2.device_id().await);

    let gdm = alice
        .client
        .http()
        .create_dm(&CreateDmRequest {
            recipients: vec![bob.user_id(), carol.user_id()],
            name: Some("trio".into()),
            e2ee: true,
        })
        .await
        .unwrap()
        .id;
    for d in [&alice, &bob, &bob2, &carol] {
        d.member_of(gdm).await;
    }
    until("all four devices in alice's view", || async {
        alice.e2ee.group_members(gdm).await.len() == 4
    })
    .await;

    let m = alice.send(gdm, "hi all").await;
    for d in [&bob, &bob2, &carol] {
        d.sees_text(m.id, "hi all").await;
    }
    let m = carol.send(gdm, "carol here").await;
    for d in [&alice, &bob, &bob2] {
        d.sees_text(m.id, "carol here").await;
    }
    // Bob's other device reads what his phone sent.
    let m = bob2.send(gdm, "from bob's phone").await;
    for d in [&alice, &bob, &carol] {
        d.sees_text(m.id, "from bob's phone").await;
    }

    // Alice removes Carol: the remaining devices evict Carol's device.
    let carol_dev = carol.device_id().await;
    alice
        .client
        .http()
        .remove_recipient(gdm, carol.user_id())
        .await
        .unwrap();
    until("carol's device evicted", || async {
        let m = alice.e2ee.group_members(gdm).await;
        !m.iter().any(|(_, d)| *d == carol_dev) && m.len() == 3
    })
    .await;
    let secret = alice.send(gdm, "after carol left").await;
    bob.sees_text(secret.id, "after carol left").await;
    bob2.sees_text(secret.id, "after carol left").await;
    // Carol never gets it from the server (no access) and can't decrypt it
    // even with the ciphertext in hand.
    assert!(carol.decrypted(secret.id).is_none());
    let err = carol.e2ee.decrypt_for_test(&secret).await.unwrap_err();
    assert!(!err.to_string().is_empty());
    assert!(
        carol
            .client
            .http()
            .mls_messages(gdm, &MlsQuery::default())
            .await
            .unwrap_err()
            .is_not_found()
    );
}

// ─── (c) ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn new_device_is_added_automatically_and_reads_new_messages() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob"]).await;
    let bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    let ch = dm(&alice, &bob).await;
    let before = alice.send(ch, "before the new device").await;
    bob.sees_text(before.id, "before the new device").await;

    // Bob signs in on a second device: nobody does anything by hand.
    let bob2 = device(
        &srv,
        "bob-2",
        login(&srv, "bob", "bob tablet").await,
        MemoryCryptoStore::new(),
        config("bob tablet"),
    )
    .await;
    bob2.member_of(ch).await;
    // Its device isn't cross-signed (the master key lives on bob-1) …
    let view = bob2.client.store().read(|s| s.e2ee().clone());
    assert!(!view.device.unwrap().cross_signed);
    assert!(!view.holds_master_key);

    let after = alice.send(ch, "after the new device").await;
    bob2.sees_text(after.id, "after the new device").await;
    bob.sees_text(after.id, "after the new device").await;
    let reply = bob2.send(ch, "hello from the tablet").await;
    alice.sees_text(reply.id, "hello from the tablet").await;
    bob.sees_text(reply.id, "hello from the tablet").await;

    // … and history from before it joined is out of reach (forward secrecy).
    bob2.client.load_latest(ch).await.unwrap();
    eventually("old message reported as undecryptable", || {
        matches!(bob2.decrypted(before.id), Some(Decrypted::Failed(r)) if r.contains("before this device joined"))
    })
    .await;

    // Alice was told about Bob's new device.
    eventually("key-change notice for bob", || {
        alice.client.store().read(|s| {
            s.e2ee().notices.iter().any(|n| {
                n.user == bob.user_id()
                    && matches!(&n.kind, miackalvin_client_core::e2ee::KeyNoticeKind::DeviceAdded { name } if name == "bob tablet")
            })
        })
    })
    .await;

    // Bob-1 holds the master key and can sign the new device.
    let b2 = bob2.device_id().await;
    bob.e2ee.refresh_user(bob.user_id()).await.unwrap();
    bob.e2ee.sign_device(b2).await.unwrap();
    bob2.e2ee.refresh_user(bob.user_id()).await.unwrap();
    assert!(
        bob2.client
            .store()
            .read(|s| s.e2ee().device.clone().unwrap().cross_signed)
    );

    // Revoking a device evicts it from the group.
    bob.e2ee.revoke_device(b2).await.unwrap();
    until("revoked device leaves the group", || async {
        !alice
            .e2ee
            .group_members(ch)
            .await
            .iter()
            .any(|(_, d)| *d == b2)
    })
    .await;
    let later = alice.send(ch, "after revocation").await;
    bob.sees_text(later.id, "after revocation").await;
    assert!(bob2.e2ee.decrypt_for_test(&later).await.is_err());
}

// ─── (d) ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn restart_restores_the_snapshot_and_keeps_working() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob"]).await;
    let bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    let ch = dm(&alice, &bob).await;
    let m1 = alice.send(ch, "sent before restart").await;
    let m2 = bob.send(ch, "received before restart").await;
    alice.sees_text(m2.id, "received before restart").await;
    bob.sees_text(m1.id, "sent before restart").await;
    let device_before = alice.device_id().await;
    let epoch_before = alice.e2ee.epoch(ch).await.unwrap();
    assert!(
        alice.store.keys().iter().any(|k| k.ends_with(":snapshot")),
        "snapshot persisted"
    );

    // "Quit" and start again with the same session + storage.
    alice.shutdown();
    let (token, store) = (alice.token.clone(), alice.store.clone());
    drop(alice);
    let alice = device(&srv, "alice-restarted", token, store, config("alice")).await;
    assert_eq!(
        alice.device_id().await,
        device_before,
        "same device after restart"
    );
    assert_eq!(alice.e2ee.epoch(ch).await.unwrap(), epoch_before);
    assert!(alice.e2ee.is_member(ch).await);

    // Old messages (own + received) come back from the encrypted cache.
    alice.client.load_latest(ch).await.unwrap();
    alice.sees_text(m1.id, "sent before restart").await;
    alice.sees_text(m2.id, "received before restart").await;

    // And the group keeps working both ways.
    let m3 = bob.send(ch, "after your restart").await;
    alice.sees_text(m3.id, "after your restart").await;
    let m4 = alice.send(ch, "still here").await;
    bob.sees_text(m4.id, "still here").await;
}

// ─── (e) ──────────────────────────────────────────────────────────────────

/// A commit hook that, once armed, makes the first commit wait for the other
/// device's first commit, so both POST for the same epoch.
fn racing(barrier: Arc<tokio::sync::Barrier>, armed: Arc<AtomicBool>) -> E2eeConfig {
    let mut cfg = config("racer");
    // Both act at once instead of staggering by rank.
    cfg.reconcile_step = Duration::ZERO;
    cfg.before_commit = Some(Arc::new(move |_ch| {
        let barrier = barrier.clone();
        let armed = armed.clone();
        Box::pin(async move {
            if armed.swap(false, Ordering::AcqRel) {
                barrier.wait().await;
            }
        })
    }));
    cfg
}

#[tokio::test]
async fn concurrent_adds_of_the_same_device_resolve_through_409() {
    let srv = TestServer::start().await;
    let alice0 = srv.user("alice").await;
    let bob0 = srv.user("bob").await;
    let g = alice0
        .create_guild(&CreateGuildRequest {
            name: "race".into(),
            icon: None,
            template: None,
        })
        .await
        .unwrap();
    let general = g.channels.iter().find(|c| c.name == "general").unwrap().id;
    let inv = alice0
        .http()
        .create_invite(general, &CreateInviteRequest::default())
        .await
        .unwrap();
    bob0.join_invite(&inv.code).await.unwrap();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let (arm_a, arm_b) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (ta, tb) = (token_of(&alice0), token_of(&bob0));
    alice0.disconnect();
    bob0.disconnect();
    let alice = device(
        &srv,
        "alice",
        ta,
        MemoryCryptoStore::new(),
        racing(barrier.clone(), arm_a.clone()),
    )
    .await;
    let bob = device(
        &srv,
        "bob",
        tb,
        MemoryCryptoStore::new(),
        racing(barrier.clone(), arm_b.clone()),
    )
    .await;
    let ch = dm(&alice, &bob).await;
    let warmup = alice.send(ch, "warm-up").await;
    bob.sees_text(warmup.id, "warm-up").await;
    let epoch = alice.e2ee.epoch(ch).await.unwrap();

    // Both existing devices will try to add Bob's new device at once.
    arm_a.store(true, Ordering::Release);
    arm_b.store(true, Ordering::Release);
    let bob2 = device(
        &srv,
        "bob-2",
        login(&srv, "bob", "bob laptop").await,
        MemoryCryptoStore::new(),
        config("bob laptop"),
    )
    .await;
    bob2.member_of(ch).await;
    eventually("both racers committed", || {
        !arm_a.load(Ordering::Acquire) && !arm_b.load(Ordering::Acquire)
    })
    .await;
    eventually("a 409 was handled", || {
        alice.e2ee.conflicts() + bob.e2ee.conflicts() >= 1
    })
    .await;

    // Exactly one add won: everyone agrees on members and epoch.
    let b2 = bob2.device_id().await;
    let want = {
        let mut v = vec![
            (alice.user_id(), alice.device_id().await),
            (bob.user_id(), bob.device_id().await),
            (bob.user_id(), b2),
        ];
        v.sort();
        v
    };
    for d in [&alice, &bob, &bob2] {
        let what = format!("{} converges", d.name);
        until(&what, || async { d.e2ee.group_members(ch).await == want }).await;
    }
    let e = alice.e2ee.epoch(ch).await.unwrap();
    assert_eq!(e, epoch + 1, "one commit for one add");
    assert_eq!(bob.e2ee.epoch(ch).await.unwrap(), e);
    assert_eq!(bob2.e2ee.epoch(ch).await.unwrap(), e);

    let m = alice.send(ch, "post-race").await;
    bob.sees_text(m.id, "post-race").await;
    bob2.sees_text(m.id, "post-race").await;
    let m = bob2.send(ch, "the new device talks").await;
    alice.sees_text(m.id, "the new device talks").await;
}

// ─── (f) ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn encrypted_attachments_round_trip() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob"]).await;
    let bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    let ch = dm(&alice, &bob).await;

    let data: Vec<u8> = (0..50_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let att = alice
        .client
        .upload_attachment(
            ch,
            UploadFile {
                filename: "plans.pdf".into(),
                content_type: "application/pdf".into(),
                data: UploadData::Bytes(data.clone()),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(att.filename, None, "the server never learns the name");
    let m = alice
        .client
        .send_message(
            ch,
            Draft {
                content: "see attached".into(),
                attachments: vec![att],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // What the server knows: an opaque blob.
    assert_eq!(m.attachments.len(), 1);
    assert_eq!(m.attachments[0].filename, "encrypted.bin");
    assert_eq!(m.attachments[0].content_type, "application/octet-stream");
    let raw = bob
        .client
        .http()
        .get_bytes(&bob.client.http().media_url(&m.attachments[0].key))
        .await
        .unwrap();
    assert_ne!(raw, data);
    assert!(!raw.windows(64).any(|w| w == &data[..64]));

    bob.sees_text(m.id, "see attached").await;
    let body = match bob.decrypted(m.id) {
        Some(Decrypted::Ok(b)) => b,
        other => panic!("{other:?}"),
    };
    assert_eq!(body.attachments.len(), 1);
    let meta = &body.attachments[0];
    assert_eq!(meta.filename, "plans.pdf");
    assert_eq!(meta.content_type, "application/pdf");
    assert_eq!(meta.size, data.len() as u64);
    assert_eq!(meta.key, m.attachments[0].key);
    assert_eq!(bob.e2ee.download_attachment(meta).await.unwrap(), data);
    // Alice's own copy carries the metadata too.
    match alice.decrypted(m.id) {
        Some(Decrypted::Ok(b)) => assert_eq!(b.attachments.len(), 1),
        other => panic!("{other:?}"),
    }
    // A tampered key fails the integrity check.
    let mut bad = meta.clone();
    bad.aes_key.0[0] ^= 1;
    assert!(bob.e2ee.download_attachment(&bad).await.is_err());
}

// ─── (g) ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn recovery_key_backup_restores_history_on_a_fresh_device() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob"]).await;
    let bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    let ch = dm(&alice, &bob).await;
    let m1 = alice.send(ch, "my own words").await;
    let m2 = bob.send(ch, "bob's words").await;
    alice.sees_text(m2.id, "bob's words").await;

    // Recovery setup: generate, show once, confirm by typing it back.
    let key = alice.e2ee.generate_recovery_key().unwrap();
    assert!(
        alice
            .e2ee
            .confirm_recovery_key("not the key")
            .await
            .is_err()
    );
    alice.e2ee.confirm_recovery_key(&key).await.unwrap();
    let backup = alice.client.http().key_backup().await.unwrap();
    assert!(!backup.ciphertext.is_empty());
    assert!(
        !backup.ciphertext.0.windows(8).any(|w| w == b"my own w"),
        "backup is encrypted"
    );
    let view = alice.client.store().read(|s| s.e2ee().backup.clone());
    assert_eq!(view.on_server, Some(true));
    assert!(view.auto);

    // A brand-new device of Alice (new browser): joins, but history predates it.
    let alice2 = device(
        &srv,
        "alice-2",
        login(&srv, "alice", "alice new laptop").await,
        MemoryCryptoStore::new(),
        config("alice new laptop"),
    )
    .await;
    alice2.member_of(ch).await;
    alice2.client.load_latest(ch).await.unwrap();
    eventually("history undecryptable before restore", || {
        matches!(alice2.decrypted(m2.id), Some(Decrypted::Failed(_)))
            && matches!(alice2.decrypted(m1.id), Some(Decrypted::Failed(_)))
    })
    .await;
    assert!(
        !alice2
            .client
            .store()
            .read(|s| s.e2ee().device.clone().unwrap().cross_signed)
    );

    // Wrong secrets are rejected.
    let wrong = alice2.e2ee.generate_recovery_key().unwrap();
    assert!(
        alice2
            .e2ee
            .restore_from_backup(RestoreSecret::RecoveryKey(wrong))
            .await
            .is_err()
    );
    assert!(
        alice2
            .e2ee
            .restore_from_backup(RestoreSecret::RecoveryKey("EsTj 3yST".into()))
            .await
            .is_err()
    );

    let report = alice2
        .e2ee
        .restore_from_backup(RestoreSecret::RecoveryKey(key.clone()))
        .await
        .unwrap();
    assert!(report.messages >= 2, "{report:?}");
    assert!(report.master_key);
    assert!(report.device_signed);
    alice2.sees_text(m1.id, "my own words").await;
    alice2.sees_text(m2.id, "bob's words").await;
    let view = alice2.client.store().read(|s| s.e2ee().clone());
    assert!(view.holds_master_key);
    assert!(
        view.device.unwrap().cross_signed,
        "restored master signed this device"
    );

    // New messages keep flowing to both of Alice's devices, and the backup
    // can be refreshed from the restored device.
    let m3 = bob.send(ch, "welcome back").await;
    alice2.sees_text(m3.id, "welcome back").await;
    alice.sees_text(m3.id, "welcome back").await;
    alice2.e2ee.backup_now().await.unwrap();
    let v2 = alice2.client.http().key_backup().await.unwrap().version;
    assert!(v2 > backup.version);
}

// ─── malicious server (audit 2026-12) ─────────────────────────────────────

fn e2ee_text(e: &miackalvin_client_core::ClientError) -> String {
    miackalvin_client_core::e2ee::manager::e2ee_message(e)
}

/// The server plays tricks with what it relays and stores: it replays a
/// ciphertext into another conversation (E2EE-01), swaps a master key while
/// the user compares safety numbers (E2EE-05), and relies on another member
/// having added a device the verifying user would never encrypt to (E2EE-02).
#[tokio::test]
async fn malicious_server_cannot_relocate_messages_or_bypass_verification() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob"]).await;
    let bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    let ch = dm(&alice, &bob).await;
    let m = alice.send(ch, "for bob, in our DM").await;
    bob.sees_text(m.id, "for bob, in our DM").await;

    // E2EE-01: the same ciphertext presented in another channel, under its
    // own id (cache hit) or a new one, is not shown there.
    for id in [m.id, MessageId::new()] {
        let mut moved = m.clone();
        moved.id = id;
        moved.channel_id = ChannelId::new();
        let err = bob.e2ee.decrypt_for_test(&moved).await.unwrap_err();
        assert!(e2ee_text(&err).contains("different conversation"), "{err}");
    }

    // E2EE-05: "verified" pins the key behind the safety number shown.
    let bob_id = bob.user_id();
    assert!(alice.e2ee.set_verified(bob_id, true).await.is_err());
    alice.e2ee.safety_number(bob_id).await.unwrap();
    let (real,): (Vec<u8>,) =
        sqlx::query_as("SELECT master_key FROM cross_signing_keys WHERE user_id = $1")
            .bind(bob_id.0)
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
    let set_master = |k: Vec<u8>| {
        let db = srv.state.db.clone();
        async move {
            sqlx::query("UPDATE cross_signing_keys SET master_key = $2 WHERE user_id = $1")
                .bind(bob_id.0)
                .bind(k)
                .execute(&db)
                .await
                .unwrap();
        }
    };
    set_master(vec![7u8; 32]).await;
    let err = alice.e2ee.set_verified(bob_id, true).await.unwrap_err();
    assert!(e2ee_text(&err).contains("changed"), "{err}");
    set_master(real).await;
    alice.e2ee.safety_number(bob_id).await.unwrap();
    alice.e2ee.set_verified(bob_id, true).await.unwrap();

    // E2EE-02: Bob signs in on a new, not-yet-cross-signed device. Bob's own
    // client adds it to the DM (trust on first use from his side), but Alice
    // verified Bob, so she must not encrypt to it.
    let bob2 = device(
        &srv,
        "bob-2",
        login(&srv, "bob", "bob phone").await,
        MemoryCryptoStore::new(),
        config("bob phone"),
    )
    .await;
    bob2.member_of(ch).await;
    let b2 = bob2.device_id().await;
    until("alice's group contains bob-2", || async {
        alice
            .e2ee
            .group_members(ch)
            .await
            .iter()
            .any(|(_, d)| *d == b2)
    })
    .await;
    let err = alice
        .client
        .send_message(ch, Draft::text("must not reach bob-2"))
        .await
        .unwrap_err();
    assert!(e2ee_text(&err).starts_with("Not sent"), "{err}");

    // Once Bob cross-signs it with the master key Alice verified, sending works.
    bob.e2ee.refresh_user(bob_id).await.unwrap();
    bob.e2ee.sign_device(b2).await.unwrap();
    let ok = alice.send(ch, "now signed").await;
    bob2.sees_text(ok.id, "now signed").await;
    bob.sees_text(ok.id, "now signed").await;
}

/// E2EE-04: when a device restores the master key it cross-signs *its own*
/// identity key, not whatever key the server lists for it.
#[tokio::test]
async fn restore_does_not_sign_a_server_substituted_device_key() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob"]).await;
    let _bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    let key = alice.e2ee.generate_recovery_key().unwrap();
    alice.e2ee.confirm_recovery_key(&key).await.unwrap();

    let alice2 = device(
        &srv,
        "alice-2",
        login(&srv, "alice", "alice new laptop").await,
        MemoryCryptoStore::new(),
        config("alice new laptop"),
    )
    .await;
    let a2 = alice2.device_id().await;
    // Any 32 bytes: a key the server (not alice-2) would hold the secret of.
    let ghost = vec![9u8; 32];
    sqlx::query("UPDATE devices SET identity_key = $2 WHERE id = $1")
        .bind(a2.0)
        .bind(&ghost)
        .execute(&srv.state.db)
        .await
        .unwrap();

    let report = alice2
        .e2ee
        .restore_from_backup(RestoreSecret::RecoveryKey(key))
        .await
        .unwrap();
    assert!(report.master_key);
    assert!(!report.device_signed, "{report:?}");
    let (sig,): (Option<Vec<u8>>,) =
        sqlx::query_as("SELECT cross_signature FROM devices WHERE id = $1")
            .bind(a2.0)
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
    assert!(sig.is_none(), "the ghost key was cross-signed");
}

/// Lost the only device holding the security key, with no backup: a new
/// device resets the key, verifies itself, and keeps chatting. Devices
/// signed by the old key drop out until they are set up again.
#[tokio::test]
async fn reset_security_key_on_a_new_device_without_the_old_one() {
    let srv = TestServer::start().await;
    let mut devs = users(&srv, &["alice", "bob"]).await;
    let bob = devs.pop().unwrap();
    let alice = devs.pop().unwrap();
    let ch = dm(&alice, &bob).await;
    let bob_id = bob.user_id();
    let b1 = bob.device_id().await;

    let bob2 = device(
        &srv,
        "bob-2",
        login(&srv, "bob", "bob phone").await,
        MemoryCryptoStore::new(),
        config("bob phone"),
    )
    .await;
    bob2.member_of(ch).await;
    let before = bob2.client.store().read(|s| s.e2ee().clone());
    assert!(!before.holds_master_key);
    assert!(!before.device.unwrap().cross_signed);
    let old_fp = before.master_fingerprint.clone().unwrap();

    // Bob's old computer is gone for good.
    bob.shutdown();
    bob2.e2ee.reset_security_key().await.unwrap();

    let after = bob2.client.store().read(|s| s.e2ee().clone());
    assert!(after.holds_master_key);
    assert!(after.device.clone().unwrap().cross_signed);
    assert_ne!(after.master_fingerprint.unwrap(), old_fp);
    let old = after
        .users
        .get(&bob_id)
        .and_then(|u| u.devices.iter().find(|d| d.id == b1))
        .map(|d| d.signature);
    assert_eq!(
        old,
        Some(miackalvin_client_core::e2ee::DeviceSignature::Invalid),
        "the old device's signature no longer counts"
    );

    // The old device leaves the conversation; the new one keeps working.
    until("old device removed from the group", || async {
        !alice
            .e2ee
            .group_members(ch)
            .await
            .iter()
            .any(|(_, d)| *d == b1)
    })
    .await;
    let m = alice.send(ch, "still here?").await;
    bob2.sees_text(m.id, "still here?").await;
    let r = bob2.send(ch, "yep, from my phone").await;
    alice.sees_text(r.id, "yep, from my phone").await;

    // Alice can verify the new key and keep sending: bob-2 is signed by it.
    alice.e2ee.refresh_user(bob_id).await.unwrap();
    alice.e2ee.safety_number(bob_id).await.unwrap();
    alice.e2ee.set_verified(bob_id, true).await.unwrap();
    let v = alice.send(ch, "verified you").await;
    bob2.sees_text(v.id, "verified you").await;
}
