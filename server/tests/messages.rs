//! Message get/edit/delete, bulk delete, pins, permission-filtered fan-out,
//! webhook authorship and DM reopening.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::OverwriteTarget;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;
use miackalvin_server::api::messages::{NewMessage, insert_message};

fn edit(content: &str) -> EditMessageRequest {
    EditMessageRequest {
        content: Some(content.into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn get_edit_delete() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let outsider = srv.user("outsider").await;
    let (bob_id, carol_id) = (uid(&bob).await, uid(&carol).await);
    let g = make_guild(&alice, "Msgs").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut alice_gw = alice.gateway().await;

    let m = send(&bob, general, "helo").await;
    let got: Message = carol
        .get(routes::CHANNEL_MESSAGE, &[&general, &m.id])
        .await
        .unwrap();
    assert_eq!(got.content, "helo");
    fails(
        outsider
            .get::<Message>(routes::CHANNEL_MESSAGE, &[&general, &m.id])
            .await,
        404,
    );
    fails(
        carol
            .get::<Message>(routes::CHANNEL_MESSAGE, &[&general, &MessageId::new()])
            .await,
        404,
    );

    // edit: author only; mentions re-parsed; edited_at set
    fails(
        carol
            .patch::<Message, _>(routes::CHANNEL_MESSAGE, &[&general, &m.id], &edit("hax"))
            .await,
        403,
    );
    // even owners can't edit others' content
    fails(
        alice
            .patch::<Message, _>(routes::CHANNEL_MESSAGE, &[&general, &m.id], &edit("hax"))
            .await,
        403,
    );
    let edited: Message = bob
        .patch(
            routes::CHANNEL_MESSAGE,
            &[&general, &m.id],
            &edit(&format!("hello <@{carol_id}>")),
        )
        .await
        .unwrap();
    assert!(edited.edited_at.is_some());
    assert_eq!(edited.mentions, vec![carol_id]);
    alice_gw
        .expect(|e| {
            matches!(e, Event::MessageUpdate(x) if x.id == m.id && x.content.starts_with("hello"))
                .then_some(())
        })
        .await;
    fails(
        bob.patch::<Message, _>(routes::CHANNEL_MESSAGE, &[&general, &m.id], &edit("  "))
            .await,
        400,
    );
    fails(
        bob.patch::<Message, _>(
            routes::CHANNEL_MESSAGE,
            &[&general, &m.id],
            &edit(&"x".repeat(limits::MESSAGE_CONTENT_MAX + 1)),
        )
        .await,
        400,
    );
    // suppress-embeds flag: author or MANAGE_MESSAGES
    missing(
        carol
            .patch::<Message, _>(
                routes::CHANNEL_MESSAGE,
                &[&general, &m.id],
                &EditMessageRequest {
                    flags: Some(MessageFlags::SUPPRESS_EMBEDS),
                    ..Default::default()
                },
            )
            .await,
    );
    let flagged: Message = alice
        .patch(
            routes::CHANNEL_MESSAGE,
            &[&general, &m.id],
            &EditMessageRequest {
                flags: Some(MessageFlags::SUPPRESS_EMBEDS | MessageFlags::CROSSPOSTED),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(flagged.flags.contains(MessageFlags::SUPPRESS_EMBEDS));
    assert!(
        !flagged.flags.contains(MessageFlags::CROSSPOSTED),
        "only SUPPRESS_EMBEDS is togglable"
    );
    // system messages can't be edited
    let history: Vec<Message> = alice
        .get(routes::CHANNEL_MESSAGES, &[&general])
        .await
        .unwrap();
    let join_msg = history
        .iter()
        .find(|x| x.kind == MessageKind::MemberJoin && x.author.id == bob_id)
        .unwrap();
    fails(
        bob.patch::<Message, _>(
            routes::CHANNEL_MESSAGE,
            &[&general, &join_msg.id],
            &edit("x"),
        )
        .await,
        400,
    );

    // delete: others need MANAGE_MESSAGES (audited); author can always
    missing(
        carol
            .delete(routes::CHANNEL_MESSAGE, &[&general, &m.id])
            .await,
    );
    alice
        .delete(routes::CHANNEL_MESSAGE, &[&general, &m.id])
        .await
        .unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::MessageDelete { message_id, .. } if *message_id == m.id)
                .then_some(())
        })
        .await;
    fails(
        bob.get::<Message>(routes::CHANNEL_MESSAGE, &[&general, &m.id])
            .await,
        404,
    );
    fails(
        bob.delete(routes::CHANNEL_MESSAGE, &[&general, &m.id])
            .await,
        404,
    );
    let own = send(&carol, general, "mine").await;
    carol
        .delete(routes::CHANNEL_MESSAGE, &[&general, &own.id])
        .await
        .unwrap();
    let log: Vec<AuditLogEntry> = alice
        .get_q(
            routes::GUILD_AUDIT_LOG,
            &[&gid],
            &AuditLogQuery {
                action: Some(AuditAction::MessageDelete),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(log.len(), 1, "only moderator deletes are audited");
    assert_eq!(log[0].target_id, Some(bob_id.to_string()));
}

#[tokio::test]
async fn bulk_delete() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = make_guild(&alice, "Bulk").await;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let mut bob_gw = bob.gateway().await;
    let a = send(&bob, general, "1").await;
    let b = send(&bob, general, "2").await;
    let c = send(&bob, general, "3").await;

    let req = BulkDeleteRequest {
        message_ids: vec![a.id, b.id],
    };
    missing(
        bob.post::<(), _>(routes::CHANNEL_BULK_DELETE, &[&general], &req)
            .await,
    );
    fails(
        alice
            .post::<(), _>(
                routes::CHANNEL_BULK_DELETE,
                &[&general],
                &BulkDeleteRequest {
                    message_ids: vec![a.id],
                },
            )
            .await,
        400,
    );
    let ancient = MessageId(miackalvin_proto::ids_time::min_id_at(
        chrono::Utc::now() - chrono::Duration::days(15),
    ));
    fails(
        alice
            .post::<(), _>(
                routes::CHANNEL_BULK_DELETE,
                &[&general],
                &BulkDeleteRequest {
                    message_ids: vec![a.id, ancient],
                },
            )
            .await,
        400,
    );
    alice
        .post::<(), _>(routes::CHANNEL_BULK_DELETE, &[&general], &req)
        .await
        .unwrap();
    let ids = bob_gw
        .expect(|e| match e {
            Event::MessageDeleteBulk { message_ids, .. } => Some(message_ids.clone()),
            _ => None,
        })
        .await;
    assert_eq!(ids.len(), 2);
    let left: Vec<Message> = bob
        .get(routes::CHANNEL_MESSAGES, &[&general])
        .await
        .unwrap();
    assert!(left.iter().any(|m| m.id == c.id));
    assert!(!left.iter().any(|m| m.id == a.id || m.id == b.id));
}

#[tokio::test]
async fn pins() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let (bob_id, carol_id) = (uid(&bob).await, uid(&carol).await);
    let g = make_guild(&alice, "Pins").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut bob_gw = bob.gateway().await;
    let m = send(&bob, general, "pin me").await;

    missing(bob.put_empty(routes::CHANNEL_PIN, &[&general, &m.id]).await);
    let pinner = make_role(&alice, gid, "pinner", Permissions::PIN_MESSAGES).await;
    grant(&alice, gid, carol_id, pinner.id).await;
    carol
        .put_empty(routes::CHANNEL_PIN, &[&general, &m.id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| matches!(e, Event::ChannelPinsUpdate { channel_id, last_pin_at: Some(_) } if *channel_id == general).then_some(()))
        .await;
    bob_gw
        .expect(|e| matches!(e, Event::MessageUpdate(x) if x.id == m.id && x.pinned).then_some(()))
        .await;
    let sys = bob_gw
        .expect(|e| match e {
            Event::MessageCreate(x) if x.kind == MessageKind::ChannelPinned => Some(x.clone()),
            _ => None,
        })
        .await;
    assert_eq!(sys.reply_to, Some(m.id));
    // idempotent
    carol
        .put_empty(routes::CHANNEL_PIN, &[&general, &m.id])
        .await
        .unwrap();
    let pins: Vec<Message> = bob.get(routes::CHANNEL_PINS, &[&general]).await.unwrap();
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].id, m.id);
    fails(
        carol
            .put_empty(routes::CHANNEL_PIN, &[&general, &MessageId::new()])
            .await,
        404,
    );
    missing(bob.delete(routes::CHANNEL_PIN, &[&general, &m.id]).await);
    carol
        .delete(routes::CHANNEL_PIN, &[&general, &m.id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(
                e,
                Event::ChannelPinsUpdate {
                    last_pin_at: None,
                    ..
                }
            )
            .then_some(())
        })
        .await;
    let pins: Vec<Message> = bob.get(routes::CHANNEL_PINS, &[&general]).await.unwrap();
    assert!(pins.is_empty());
    let log: Vec<AuditLogEntry> = alice.get(routes::GUILD_AUDIT_LOG, &[&gid]).await.unwrap();
    assert!(log.iter().any(|e| e.action == AuditAction::MessagePin));
    assert!(log.iter().any(|e| e.action == AuditAction::MessageUnpin));

    // DM participants can pin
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
    let dm_msg = send(&alice, dm.id, "remember this").await;
    bob.put_empty(routes::CHANNEL_PIN, &[&dm.id, &dm_msg.id])
        .await
        .unwrap();
    let pins: Vec<Message> = alice.get(routes::CHANNEL_PINS, &[&dm.id]).await.unwrap();
    assert_eq!(pins.len(), 1);
}

