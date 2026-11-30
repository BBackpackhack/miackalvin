//! Friends, blocks, DMs / group DMs, bookmarks, mentions inbox, notifications.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::OverwriteTarget;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

async fn befriend_request(c: &Client, username: &str) -> Res<()> {
    c.post(
        routes::ME_FRIEND_REQUESTS,
        &[],
        &FriendRequest {
            username: username.into(),
        },
    )
    .await
}

fn rel_kind(rels: &[Relationship], user: UserId) -> Option<RelationshipKind> {
    rels.iter().find(|r| r.user.id == user).map(|r| r.kind)
}

#[tokio::test]
async fn friend_requests() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let (alice_id, bob_id) = (uid(&alice).await, uid(&bob).await);
    let mut alice_gw = alice.gateway().await;
    let mut bob_gw = bob.gateway().await;

    befriend_request(&alice, "BOB").await.unwrap();
    alice_gw
        .expect(|e| matches!(e, Event::RelationshipAdd(r) if r.user.id == bob_id && r.kind == RelationshipKind::OutgoingRequest).then_some(()))
        .await;
    bob_gw
        .expect(|e| matches!(e, Event::RelationshipAdd(r) if r.user.id == alice_id && r.kind == RelationshipKind::IncomingRequest).then_some(()))
        .await;
    fails(befriend_request(&alice, "nobody").await, 404);
    fails(befriend_request(&alice, "alice").await, 400);

    bob.put::<(), _>(
        routes::ME_RELATIONSHIP,
        &[&alice_id],
        &SetRelationshipRequest {
            kind: RelationshipKind::Friend,
        },
    )
    .await
    .unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::RelationshipAdd(r) if r.kind == RelationshipKind::Friend)
                .then_some(())
        })
        .await;
    bob_gw
        .expect(|e| {
            matches!(e, Event::RelationshipAdd(r) if r.kind == RelationshipKind::Friend)
                .then_some(())
        })
        .await;
    let rels: Vec<Relationship> = alice.get(routes::ME_RELATIONSHIPS, &[]).await.unwrap();
    assert_eq!(rel_kind(&rels, bob_id), Some(RelationshipKind::Friend));
    fails(
        bob.put::<(), _>(
            routes::ME_RELATIONSHIP,
            &[&alice_id],
            &SetRelationshipRequest {
                kind: RelationshipKind::IncomingRequest,
            },
        )
        .await,
        400,
    );

    // unfriend removes both sides
    alice
        .delete(routes::ME_RELATIONSHIP, &[&bob_id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::RelationshipRemove { user_id } if *user_id == alice_id).then_some(())
        })
        .await;
    let rels: Vec<Relationship> = bob.get(routes::ME_RELATIONSHIPS, &[]).await.unwrap();
    assert!(rels.is_empty());

    // mutual requests auto-accept
    befriend_request(&alice, "bob").await.unwrap();
    befriend_request(&bob, "alice").await.unwrap();
    let rels: Vec<Relationship> = alice.get(routes::ME_RELATIONSHIPS, &[]).await.unwrap();
    assert_eq!(rel_kind(&rels, bob_id), Some(RelationshipKind::Friend));

    // declining / cancelling a request
    let carol = srv.user("carol").await;
    let carol_id = uid(&carol).await;
    befriend_request(&carol, "alice").await.unwrap();
    alice
        .delete(routes::ME_RELATIONSHIP, &[&carol_id])
        .await
        .unwrap();
    let rels: Vec<Relationship> = carol.get(routes::ME_RELATIONSHIPS, &[]).await.unwrap();
    assert!(
        rels.is_empty(),
        "declined request disappears for the sender too"
    );
}

