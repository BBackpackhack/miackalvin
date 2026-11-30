//! Foundation smoke tests: guild create, invite join, message send/receive.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[tokio::test]
async fn guild_invite_message_roundtrip() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let mut bob_gw = bob.gateway().await;

    let g: GuildFull = alice
        .post(
            routes::GUILDS,
            &[],
            &CreateGuildRequest {
                name: "Rustaceans".into(),
                icon: None,
                template: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(g.roles.len(), 1);
    let general = g.channels.iter().find(|c| c.name == "general").unwrap().id;
    assert!(g.channels.iter().any(|c| c.kind == ChannelKind::Voice));

    // bob can't see it yet
    assert_eq!(
        bob.get::<Guild>(routes::GUILD, &[&g.guild.id])
            .await
            .unwrap_err()
            .status,
        404
    );
    assert_eq!(
        bob.get::<Vec<Message>>(routes::CHANNEL_MESSAGES, &[&general])
            .await
            .unwrap_err()
            .status,
        404
    );

    let inv: Invite = alice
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
    let preview: Invite = srv
        .client()
        .get(routes::INVITE, &[&inv.code])
        .await
        .unwrap();
    assert_eq!(preview.guild.name, "Rustaceans");
    let joined: GuildFull = bob.post_empty(routes::INVITE, &[&inv.code]).await.unwrap();
    assert_eq!(joined.guild.id, g.guild.id);
    bob_gw
        .expect(|e| matches!(e, Event::GuildCreate(gf) if gf.guild.id == g.guild.id).then_some(()))
        .await;
    // single-use invite is now spent
    let carol = srv.user("carol").await;
    assert!(
        carol
            .post_empty::<GuildFull>(routes::INVITE, &[&inv.code])
            .await
            .is_err()
    );

    let sent: Message = alice
        .post(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &CreateMessageRequest {
                content: format!("hi <@{}>", bob_id(&bob).await),
                nonce: Some("n1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.nonce.as_deref(), Some("n1"));
    let got = bob_gw
        .expect(|e| match e {
            Event::MessageCreate(m) if m.kind == MessageKind::Default => Some(m.clone()),
            _ => None,
        })
        .await;
    assert_eq!(got.id, sent.id);
    bob_gw
        .expect(|e| matches!(e, Event::MentionCreate { .. }).then_some(()))
        .await;

    let reply: Message = bob
        .post(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &CreateMessageRequest {
                content: "hey!".into(),
                reply_to: Some(sent.id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(reply.kind, MessageKind::Reply);
    assert_eq!(reply.referenced.as_ref().unwrap().id, sent.id);

    let history: Vec<Message> = bob
        .get(routes::CHANNEL_MESSAGES, &[&general])
        .await
        .unwrap();
    assert!(history.len() >= 3, "join message + 2 messages");
    assert_eq!(history[0].id, reply.id, "newest first");

    // empty / oversize / plaintext-in-wrong-place
    assert!(
        alice
            .post::<Message, _>(
                routes::CHANNEL_MESSAGES,
                &[&general],
                &CreateMessageRequest::default()
            )
            .await
            .is_err()
    );
    let big = "x".repeat(limits::MESSAGE_CONTENT_MAX + 1);
    assert!(
        alice
            .post::<Message, _>(
                routes::CHANNEL_MESSAGES,
                &[&general],
                &CreateMessageRequest {
                    content: big,
                    ..Default::default()
                }
            )
            .await
            .is_err()
    );
}

#[allow(clippy::unwrap_used)]
async fn bob_id(c: &Client) -> UserId {
    c.get::<CurrentUser>(routes::ME, &[])
        .await
        .unwrap()
        .profile
        .user
        .id
}
