//! Bans (with message purge + voice disconnect) and the audit log.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[tokio::test]
async fn ban_flow() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let dave = srv.user("dave").await;
    let (alice_id, bob_id, carol_id, dave_id) = (
        uid(&alice).await,
        uid(&bob).await,
        uid(&carol).await,
        uid(&dave).await,
    );
    let g = make_guild(&alice, "Bans").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    for c in [&bob, &carol] {
        join(&alice, &g, c).await;
    }
    let b1 = send(&bob, general, "spam 1").await;
    let b2 = send(&bob, general, "spam 2").await;
    let keep = send(&carol, general, "innocent").await;
    let mut bob_gw = bob.gateway().await;
    let mut carol_gw = carol.gateway().await;

    // authorization
    missing(
        bob.put::<(), _>(
            routes::GUILD_BAN,
            &[&gid, &carol_id],
            &BanRequest::default(),
        )
        .await,
    );
    missing(bob.get::<Vec<Ban>>(routes::GUILD_BANS, &[&gid]).await);
    fails(dave.get::<Vec<Ban>>(routes::GUILD_BANS, &[&gid]).await, 404);
    let banner = make_role(&alice, gid, "banner", Permissions::BAN_MEMBERS).await;
    grant(&alice, gid, carol_id, banner.id).await;
    fails(
        carol
            .put::<(), _>(
                routes::GUILD_BAN,
                &[&gid, &alice_id],
                &BanRequest::default(),
            )
            .await,
        403,
    );
    fails(
        carol
            .put::<(), _>(
                routes::GUILD_BAN,
                &[&gid, &carol_id],
                &BanRequest::default(),
            )
            .await,
        400,
    );
    fails(
        carol
            .put::<(), _>(
                routes::GUILD_BAN,
                &[&gid, &bob_id],
                &BanRequest {
                    reason: None,
                    delete_message_secs: 8 * 86_400,
                },
            )
            .await,
        400,
    );
    fails(
        carol
            .put::<(), _>(
                routes::GUILD_BAN,
                &[&gid, &UserId::new()],
                &BanRequest::default(),
            )
            .await,
        404,
    );

    carol
        .put::<(), _>(
            routes::GUILD_BAN,
            &[&gid, &bob_id],
            &BanRequest {
                reason: Some("spamming".into()),
                delete_message_secs: 3600,
            },
        )
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::GuildDelete { guild_id, .. } if *guild_id == gid).then_some(())
        })
        .await;
    carol_gw
        .expect(|e| {
            matches!(e, Event::MemberRemove { user_id, .. } if *user_id == bob_id).then_some(())
        })
        .await;
    carol_gw
        .expect(|e| matches!(e, Event::BanAdd { user_id, .. } if *user_id == bob_id).then_some(()))
        .await;
    let purged = carol_gw
        .expect(|e| match e {
            Event::MessageDeleteBulk { message_ids, .. } => Some(message_ids.clone()),
            _ => None,
        })
        .await;
    assert!(purged.contains(&b1.id) && purged.contains(&b2.id));
    assert!(!purged.contains(&keep.id));
    let history: Vec<Message> = carol
        .get(routes::CHANNEL_MESSAGES, &[&general])
        .await
        .unwrap();
    assert!(
        history
            .iter()
            .all(|m| m.author.id != bob_id || m.kind != MessageKind::Default)
    );
    assert!(history.iter().any(|m| m.id == keep.id));

    let bans: Vec<Ban> = carol.get(routes::GUILD_BANS, &[&gid]).await.unwrap();
    assert_eq!(bans.len(), 1);
    assert_eq!(bans[0].user.id, bob_id);
    assert_eq!(bans[0].reason.as_deref(), Some("spamming"));
    assert_eq!(bans[0].moderator_id, carol_id);

    // banned users can't rejoin
    let inv: Invite = alice
        .post(
            routes::CHANNEL_INVITES,
            &[&general],
            &CreateInviteRequest::default(),
        )
        .await
        .unwrap();
    let rejoin = fails(
        bob.post_empty::<GuildFull>(routes::INVITE, &[&inv.code])
            .await,
        403,
    );
    assert_eq!(rejoin.body.code, ErrorCode::Banned);

    // pre-emptive ban of a non-member
    alice
        .put_empty(routes::GUILD_BAN, &[&gid, &dave_id])
        .await
        .unwrap();
    fails(
        dave.post_empty::<GuildFull>(routes::INVITE, &[&inv.code])
            .await,
        403,
    );

    // unban
    let eve = srv.user("eve").await;
    join(&alice, &g, &eve).await;
    missing(eve.delete(routes::GUILD_BAN, &[&gid, &bob_id]).await);
    carol
        .delete(routes::GUILD_BAN, &[&gid, &bob_id])
        .await
        .unwrap();
    carol_gw
        .expect(|e| {
            matches!(e, Event::BanRemove { user_id, .. } if *user_id == bob_id).then_some(())
        })
        .await;
    fails(carol.delete(routes::GUILD_BAN, &[&gid, &bob_id]).await, 404);
    let _: GuildFull = bob.post_empty(routes::INVITE, &[&inv.code]).await.unwrap();

    let log: Vec<AuditLogEntry> = alice.get(routes::GUILD_AUDIT_LOG, &[&gid]).await.unwrap();
    assert!(log.iter().any(|e| e.action == AuditAction::MemberBan
        && e.reason.as_deref() == Some("spamming")
        && e.actor_id == Some(carol_id)));
    assert!(log.iter().any(|e| e.action == AuditAction::MemberUnban));
}