#[tokio::test]
async fn blocking() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let (alice_id, bob_id) = (uid(&alice).await, uid(&bob).await);
    befriend_request(&alice, "bob").await.unwrap();
    befriend_request(&bob, "alice").await.unwrap();
    let dm: Channel = alice
        .post(
            routes::ME_CHANNELS,
            &[],
            &CreateDmRequest {
                recipients: vec![bob_id],
                name: None,
                e2ee: false,
            },
        )
        .await
        .unwrap();
    let mut alice_gw = alice.gateway().await;

    bob.put::<(), _>(
        routes::ME_RELATIONSHIP,
        &[&alice_id],
        &SetRelationshipRequest {
            kind: RelationshipKind::Blocked,
        },
    )
    .await
    .unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::RelationshipRemove { user_id } if *user_id == bob_id).then_some(())
        })
        .await;
    let rels: Vec<Relationship> = bob.get(routes::ME_RELATIONSHIPS, &[]).await.unwrap();
    assert_eq!(rel_kind(&rels, alice_id), Some(RelationshipKind::Blocked));
    let rels: Vec<Relationship> = alice.get(routes::ME_RELATIONSHIPS, &[]).await.unwrap();
    assert!(rels.is_empty());

    // requests to a blocker silently do nothing
    befriend_request(&alice, "bob").await.unwrap();
    let rels: Vec<Relationship> = alice.get(routes::ME_RELATIONSHIPS, &[]).await.unwrap();
    assert!(rels.is_empty());
    // the blocker must unblock before befriending
    fails(befriend_request(&bob, "alice").await, 403);
    // existing DM becomes read-only, and new DMs are refused
    missing(
        alice
            .post::<Message, _>(
                routes::CHANNEL_MESSAGES,
                &[&dm.id],
                &CreateMessageRequest {
                    content: "hello?".into(),
                    ..Default::default()
                },
            )
            .await,
    );
    let _: Vec<Message> = alice
        .get(routes::CHANNEL_MESSAGES, &[&dm.id])
        .await
        .unwrap();
    let carol = srv.user("carol").await;
    let carol_id = uid(&carol).await;
    befriend_request(&carol, "bob").await.unwrap();
    befriend_request(&bob, "carol").await.unwrap();
    fails(
        bob.post::<Channel, _>(
            routes::ME_CHANNELS,
            &[],
            &CreateDmRequest {
                recipients: vec![carol_id, alice_id],
                name: None,
                e2ee: true,
            },
        )
        .await,
        403,
    );
    // unblock
    bob.delete(routes::ME_RELATIONSHIP, &[&alice_id])
        .await
        .unwrap();
    send(&alice, dm.id, "we're good").await;
}

