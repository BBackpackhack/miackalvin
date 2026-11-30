//! End-to-end: two client-core clients against the real server.
#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use miackalvin_client_core::proto::gateway::close;
use miackalvin_client_core::proto::models::*;
use miackalvin_client_core::proto::rest::*;
use miackalvin_client_core::store::PendingState;
use miackalvin_client_core::{
    Client, ClientConfig, ConnectionState, Credentials, Draft, Http, Slices,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// alice owns a guild, bob joined through an invite. Returns the general channel.
async fn guild_with_two(srv: &TestServer) -> (Client, Client, GuildFull, ChannelId_) {
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = alice
        .create_guild(&CreateGuildRequest {
            name: "Rustaceans".into(),
            icon: None,
            template: None,
        })
        .await
        .unwrap();
    let general = g
        .channels
        .iter()
        .find(|c| c.name == "general")
        .expect("general")
        .id;
    let inv = alice
        .http()
        .create_invite(general, &CreateInviteRequest::default())
        .await
        .unwrap();
    // invite preview is public
    let preview = srv.anon().invite(&inv.code).await.unwrap();
    assert_eq!(preview.guild.name, "Rustaceans");
    let joined = bob.join_invite(&inv.code).await.unwrap();
    assert_eq!(joined.guild.id, g.guild.id);
    let gid = g.guild.id;
    wait_for(&bob, "guild in store", |s| s.guild(gid).is_some()).await;
    (alice, bob, g, general)
}

type ChannelId_ = miackalvin_client_core::proto::ChannelId;

#[tokio::test]
async fn register_login_and_ready() {
    let srv = TestServer::start().await;
    let info = srv.anon().instance().await.unwrap();
    assert!(!info.name.is_empty());
    let alice = srv.user("alice").await;
    let me = alice.store().read(|s| s.me().cloned()).unwrap();
    assert_eq!(me.profile.user.username, "alice");
    assert!(alice.connection_state().is_connected());

    // password login on a second "device"
    let r = srv
        .anon()
        .login(&LoginRequest {
            username: "alice".into(),
            password: PASSWORD.into(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap();
    let LoginResponse::Success(auth) = r else {
        panic!("no MFA expected")
    };
    let http = Http::new(srv.base.clone(), Credentials::Bearer(auth.token));
    assert_eq!(http.me().await.unwrap().profile.user.id, me.profile.user.id);
    let sessions = http.sessions().await.unwrap();
    assert_eq!(sessions.len(), 2);

    // wrong password → typed API error
    let err = srv
        .anon()
        .login(&LoginRequest {
            username: "alice".into(),
            password: "wrong password!!".into(),
            device_name: String::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.status(), Some(401));

    // settings round-trip through the optimistic helper
    let saved = alice
        .update_settings(|s| {
            s.compact_mode = true;
            s.font_scale = Some(1.1);
        })
        .await
        .unwrap();
    assert!(saved.compact_mode);
    assert!(alice.store().read(|s| s.settings().compact_mode));
}

#[tokio::test]
async fn totp_second_factor_login() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let setup = alice.http().totp_setup().await.unwrap();
    let secret = base32::decode(
        base32::Alphabet::Rfc4648 { padding: false },
        &setup.secret_base32,
    )
    .expect("base32 secret");
    let totp = miackalvin_server::auth::totp::build(&secret, "alice", "test").unwrap();
    let codes = alice
        .http()
        .totp_enable(&TotpEnableRequest {
            code: totp.generate_current().unwrap(),
        })
        .await
        .unwrap();
    assert!(!codes.recovery_codes.is_empty());

    let anon = srv.anon();
    let req = LoginRequest {
        username: "alice".into(),
        password: PASSWORD.into(),
        device_name: "phone".into(),
    };
    let login = || anon.login(&req);
    let LoginResponse::Mfa { mfa } = login().await.unwrap() else {
        panic!("expected MFA challenge")
    };
    assert!(mfa.totp);
    let ok = srv
        .anon()
        .mfa_totp(&MfaTotpRequest {
            ticket: mfa.ticket,
            code: totp.generate_current().unwrap(),
        })
        .await
        .unwrap();
    assert!(!ok.token.is_empty());
    // recovery code works once
    let LoginResponse::Mfa { mfa } = login().await.unwrap() else {
        panic!("expected MFA challenge")
    };
    srv.anon()
        .mfa_totp(&MfaTotpRequest {
            ticket: mfa.ticket,
            code: codes.recovery_codes[0].clone(),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn messages_flow_into_store_with_optimistic_reconciliation() {
    let srv = TestServer::start().await;
    let (alice, bob, g, general) = guild_with_two(&srv).await;
    let gid = g.guild.id;
    let bob_id = bob.store().read(|s| s.my_user_id()).unwrap();

    // Both open the channel.
    alice.load_latest(general).await.unwrap();
    bob.load_latest(general).await.unwrap();
    bob.subscribe_guild(gid, vec![general]);

    // Track that bob's subscribers are notified about the channel.
    let notified = Arc::new(AtomicUsize::new(0));
    let n = notified.clone();
    let _sub = bob.store().subscribe(move |c| {
        if c.channels.contains(&general) {
            n.fetch_add(1, Ordering::SeqCst);
        }
    });

    let sent = alice
        .send_message(general, Draft::text(format!("hi <@{bob_id}>")))
        .await
        .unwrap();
    assert!(sent.nonce.is_some());
    // optimistic copy reconciled: no pending left, exactly one copy
    wait_for(&alice, "alice reconciled", |s| {
        s.messages(general).is_some_and(|w| {
            w.pending.is_empty() && w.messages.iter().filter(|m| m.id == sent.id).count() == 1
        })
    })
    .await;
    // bob receives MESSAGE_CREATE into the store
    wait_for(&bob, "bob got message", |s| {
        s.messages(general)
            .is_some_and(|w| w.get(sent.id).is_some())
    })
    .await;
    assert!(notified.load(Ordering::SeqCst) > 0);
    // unread + mention badge for bob, none for alice (own message)
    wait_for(&bob, "mention counted", |s| s.mention_count(general) >= 1).await;
    bob.store().read(|s| {
        assert!(s.is_unread(general));
        let b = s.guild_badge(gid);
        assert!(b.unread && b.mentions >= 1);
    });
    assert!(!alice.store().read(|s| s.is_unread(general)));

    // reading clears the badge locally (the ack route may not exist yet)
    let _ = bob.ack(general).await;
    bob.store().read(|s| {
        assert!(!s.is_unread(general));
        assert_eq!(s.mention_count(general), 0);
    });

    // reply from bob: alice's store sees the reference
    let reply = bob
        .send_message(
            general,
            Draft {
                content: "hey!".into(),
                reply_to: Some(sent.id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(reply.kind, MessageKind::Reply);
    wait_for(&alice, "alice got reply", |s| {
        s.messages(general)
            .and_then(|w| w.get(reply.id))
            .is_some_and(|m| m.referenced.as_ref().is_some_and(|r| r.id == sent.id))
    })
    .await;

    // history paging from a fresh client merges with live state
    let carol_view = Client::new(ClientConfig::new(
        srv.base.clone(),
        alice.http().credentials(),
    ));
    carol_view.load_latest(general).await.unwrap();
    carol_view.store().read(|s| {
        let w = s.messages(general).unwrap();
        assert!(w.loaded);
        assert!(!w.has_more_before, "short history fits in one page");
        let ids: Vec<_> = w.messages.iter().map(|m| m.id).collect();
        assert!(ids.windows(2).all(|p| p[0] < p[1]), "ascending");
        assert_eq!(ids.last(), Some(&reply.id));
    });
}

#[tokio::test]
async fn failed_send_stays_pending_until_discarded() {
    let srv = TestServer::start().await;
    let (alice, _bob, _g, general) = guild_with_two(&srv).await;
    let too_long = "x".repeat(miackalvin_client_core::proto::limits::MESSAGE_CONTENT_MAX + 1);
    let err = alice
        .send_message(general, Draft::text(too_long))
        .await
        .unwrap_err();
    assert_eq!(err.status(), Some(400));
    let nonce = alice.store().read(|s| {
        let w = s.messages(general).unwrap();
        assert_eq!(w.pending.len(), 1);
        assert!(matches!(w.pending[0].state, PendingState::Failed(_)));
        w.pending[0].nonce.clone()
    });
    // retry fails again (same content) and stays failed
    assert!(alice.retry_message(general, &nonce).await.is_err());
    alice.discard_message(general, &nonce);
    assert!(
        alice
            .store()
            .read(|s| s.messages(general).unwrap().pending.is_empty())
    );
}

#[tokio::test]
async fn reconnect_resumes_without_missing_events() {
    let srv = TestServer::start().await;
    let (alice, bob, _g, general) = guild_with_two(&srv).await;
    bob.load_latest(general).await.unwrap();
    let gw = bob.gateway().unwrap();
    let before = gw.stats();
    assert_eq!(before.identifies, 1);

    // Drop bob's socket abruptly and send while he is gone.
    gw.force_drop(Duration::from_millis(1200));
    wait_for(&bob, "reconnecting state", |s| {
        !s.connection().is_connected()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut ids = vec![];
    for i in 0..5 {
        let m = alice
            .send_message(general, Draft::text(format!("while away {i}")))
            .await
            .unwrap();
        ids.push(m.id);
    }
    wait_for(&bob, "all missed messages replayed", |s| {
        s.messages(general)
            .is_some_and(|w| ids.iter().all(|id| w.get(*id).is_some()))
    })
    .await;
    wait_for(&bob, "connected again", |s| {
        matches!(s.connection(), ConnectionState::Connected { resumed: true })
    })
    .await;
    let after = gw.stats();
    assert_eq!(after.identifies, 1, "resumed, not re-identified");
    assert!(after.resumes >= 1);
    assert_eq!(after.session_id, before.session_id);
    // ordering preserved, no duplicates
    bob.store().read(|s| {
        let w = s.messages(general).unwrap();
        let got: Vec<_> = w
            .messages
            .iter()
            .map(|m| m.id)
            .filter(|id| ids.contains(id))
            .collect();
        assert_eq!(got, ids);
    });

    // live events keep flowing on the resumed socket
    let m = alice
        .send_message(general, Draft::text("after resume"))
        .await
        .unwrap();
    wait_for(&bob, "live after resume", |s| {
        s.messages(general).is_some_and(|w| w.get(m.id).is_some())
    })
    .await;
}

#[tokio::test]
async fn presence_updates_propagate() {
    let srv = TestServer::start().await;
    let (alice, bob, _g, _general) = guild_with_two(&srv).await;
    let bob_id = bob.store().read(|s| s.my_user_id()).unwrap();
    let v = alice.store().read(|s| s.version(Slices::PRESENCES));
    bob.set_presence(
        Status::Dnd,
        Some(CustomStatus {
            text: Some("shipping".into()),
            emoji: None,
            expires_at: None,
        }),
    );
    wait_for(&alice, "bob is dnd", |s| s.status(bob_id) == Status::Dnd).await;
    alice.store().read(|s| {
        assert!(s.version(Slices::PRESENCES) > v);
        let p = s.presence(bob_id).unwrap();
        assert_eq!(
            p.custom_status.as_ref().and_then(|c| c.text.as_deref()),
            Some("shipping")
        );
    });
    // our own presence is reflected locally right away
    assert_eq!(bob.store().read(|s| s.status(bob_id)), Status::Dnd);
    // invisible looks offline to others
    bob.set_presence(Status::Invisible, None);
    wait_for(&alice, "bob appears offline", |s| {
        s.status(bob_id) == Status::Offline
    })
    .await;
}

#[tokio::test]
async fn non_members_cannot_see_guild_traffic() {
    let srv = TestServer::start().await;
    let (alice, _bob, g, general) = guild_with_two(&srv).await;
    let eve = srv.user("eve").await;
    assert!(
        eve.http()
            .guild(g.guild.id)
            .await
            .unwrap_err()
            .is_not_found()
    );
    assert!(eve.load_latest(general).await.unwrap_err().is_not_found());
    alice
        .send_message(general, Draft::text("members only"))
        .await
        .unwrap();
    never(&eve, 400, |s| s.messages(general).is_some()).await;
    assert!(eve.store().read(|s| s.guild(g.guild.id).is_none()));
}

#[tokio::test]
async fn invalid_token_is_fatal() {
    let srv = TestServer::start().await;
    let c = Client::new(ClientConfig::new(
        srv.base.clone(),
        Credentials::Bearer("mk_not_a_real_token".into()),
    ));
    c.connect();
    wait_for(&c, "fatal close", |s| {
        matches!(s.connection(), ConnectionState::Failed { code: Some(code), .. } if *code == close::AUTH_FAILED)
    })
    .await;
    assert!(!c.store().read(|s| s.is_ready()));
    assert!(c.http().me().await.unwrap_err().is_unauthorized());
}
