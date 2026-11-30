//! Channel CRUD, overwrites (with visibility fan-out), typing, acks,
//! announcement following / crossposting and group-DM recipients.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::OverwriteTarget;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[tokio::test]
async fn channel_get_patch_delete() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = make_guild(&alice, "Guild").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let mut bob_gw = bob.gateway().await;
    let ch = make_channel(&alice, gid, &channel_req("news", ChannelKind::Text)).await;

    let got: Channel = bob.get(routes::CHANNEL, &[&ch.id]).await.unwrap();
    assert_eq!(got.name, "news");
    fails(carol.get::<Channel>(routes::CHANNEL, &[&ch.id]).await, 404);

    let patch = UpdateChannelRequest {
        name: Some("Breaking News".into()),
        topic: Patch::Set("hot takes".into()),
        slowmode_secs: Some(30),
        nsfw: Some(true),
        ..Default::default()
    };
    missing(
        bob.patch::<Channel, _>(routes::CHANNEL, &[&ch.id], &patch)
            .await,
    );
    fails(
        carol
            .patch::<Channel, _>(routes::CHANNEL, &[&ch.id], &patch)
            .await,
        404,
    );
    let updated: Channel = alice
        .patch(routes::CHANNEL, &[&ch.id], &patch)
        .await
        .unwrap();
    assert_eq!(updated.name, "breaking-news");
    assert_eq!(updated.topic.as_deref(), Some("hot takes"));
    assert_eq!(updated.slowmode_secs, 30);
    assert!(updated.nsfw);
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelUpdate(c) if c.id == ch.id && c.slowmode_secs == 30)
                .then_some(())
        })
        .await;
    // slow mode applies right away (cache invalidated)
    send(&bob, ch.id, "first").await;
    let slow = fails(
        bob.post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&ch.id],
            &CreateMessageRequest {
                content: "second".into(),
                ..Default::default()
            },
        )
        .await,
        429,
    );
    assert_eq!(slow.body.code, ErrorCode::SlowMode);

    // validation
    let bad = fails(
        alice
            .patch::<Channel, _>(
                routes::CHANNEL,
                &[&ch.id],
                &UpdateChannelRequest {
                    slowmode_secs: Some(limits::SLOWMODE_MAX_SECS + 1),
                    bitrate: Some(64_000),
                    archived: Some(true),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    assert!(bad.body.fields.contains_key("slowmode_secs"));
    assert!(bad.body.fields.contains_key("bitrate"));
    assert!(bad.body.fields.contains_key("archived"));

    // clear topic
    let cleared: Channel = alice
        .patch(
            routes::CHANNEL,
            &[&ch.id],
            &UpdateChannelRequest {
                topic: Patch::Clear,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(cleared.topic.is_none());

    // audit
    let log: Vec<AuditLogEntry> = alice
        .get_q(
            routes::GUILD_AUDIT_LOG,
            &[&gid],
            &AuditLogQuery {
                action: Some(AuditAction::ChannelUpdate),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!log.is_empty());

    // delete
    missing(bob.delete(routes::CHANNEL, &[&ch.id]).await);
    alice.delete(routes::CHANNEL, &[&ch.id]).await.unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelDelete { channel_id, .. } if *channel_id == ch.id)
                .then_some(())
        })
        .await;
    fails(bob.get::<Channel>(routes::CHANNEL, &[&ch.id]).await, 404);

    // deleting a category un-parents its children; deleting the system channel updates the guild
    let cat = make_channel(&alice, gid, &channel_req("cat", ChannelKind::Category)).await;
    let mut kid = channel_req("kid", ChannelKind::Text);
    kid.parent_id = Some(cat.id);
    let kid = make_channel(&alice, gid, &kid).await;
    alice.delete(routes::CHANNEL, &[&cat.id]).await.unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelUpdate(c) if c.id == kid.id && c.parent_id.is_none())
                .then_some(())
        })
        .await;
    let general = chan(&g, "general");
    alice.delete(routes::CHANNEL, &[&general]).await.unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::GuildUpdate(g) if g.system_channel_id.is_none()).then_some(())
        })
        .await;
}