#[tokio::test]
async fn direct_messages() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let stranger = srv.user("stranger").await;
    let (alice_id, bob_id, carol_id, stranger_id) = (
        uid(&alice).await,
        uid(&bob).await,
        uid(&carol).await,
        uid(&stranger).await,
    );
    let g = make_guild(&alice, "Shared").await;
    join(&alice, &g, &bob).await;
    befriend_request(&alice, "carol").await.unwrap();
    befriend_request(&carol, "alice").await.unwrap();
    let mut bob_gw = bob.gateway().await;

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
    assert_eq!(dm.kind, ChannelKind::Dm);
    assert!(dm.e2ee, "DMs default to end-to-end encryption");
    assert_eq!(dm.recipients.len(), 2);
    bob_gw
        .expect(|e| matches!(e, Event::ChannelCreate(c) if c.id == dm.id).then_some(()))
        .await;
    // the same pair reuses the DM (from either side)
    let again: Channel = bob
        .post(
            routes::ME_CHANNELS,
            &[],
            &CreateDmRequest {
                recipients: vec![alice_id, bob_id],
                name: None,
                e2ee: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(again.id, dm.id);
    let listed: Vec<Channel> = alice.get(routes::ME_CHANNELS, &[]).await.unwrap();
    assert!(listed.iter().any(|c| c.id == dm.id));
    // strangers (no friendship, no shared guild) can't be messaged
    fails(
        alice
            .post::<Channel, _>(
                routes::ME_CHANNELS,
                &[],
                &CreateDmRequest {
                    recipients: vec![stranger_id],
                    name: None,
                    e2ee: true,
                },
            )
            .await,
        403,
    );
    fails(
        alice
            .post::<Channel, _>(
                routes::ME_CHANNELS,
                &[],
                &CreateDmRequest {
                    recipients: vec![alice_id],
                    name: None,
                    e2ee: true,
                },
            )
            .await,
        400,
    );
    fails(
        stranger.get::<Channel>(routes::CHANNEL, &[&dm.id]).await,
        404,
    );
    // group DMs
    let gdm: Channel = alice
        .post(
            routes::ME_CHANNELS,
            &[],
            &CreateDmRequest {
                recipients: vec![bob_id, carol_id],
                name: Some("Trio".into()),
                e2ee: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(gdm.kind, ChannelKind::GroupDm);
    assert_eq!(gdm.owner_id, Some(alice_id));
    assert_eq!(gdm.name, "Trio");
    fails(
        alice
            .post::<Channel, _>(
                routes::ME_CHANNELS,
                &[],
                &CreateDmRequest {
                    recipients: vec![bob_id, stranger_id],
                    name: None,
                    e2ee: false,
                },
            )
            .await,
        403,
    );
    let too_many: Vec<UserId> = (0..limits::MAX_GROUP_DM_MEMBERS)
        .map(|_| UserId::new())
        .collect();
    fails(
        alice
            .post::<Channel, _>(
                routes::ME_CHANNELS,
                &[],
                &CreateDmRequest {
                    recipients: too_many,
                    name: None,
                    e2ee: false,
                },
            )
            .await,
        400,
    );
    let m = send(&carol, gdm.id, "hey all").await;
    bob_gw
        .expect(|e| matches!(e, Event::MessageCreate(x) if x.id == m.id).then_some(()))
        .await;
}

#[tokio::test]
async fn bookmarks() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let outsider = srv.user("outsider").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Saved").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let m = send(&alice, general, "save this").await;
    let secret = make_channel(&alice, gid, &channel_req("secret", ChannelKind::Text)).await;
    let s = send(&alice, secret.id, "and this").await;

    bob.put::<(), _>(
        routes::ME_BOOKMARK,
        &[&general, &m.id],
        &BookmarkRequest {
            note: Some("read later".into()),
        },
    )
    .await
    .unwrap();
    bob.put_empty(routes::ME_BOOKMARK, &[&secret.id, &s.id])
        .await
        .unwrap();
    let list: Vec<Bookmark> = bob.get(routes::ME_BOOKMARKS, &[]).await.unwrap();
    assert_eq!(list.len(), 2);
    let saved = list.iter().find(|b| b.message.id == m.id).unwrap();
    assert_eq!(saved.note.as_deref(), Some("read later"));
    fails(
        outsider
            .put_empty(routes::ME_BOOKMARK, &[&general, &m.id])
            .await,
        404,
    );
    fails(
        bob.put_empty(routes::ME_BOOKMARK, &[&general, &MessageId::new()])
            .await,
        404,
    );
    // losing access to a channel hides its bookmarks
    overwrite(
        &alice,
        secret.id,
        OverwriteTarget::Member(bob_id),
        Permissions::empty(),
        Permissions::VIEW_CHANNEL,
    )
    .await;
    let list: Vec<Bookmark> = bob.get(routes::ME_BOOKMARKS, &[]).await.unwrap();
    assert_eq!(list.len(), 1);
    // deleted messages vanish too
    bob.delete(routes::ME_BOOKMARK, &[&general, &m.id])
        .await
        .unwrap();
    let list: Vec<Bookmark> = bob.get(routes::ME_BOOKMARKS, &[]).await.unwrap();
    assert!(list.is_empty());
}

#[tokio::test]
async fn mentions_inbox_and_notifications() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Pings").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let pinged = make_role(&alice, gid, "pinged", Permissions::empty()).await;
    let _: Role = alice
        .patch(
            routes::GUILD_ROLE,
            &[&gid, &pinged.id],
            &UpdateRoleRequest {
                mentionable: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    grant(&alice, gid, bob_id, pinged.id).await;

    let direct = send(&alice, general, &format!("hi <@{bob_id}>")).await;
    let _noise = send(&alice, general, "no mention").await;
    let role = send(&alice, general, &format!("team <@&{}>", pinged.id)).await;
    let secret = make_channel(&alice, gid, &channel_req("secret", ChannelKind::Text)).await;
    overwrite(
        &alice,
        secret.id,
        OverwriteTarget::Member(bob_id),
        Permissions::empty(),
        Permissions::VIEW_CHANNEL,
    )
    .await;
    let hidden = send(
        &alice,
        secret.id,
        &format!("<@{bob_id}> you can't see this"),
    )
    .await;

    let inbox: Vec<Message> = bob.get(routes::ME_MENTIONS, &[]).await.unwrap();
    let ids: Vec<MessageId> = inbox.iter().map(|m| m.id).collect();
    assert_eq!(ids, vec![role.id, direct.id], "newest first, visible only");
    assert!(!ids.contains(&hidden.id));
    let paged: Vec<Message> = bob
        .get_q(
            routes::ME_MENTIONS,
            &[],
            &[("before", role.id.to_string()), ("limit", "1".into())],
        )
        .await
        .unwrap();
    assert_eq!(paged.len(), 1);
    assert_eq!(paged[0].id, direct.id);
    let mine: Vec<Message> = alice.get(routes::ME_MENTIONS, &[]).await.unwrap();
    assert!(mine.is_empty());

    // notification settings: guild or visible channel only
    let settings = SetNotificationSettings {
        settings: NotificationSettings {
            level: NotificationLevel::Mentions,
            muted_until: None,
            suppress_everyone: true,
        },
    };
    bob.put::<(), _>(routes::ME_NOTIFICATIONS, &[&gid], &settings)
        .await
        .unwrap();
    bob.put::<(), _>(routes::ME_NOTIFICATIONS, &[&general], &settings)
        .await
        .unwrap();
    fails(
        bob.put::<(), _>(routes::ME_NOTIFICATIONS, &[&secret.id], &settings)
            .await,
        404,
    );
    fails(
        bob.put::<(), _>(routes::ME_NOTIFICATIONS, &[&GuildId::new()], &settings)
            .await,
        404,
    );
}