#[tokio::test]
async fn private_channel_fanout_is_filtered() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Filter").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let staff = make_role(&alice, gid, "staff", Permissions::empty()).await;
    grant(&alice, gid, bob_id, staff.id).await;
    let mut req = channel_req("staff-room", ChannelKind::Text);
    req.overwrites = vec![
        miackalvin_proto::permissions::PermissionOverwrite {
            target: OverwriteTarget::Role(gid.everyone_role()),
            allow: Permissions::empty(),
            deny: Permissions::VIEW_CHANNEL,
        },
        miackalvin_proto::permissions::PermissionOverwrite {
            target: OverwriteTarget::Role(staff.id),
            allow: Permissions::VIEW_CHANNEL,
            deny: Permissions::empty(),
        },
    ];
    let room = make_channel(&alice, gid, &req).await;
    let mut bob_gw = bob.gateway().await;
    let mut carol_gw = carol.gateway().await;

    let m = send(&bob, room.id, "secret plans").await;
    let _: Message = bob
        .patch(
            routes::CHANNEL_MESSAGE,
            &[&room.id, &m.id],
            &edit("updated plans"),
        )
        .await
        .unwrap();
    bob.delete(routes::CHANNEL_MESSAGE, &[&room.id, &m.id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::MessageDelete { message_id, .. } if *message_id == m.id)
                .then_some(())
        })
        .await;
    carol_gw
        .expect_none(400, |e| {
            matches!(
                e,
                Event::MessageCreate(_) | Event::MessageUpdate(_) | Event::MessageDelete { .. }
            )
        })
        .await;
    fails(
        carol
            .get::<Vec<Message>>(routes::CHANNEL_MESSAGES, &[&room.id])
            .await,
        404,
    );
    fails(
        carol
            .get::<Vec<Message>>(routes::CHANNEL_PINS, &[&room.id])
            .await,
        404,
    );
}