#[tokio::test]
async fn ban_disconnects_voice() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Voice").await;
    let gid = g.guild.id;
    let vc = g
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .unwrap()
        .id;
    join(&alice, &g, &bob).await;
    let mut alice_gw = alice.gateway().await;
    let mut bob_gw = bob.gateway().await;
    join_voice(&mut bob_gw, bob_id, gid, vc).await;
    alice_gw
        .expect(|e| matches!(e, Event::VoiceStateUpdate(v) if v.user_id == bob_id && v.channel_id == Some(vc)).then_some(()))
        .await;
    alice
        .put_empty(routes::GUILD_BAN, &[&gid, &bob_id])
        .await
        .unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::VoiceStateUpdate(v) if v.user_id == bob_id && v.channel_id.is_none())
                .then_some(())
        })
        .await;
    assert!(srv.state.voice.user_voice_state(bob_id).is_none());
}

#[tokio::test]
async fn audit_log_queries() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let (alice_id, bob_id) = (uid(&alice).await, uid(&bob).await);
    let g = make_guild(&alice, "Audit").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let auditor = make_role(
        &alice,
        gid,
        "auditor",
        Permissions::VIEW_AUDIT_LOG | Permissions::MANAGE_CHANNELS,
    )
    .await;
    grant(&alice, gid, bob_id, auditor.id).await;
    for i in 0..3 {
        make_channel(
            &alice,
            gid,
            &channel_req(&format!("c{i}"), ChannelKind::Text),
        )
        .await;
    }
    make_channel(&bob, gid, &channel_req("bobs", ChannelKind::Text)).await;

    fails(
        carol
            .get::<Vec<AuditLogEntry>>(routes::GUILD_AUDIT_LOG, &[&gid])
            .await,
        404,
    );
    let all: Vec<AuditLogEntry> = bob.get(routes::GUILD_AUDIT_LOG, &[&gid]).await.unwrap();
    assert!(all.windows(2).all(|w| w[0].id > w[1].id), "newest first");
    let created: Vec<AuditLogEntry> = bob
        .get_q(
            routes::GUILD_AUDIT_LOG,
            &[&gid],
            &AuditLogQuery {
                action: Some(AuditAction::ChannelCreate),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(created.len(), 4);
    let by_bob: Vec<AuditLogEntry> = bob
        .get_q(
            routes::GUILD_AUDIT_LOG,
            &[&gid],
            &AuditLogQuery {
                action: Some(AuditAction::ChannelCreate),
                user_id: Some(bob_id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(by_bob.len(), 1);
    let page: Vec<AuditLogEntry> = bob
        .get_q(
            routes::GUILD_AUDIT_LOG,
            &[&gid],
            &AuditLogQuery {
                action: Some(AuditAction::ChannelCreate),
                limit: Some(2),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.len(), 2);
    let next: Vec<AuditLogEntry> = bob
        .get_q(
            routes::GUILD_AUDIT_LOG,
            &[&gid],
            &AuditLogQuery {
                action: Some(AuditAction::ChannelCreate),
                before: Some(page[1].id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(next.len(), 2);
    assert!(next.iter().all(|e| e.actor_id == Some(alice_id)));

    // losing the permission revokes access immediately
    alice
        .delete(routes::GUILD_MEMBER_ROLE, &[&gid, &bob_id, &auditor.id])
        .await
        .unwrap();
    missing(
        bob.get::<Vec<AuditLogEntry>>(routes::GUILD_AUDIT_LOG, &[&gid])
            .await,
    );
}