#[tokio::test]
async fn overwrites_drive_visibility() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Guild").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut bob_gw = bob.gateway().await;
    let mut carol_gw = carol.gateway().await;
    let secret = make_channel(&alice, gid, &channel_req("secret", ChannelKind::Text)).await;
    let _: Channel = bob.get(routes::CHANNEL, &[&secret.id]).await.unwrap();

    // hide from @everyone → bob & carol get CHANNEL_DELETE; access is gone immediately
    overwrite(
        &alice,
        secret.id,
        OverwriteTarget::Role(gid.everyone_role()),
        Permissions::empty(),
        Permissions::VIEW_CHANNEL,
    )
    .await;
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelDelete { channel_id, .. } if *channel_id == secret.id)
                .then_some(())
        })
        .await;
    carol_gw
        .expect(|e| {
            matches!(e, Event::ChannelDelete { channel_id, .. } if *channel_id == secret.id)
                .then_some(())
        })
        .await;
    fails(
        bob.get::<Channel>(routes::CHANNEL, &[&secret.id]).await,
        404,
    );

    // member overwrite lets bob back in → CHANNEL_CREATE for bob only
    overwrite(
        &alice,
        secret.id,
        OverwriteTarget::Member(bob_id),
        Permissions::VIEW_CHANNEL,
        Permissions::empty(),
    )
    .await;
    bob_gw
        .expect(|e| matches!(e, Event::ChannelCreate(c) if c.id == secret.id).then_some(()))
        .await;
    let _: Channel = bob.get(routes::CHANNEL, &[&secret.id]).await.unwrap();
    carol_gw
        .expect_none(
            300,
            |e| matches!(e, Event::ChannelCreate(c) if c.id == secret.id),
        )
        .await;

    // messages in the channel reach bob but never carol
    let m = send(&alice, secret.id, "psst").await;
    bob_gw
        .expect(|e| matches!(e, Event::MessageCreate(x) if x.id == m.id).then_some(()))
        .await;
    carol_gw
        .expect_none(
            300,
            |e| matches!(e, Event::MessageCreate(x) if x.id == m.id),
        )
        .await;

    // overwrite update keeps viewers informed with CHANNEL_UPDATE
    overwrite(
        &alice,
        secret.id,
        OverwriteTarget::Member(bob_id),
        Permissions::VIEW_CHANNEL,
        Permissions::SEND_MESSAGES,
    )
    .await;
    bob_gw
        .expect(|e| matches!(e, Event::ChannelUpdate(c) if c.id == secret.id).then_some(()))
        .await;
    missing(
        bob.post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&secret.id],
            &CreateMessageRequest {
                content: "x".into(),
                ..Default::default()
            },
        )
        .await,
    );

    // deleting the member overwrite revokes access again
    alice
        .delete(routes::CHANNEL_OVERWRITE, &[&secret.id, &"member", &bob_id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelDelete { channel_id, .. } if *channel_id == secret.id)
                .then_some(())
        })
        .await;
    fails(
        bob.get::<Channel>(routes::CHANNEL, &[&secret.id]).await,
        404,
    );

    // authorization: non-manager, bad kind, unknown target, privileged bits
    let general = chan(&g, "general");
    missing(
        bob.put::<(), _>(
            routes::CHANNEL_OVERWRITE,
            &[&general, &"member", &bob_id],
            &SetOverwriteRequest {
                allow: Permissions::empty(),
                deny: Permissions::empty(),
            },
        )
        .await,
    );
    let req = SetOverwriteRequest {
        allow: Permissions::empty(),
        deny: Permissions::SEND_MESSAGES,
    };
    fails(
        alice
            .put::<(), _>(
                routes::CHANNEL_OVERWRITE,
                &[&general, &"bogus", &bob_id],
                &req,
            )
            .await,
        404,
    );
    fails(
        alice
            .put::<(), _>(
                routes::CHANNEL_OVERWRITE,
                &[&general, &"role", &RoleId::new()],
                &req,
            )
            .await,
        404,
    );
    let perm_mod = make_role(&alice, gid, "perm-mod", Permissions::MANAGE_ROLES).await;
    grant(&alice, gid, bob_id, perm_mod.id).await;
    // bob may manage overwrites now, but not grant bits he lacks (MENTION_EVERYONE)
    bob.put::<(), _>(
        routes::CHANNEL_OVERWRITE,
        &[&general, &"role", &gid.everyone_role()],
        &SetOverwriteRequest {
            allow: Permissions::empty(),
            deny: Permissions::ATTACH_FILES,
        },
    )
    .await
    .unwrap();
    missing(
        bob.put::<(), _>(
            routes::CHANNEL_OVERWRITE,
            &[&general, &"role", &gid.everyone_role()],
            &SetOverwriteRequest {
                allow: Permissions::MENTION_EVERYONE,
                deny: Permissions::empty(),
            },
        )
        .await,
    );
    // threads and DMs have no overwrites
    let audit: Vec<AuditLogEntry> = alice
        .get_q(
            routes::GUILD_AUDIT_LOG,
            &[&gid],
            &AuditLogQuery {
                action: Some(AuditAction::OverwriteUpdate),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(audit.len() >= 4);
}

#[tokio::test]
async fn typing_and_ack() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let alice_id = uid(&alice).await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Guild").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let mut alice_gw = alice.gateway().await;
    let mut bob_gw = bob.gateway().await;

    bob.post_empty::<()>(routes::CHANNEL_TYPING, &[&general])
        .await
        .unwrap();
    alice_gw
        .expect(|e| matches!(e, Event::TypingStart { user_id, channel_id, .. } if *user_id == bob_id && *channel_id == general).then_some(()))
        .await;
    fails(
        carol
            .post_empty::<()>(routes::CHANNEL_TYPING, &[&general])
            .await,
        404,
    );
    overwrite(
        &alice,
        general,
        OverwriteTarget::Member(bob_id),
        Permissions::empty(),
        Permissions::SEND_MESSAGES,
    )
    .await;
    missing(
        bob.post_empty::<()>(routes::CHANNEL_TYPING, &[&general])
            .await,
    );

    // ack resets mention count and reports to own sessions
    let m = send(&alice, general, &format!("hey <@{bob_id}>")).await;
    bob_gw
        .expect(|e| {
            matches!(e, Event::MentionCreate { message_id, .. } if *message_id == m.id)
                .then_some(())
        })
        .await;
    bob.post::<(), _>(
        routes::CHANNEL_ACK,
        &[&general],
        &AckRequest { message_id: m.id },
    )
    .await
    .unwrap();
    let rs = bob_gw
        .expect(|e| match e {
            Event::ReadStateUpdate(r) if r.channel_id == general => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(rs.last_read_message_id, Some(m.id));
    assert_eq!(rs.mention_count, 0);
    // "mark unread": acking an older message counts the mentions after it
    let older = send(&alice, general, "plain").await;
    let _ = send(&alice, general, &format!("again <@{bob_id}>")).await;
    bob.post::<(), _>(
        routes::CHANNEL_ACK,
        &[&general],
        &AckRequest {
            message_id: older.id,
        },
    )
    .await
    .unwrap();
    let rs = bob_gw
        .expect(|e| match e {
            Event::ReadStateUpdate(r) if r.last_read_message_id == Some(older.id) => {
                Some(r.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(rs.mention_count, 1);
    fails(
        bob.post::<(), _>(
            routes::CHANNEL_ACK,
            &[&general],
            &AckRequest {
                message_id: MessageId::new(),
            },
        )
        .await,
        404,
    );
    fails(
        carol
            .post::<(), _>(
                routes::CHANNEL_ACK,
                &[&general],
                &AckRequest { message_id: m.id },
            )
            .await,
        404,
    );
    let _ = alice_id;
    let _ = gid;
}

#[tokio::test]
async fn follow_and_crosspost() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let ga = make_guild(&alice, "Source").await;
    let news = make_channel(
        &alice,
        ga.guild.id,
        &channel_req("news", ChannelKind::Announcement),
    )
    .await;
    join(&alice, &ga, &bob).await;
    join(&alice, &ga, &carol).await;
    let gb = make_guild(&bob, "Sink").await;
    let sink = chan(&gb, "general");
    let mut bob_gw = bob.gateway().await;

    // only announcement channels can be followed
    fails(
        bob.post::<(), _>(
            routes::CHANNEL_FOLLOWERS,
            &[&chan(&ga, "general")],
            &FollowChannelRequest {
                target_channel_id: sink,
            },
        )
        .await,
        400,
    );
    // carol can't see bob's guild → target unknown
    fails(
        carol
            .post::<(), _>(
                routes::CHANNEL_FOLLOWERS,
                &[&news.id],
                &FollowChannelRequest {
                    target_channel_id: sink,
                },
            )
            .await,
        400,
    );
    // carol joins bob's guild but lacks MANAGE_WEBHOOKS there
    join(&bob, &gb, &carol).await;
    missing(
        carol
            .post::<(), _>(
                routes::CHANNEL_FOLLOWERS,
                &[&news.id],
                &FollowChannelRequest {
                    target_channel_id: sink,
                },
            )
            .await,
    );
    bob.post::<(), _>(
        routes::CHANNEL_FOLLOWERS,
        &[&news.id],
        &FollowChannelRequest {
            target_channel_id: sink,
        },
    )
    .await
    .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelUpdate(c) if c.id == sink && c.followed.contains(&news.id))
                .then_some(())
        })
        .await;

    let post = send(&alice, news.id, "v1.0 released!").await;
    // non-author without MANAGE_MESSAGES can't publish
    missing(
        carol
            .post_empty::<()>(routes::CROSSPOST, &[&news.id, &post.id])
            .await,
    );
    alice
        .post_empty::<()>(routes::CROSSPOST, &[&news.id, &post.id])
        .await
        .unwrap();
    let copy = bob_gw
        .expect(|e| match e {
            Event::MessageCreate(m) if m.channel_id == sink && m.kind == MessageKind::Crosspost => {
                Some(m.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(copy.content, "v1.0 released!");
    let original = bob_gw
        .expect(|e| match e {
            Event::MessageUpdate(m) if m.id == post.id => Some(m.clone()),
            _ => None,
        })
        .await;
    assert!(original.flags.contains(MessageFlags::CROSSPOSTED));
    fails(
        alice
            .post_empty::<()>(routes::CROSSPOST, &[&news.id, &post.id])
            .await,
        409,
    );
    // regular channels can't crosspost
    let m = send(&alice, chan(&ga, "general"), "hi").await;
    fails(
        alice
            .post_empty::<()>(routes::CROSSPOST, &[&chan(&ga, "general"), &m.id])
            .await,
        400,
    );
}

#[tokio::test]
async fn group_dm_recipients() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let dave = srv.user("dave").await;
    let stranger = srv.user("stranger").await;
    let (bob_id, carol_id, dave_id, stranger_id) = (
        uid(&bob).await,
        uid(&carol).await,
        uid(&dave).await,
        uid(&stranger).await,
    );
    let g = make_guild(&alice, "Friends").await;
    for c in [&bob, &carol, &dave] {
        join(&alice, &g, c).await;
    }
    let mut carol_gw = carol.gateway().await;
    let mut bob_gw = bob.gateway().await;
    let gdm: Channel = alice
        .post(
            routes::ME_CHANNELS,
            &[],
            &CreateDmRequest {
                recipients: vec![bob_id, dave_id],
                name: Some("Squad".into()),
                e2ee: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(gdm.kind, ChannelKind::GroupDm);
    assert_eq!(gdm.recipients.len(), 3);

    // owner adds carol
    alice
        .put_empty(routes::CHANNEL_RECIPIENT, &[&gdm.id, &carol_id])
        .await
        .unwrap();
    carol_gw
        .expect(|e| matches!(e, Event::ChannelCreate(c) if c.id == gdm.id).then_some(()))
        .await;
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelUpdate(c) if c.id == gdm.id && c.recipients.len() == 4)
                .then_some(())
        })
        .await;
    // non-owner can't add; strangers can't be added
    fails(
        bob.put_empty(routes::CHANNEL_RECIPIENT, &[&gdm.id, &dave_id])
            .await,
        403,
    );
    fails(
        alice
            .put_empty(routes::CHANNEL_RECIPIENT, &[&gdm.id, &stranger_id])
            .await,
        403,
    );
    fails(
        stranger
            .put_empty(routes::CHANNEL_RECIPIENT, &[&gdm.id, &stranger_id])
            .await,
        404,
    );
    // only the owner edits the group
    fails(
        bob.patch::<Channel, _>(
            routes::CHANNEL,
            &[&gdm.id],
            &UpdateChannelRequest {
                name: Some("Mine".into()),
                ..Default::default()
            },
        )
        .await,
        403,
    );
    let renamed: Channel = alice
        .patch(
            routes::CHANNEL,
            &[&gdm.id],
            &UpdateChannelRequest {
                name: Some("Crew".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.name, "Crew");
    bob_gw
        .expect(|e| matches!(e, Event::ChannelUpdate(c) if c.name == "Crew").then_some(()))
        .await;

    // owner removes carol; bob can't remove others but can leave
    alice
        .delete(routes::CHANNEL_RECIPIENT, &[&gdm.id, &carol_id])
        .await
        .unwrap();
    carol_gw
        .expect(|e| {
            matches!(e, Event::ChannelDelete { channel_id, .. } if *channel_id == gdm.id)
                .then_some(())
        })
        .await;
    fails(carol.get::<Channel>(routes::CHANNEL, &[&gdm.id]).await, 404);
    fails(
        bob.delete(routes::CHANNEL_RECIPIENT, &[&gdm.id, &dave_id])
            .await,
        403,
    );
    bob.delete(routes::CHANNEL_RECIPIENT, &[&gdm.id, &bob_id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelDelete { channel_id, .. } if *channel_id == gdm.id)
                .then_some(())
        })
        .await;
    // the owner leaving hands ownership to someone else
    alice.delete(routes::CHANNEL, &[&gdm.id]).await.unwrap();
    let after: Channel = dave.get(routes::CHANNEL, &[&gdm.id]).await.unwrap();
    assert_eq!(after.owner_id, Some(dave_id));
    assert_eq!(after.recipients.len(), 1);
    // 1:1 DMs have no recipients endpoint
    let dm: Channel = alice
        .post(
            routes::ME_CHANNELS,
            &[],
            &CreateDmRequest {
                recipients: vec![bob_id],
                name: None,
                e2ee: true,
            },
        )
        .await
        .unwrap();
    fails(
        alice
            .put_empty(routes::CHANNEL_RECIPIENT, &[&dm.id, &carol_id])
            .await,
        400,
    );
}