#[tokio::test]
async fn webhook_messages() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let alice_id = uid(&alice).await;
    let g = make_guild(&alice, "Hooks").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let wid = WebhookId::new();
    let msg = insert_message(
        &srv.state,
        NewMessage {
            channel_id: general,
            guild_id: Some(gid),
            author_id: alice_id,
            content: "deploy finished".into(),
            webhook: Some((wid, "CI Bot".into(), None)),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(msg.author.username, "CI Bot");
    assert!(msg.author.is_bot());
    assert_eq!(msg.webhook_id, Some(wid));
    let got: Message = bob
        .get(routes::CHANNEL_MESSAGE, &[&general, &msg.id])
        .await
        .unwrap();
    assert_eq!(got.author.id.0, wid.0);
    // the webhook creator can't edit it as their own message...
    fails(
        alice
            .patch::<Message, _>(routes::CHANNEL_MESSAGE, &[&general, &msg.id], &edit("x"))
            .await,
        403,
    );
    // ...and others need MANAGE_MESSAGES to delete it
    missing(
        bob.delete(routes::CHANNEL_MESSAGE, &[&general, &msg.id])
            .await,
    );
    alice
        .delete(routes::CHANNEL_MESSAGE, &[&general, &msg.id])
        .await
        .unwrap();
}

#[tokio::test]
async fn e2ee_channels_reject_plaintext_edits() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let alice_id = uid(&alice).await;
    let g = make_guild(&alice, "Crypto").await;
    let mut req = channel_req("vault", ChannelKind::Text);
    req.e2ee = true;
    let vault = make_channel(&alice, g.guild.id, &req).await;
    let m = insert_message(
        &srv.state,
        NewMessage {
            channel_id: vault.id,
            guild_id: Some(g.guild.id),
            author_id: alice_id,
            encrypted: Some(EncryptedPayload {
                group_id: miackalvin_proto::bytes::Bytes(vec![1]),
                epoch: 0,
                ciphertext: miackalvin_proto::bytes::Bytes(vec![1, 2, 3]),
                sender_device: DeviceId::new(),
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    fails(
        alice
            .patch::<Message, _>(
                routes::CHANNEL_MESSAGE,
                &[&vault.id, &m.id],
                &edit("plaintext!"),
            )
            .await,
        400,
    );
    // encrypted edit from a session without a registered device is rejected too
    fails(
        alice
            .patch::<Message, _>(
                routes::CHANNEL_MESSAGE,
                &[&vault.id, &m.id],
                &EditMessageRequest {
                    encrypted: m.encrypted.clone(),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
}

#[tokio::test]
async fn closed_dm_reopens_on_message() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Shared").await;
    join(&alice, &g, &bob).await;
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
    let mut bob_gw = bob.gateway().await;
    bob.delete(routes::CHANNEL, &[&dm.id]).await.unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelDelete { channel_id, .. } if *channel_id == dm.id)
                .then_some(())
        })
        .await;
    let listed: Vec<Channel> = bob.get(routes::ME_CHANNELS, &[]).await.unwrap();
    assert!(!listed.iter().any(|c| c.id == dm.id));
    let m = send(&alice, dm.id, "you there?").await;
    bob_gw
        .expect(|e| matches!(e, Event::ChannelCreate(c) if c.id == dm.id).then_some(()))
        .await;
    bob_gw
        .expect(|e| matches!(e, Event::MessageCreate(x) if x.id == m.id).then_some(()))
        .await;
    let listed: Vec<Channel> = bob.get(routes::ME_CHANNELS, &[]).await.unwrap();
    assert!(listed.iter().any(|c| c.id == dm.id));
    // in DMs you can only delete your own messages
    fails(
        bob.delete(routes::CHANNEL_MESSAGE, &[&dm.id, &m.id]).await,
        403,
    );
}
