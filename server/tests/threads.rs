//! Threads from messages, private threads, forum posts, membership, update/delete.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::OverwriteTarget;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

fn thread_req(name: &str) -> CreateThreadRequest {
    CreateThreadRequest {
        name: name.into(),
        kind: None,
        message: None,
        applied_tags: vec![],
    }
}

#[tokio::test]
async fn thread_from_message() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let outsider = srv.user("outsider").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Threads").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut alice_gw = alice.gateway().await;
    let mut carol_gw = carol.gateway().await;
    let m = send(&alice, general, "discuss").await;

    fails(
        outsider
            .post::<Channel, _>(
                routes::MESSAGE_THREADS,
                &[&general, &m.id],
                &thread_req("x"),
            )
            .await,
        404,
    );
    let t: Channel = bob
        .post(
            routes::MESSAGE_THREADS,
            &[&general, &m.id],
            &thread_req("Discussion"),
        )
        .await
        .unwrap();
    assert_eq!(t.kind, ChannelKind::PublicThread);
    assert_eq!(t.parent_id, Some(general));
    let meta = t.thread.clone().unwrap();
    assert_eq!(meta.owner_id, bob_id);
    assert_eq!(meta.starter_message_id, Some(m.id));
    assert_eq!(meta.member_count, 1);
    alice_gw
        .expect(|e| matches!(e, Event::ThreadCreate(c) if c.id == t.id).then_some(()))
        .await;
    let updated = alice_gw
        .expect(|e| match e {
            Event::MessageUpdate(x) if x.id == m.id => Some(x.clone()),
            _ => None,
        })
        .await;
    assert_eq!(updated.thread_id, Some(t.id));
    assert!(updated.flags.contains(MessageFlags::HAS_THREAD));
    fails(
        bob.post::<Channel, _>(
            routes::MESSAGE_THREADS,
            &[&general, &m.id],
            &thread_req("again"),
        )
        .await,
        409,
    );
    fails(
        bob.post::<Channel, _>(routes::MESSAGE_THREADS, &[&general, &m.id], &thread_req(""))
            .await,
        400,
    );

    // messages in a public thread reach parent viewers
    let tm = send(&carol, t.id, "in thread").await;
    alice_gw
        .expect(|e| matches!(e, Event::MessageCreate(x) if x.id == tm.id).then_some(()))
        .await;

    // join / leave
    carol
        .put_empty(routes::THREAD_MEMBER_ME, &[&t.id])
        .await
        .unwrap();
    carol_gw
        .expect(|e| matches!(e, Event::ThreadUpdate(c) if c.id == t.id && c.thread.as_ref().unwrap().member_count == 2).then_some(()))
        .await;
    carol
        .delete(routes::THREAD_MEMBER_ME, &[&t.id])
        .await
        .unwrap();
    fails(
        carol.put_empty(routes::THREAD_MEMBER_ME, &[&general]).await,
        400,
    );

    // listing
    let listed: Vec<Channel> = carol
        .get(routes::CHANNEL_THREADS, &[&general])
        .await
        .unwrap();
    assert!(listed.iter().any(|c| c.id == t.id));

    // without CREATE_PUBLIC_THREADS
    overwrite(
        &alice,
        general,
        OverwriteTarget::Role(gid.everyone_role()),
        Permissions::empty(),
        Permissions::CREATE_PUBLIC_THREADS,
    )
    .await;
    let m2 = send(&alice, general, "no threads").await;
    missing(
        carol
            .post::<Channel, _>(
                routes::MESSAGE_THREADS,
                &[&general, &m2.id],
                &thread_req("nope"),
            )
            .await,
    );
    // threads can't be made in voice channels / DMs
    let vc = g
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .unwrap()
        .id;
    fails(
        alice
            .post::<Channel, _>(routes::CHANNEL_THREADS, &[&vc], &thread_req("x"))
            .await,
        400,
    );
}

#[tokio::test]
async fn private_threads() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let dave = srv.user("dave").await;
    let carol_id = uid(&carol).await;
    let g = make_guild(&alice, "Private").await;
    let general = chan(&g, "general");
    for c in [&bob, &carol, &dave] {
        join(&alice, &g, c).await;
    }
    let mut alice_gw = alice.gateway().await;
    let mut carol_gw = carol.gateway().await;
    let mut dave_gw = dave.gateway().await;

    let t: Channel = bob
        .post(
            routes::CHANNEL_THREADS,
            &[&general],
            &CreateThreadRequest {
                kind: Some(ChannelKind::PrivateThread),
                ..thread_req("secret thread")
            },
        )
        .await
        .unwrap();
    assert_eq!(t.kind, ChannelKind::PrivateThread);
    // the owner (MANAGE_THREADS) hears about it; plain members don't
    alice_gw
        .expect(|e| matches!(e, Event::ThreadCreate(c) if c.id == t.id).then_some(()))
        .await;
    fails(carol.get::<Channel>(routes::CHANNEL, &[&t.id]).await, 404);
    fails(
        carol.put_empty(routes::THREAD_MEMBER_ME, &[&t.id]).await,
        404,
    );
    let listed: Vec<Channel> = carol
        .get(routes::CHANNEL_THREADS, &[&general])
        .await
        .unwrap();
    assert!(!listed.iter().any(|c| c.id == t.id));
    let m = send(&bob, t.id, "just us").await;
    alice_gw
        .expect(|e| matches!(e, Event::MessageCreate(x) if x.id == m.id).then_some(()))
        .await;
    carol_gw
        .expect_none(300, |e| {
            matches!(e, Event::ThreadCreate(_) | Event::MessageCreate(_))
        })
        .await;

    // mentioning carol adds her
    let m2 = send(&bob, t.id, &format!("<@{carol_id}> come here")).await;
    carol_gw
        .expect(|e| matches!(e, Event::ThreadCreate(c) if c.id == t.id).then_some(()))
        .await;
    carol_gw
        .expect(|e| matches!(e, Event::MessageCreate(x) if x.id == m2.id).then_some(()))
        .await;
    let _: Channel = carol.get(routes::CHANNEL, &[&t.id]).await.unwrap();
    dave_gw
        .expect_none(
            300,
            |e| matches!(e, Event::MessageCreate(x) if x.channel_id == t.id),
        )
        .await;

    // leaving a private thread hides it again
    carol
        .delete(routes::THREAD_MEMBER_ME, &[&t.id])
        .await
        .unwrap();
    carol_gw
        .expect(|e| {
            matches!(e, Event::ThreadDelete { channel_id, .. } if *channel_id == t.id).then_some(())
        })
        .await;
    fails(carol.get::<Channel>(routes::CHANNEL, &[&t.id]).await, 404);

    // CREATE_PRIVATE_THREADS is required; announcement channels have no private threads
    overwrite(
        &alice,
        general,
        OverwriteTarget::Role(g.guild.id.everyone_role()),
        Permissions::empty(),
        Permissions::CREATE_PRIVATE_THREADS,
    )
    .await;
    missing(
        dave.post::<Channel, _>(
            routes::CHANNEL_THREADS,
            &[&general],
            &CreateThreadRequest {
                kind: Some(ChannelKind::PrivateThread),
                ..thread_req("nope")
            },
        )
        .await,
    );
    let news = make_channel(
        &alice,
        g.guild.id,
        &channel_req("news", ChannelKind::Announcement),
    )
    .await;
    fails(
        alice
            .post::<Channel, _>(
                routes::CHANNEL_THREADS,
                &[&news.id],
                &CreateThreadRequest {
                    kind: Some(ChannelKind::PrivateThread),
                    ..thread_req("x")
                },
            )
            .await,
        400,
    );
}

#[tokio::test]
async fn forum_posts() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = make_guild(&alice, "Forum").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let mut req = channel_req("help", ChannelKind::Forum);
    req.available_tags = vec![
        NewForumTag {
            id: None,
            name: "question".into(),
            emoji: None,
            moderated: false,
        },
        NewForumTag {
            id: None,
            name: "solved".into(),
            emoji: None,
            moderated: true,
        },
    ];
    let forum = make_channel(&alice, gid, &req).await;
    let question = forum.available_tags[0].id;
    let solved = forum.available_tags[1].id;
    let mut alice_gw = alice.gateway().await;

    // forums can't take plain messages
    fails(
        bob.post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&forum.id],
            &CreateMessageRequest {
                content: "hi".into(),
                ..Default::default()
            },
        )
        .await,
        400,
    );
    let first = || CreateMessageRequest {
        content: "How do I borrow?".into(),
        ..Default::default()
    };
    fails(
        bob.post::<Channel, _>(
            routes::CHANNEL_THREADS,
            &[&forum.id],
            &thread_req("no body"),
        )
        .await,
        400,
    );
    fails(
        bob.post::<Channel, _>(
            routes::CHANNEL_THREADS,
            &[&forum.id],
            &CreateThreadRequest {
                message: Some(first()),
                applied_tags: vec![ForumTagId::new()],
                ..thread_req("bad tag")
            },
        )
        .await,
        400,
    );
    fails(
        bob.post::<Channel, _>(
            routes::CHANNEL_THREADS,
            &[&forum.id],
            &CreateThreadRequest {
                message: Some(first()),
                applied_tags: vec![solved],
                ..thread_req("moderated tag")
            },
        )
        .await,
        400,
    );
    // an invalid first message rolls the post back
    fails(
        bob.post::<Channel, _>(
            routes::CHANNEL_THREADS,
            &[&forum.id],
            &CreateThreadRequest {
                message: Some(CreateMessageRequest::default()),
                ..thread_req("empty")
            },
        )
        .await,
        400,
    );
    let none: Vec<Channel> = bob
        .get(routes::CHANNEL_THREADS, &[&forum.id])
        .await
        .unwrap();
    assert!(none.is_empty());

    let post: Channel = bob
        .post(
            routes::CHANNEL_THREADS,
            &[&forum.id],
            &CreateThreadRequest {
                message: Some(first()),
                applied_tags: vec![question],
                ..thread_req("Borrowing")
            },
        )
        .await
        .unwrap();
    let meta = post.thread.clone().unwrap();
    assert_eq!(meta.applied_tags, vec![question]);
    assert!(meta.starter_message_id.is_some());
    alice_gw
        .expect(|e| matches!(e, Event::ThreadCreate(c) if c.id == post.id).then_some(()))
        .await;
    let msg = alice_gw
        .expect(|e| match e {
            Event::MessageCreate(x) if x.channel_id == post.id => Some(x.clone()),
            _ => None,
        })
        .await;
    assert_eq!(Some(msg.id), meta.starter_message_id);
    let listed: Vec<Channel> = alice
        .get(routes::CHANNEL_THREADS, &[&forum.id])
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);

    // tags on update: owner can set normal tags, only moderators the moderated one
    fails(
        bob.patch::<Channel, _>(
            routes::CHANNEL,
            &[&post.id],
            &UpdateChannelRequest {
                applied_tags: Some(vec![question, solved]),
                ..Default::default()
            },
        )
        .await,
        400,
    );
    let tagged: Channel = alice
        .patch(
            routes::CHANNEL,
            &[&post.id],
            &UpdateChannelRequest {
                applied_tags: Some(vec![question, solved]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(tagged.thread.unwrap().applied_tags.len(), 2);
}

#[tokio::test]
async fn thread_update_and_delete() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = make_guild(&alice, "Lifecycle").await;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut carol_gw = carol.gateway().await;
    let t: Channel = bob
        .post(
            routes::CHANNEL_THREADS,
            &[&general],
            &thread_req("bobs thread"),
        )
        .await
        .unwrap();
    // public standalone threads announce themselves in the parent
    carol_gw
        .expect(|e| matches!(e, Event::MessageCreate(x) if x.kind == MessageKind::ThreadCreated && x.channel_id == general).then_some(()))
        .await;

    // owner renames + archives
    let renamed: Channel = bob
        .patch(
            routes::CHANNEL,
            &[&t.id],
            &UpdateChannelRequest {
                name: Some("renamed".into()),
                archived: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.name, "renamed");
    assert!(renamed.thread.as_ref().unwrap().archived);
    carol_gw
        .expect(|e| matches!(e, Event::ThreadUpdate(c) if c.name == "renamed").then_some(()))
        .await;
    let archived: Vec<Channel> = carol
        .get_q(
            routes::CHANNEL_THREADS,
            &[&general],
            &[("archived", "true")],
        )
        .await
        .unwrap();
    assert!(archived.iter().any(|c| c.id == t.id));
    // others can't edit; owner can't lock; non-thread fields rejected
    missing(
        carol
            .patch::<Channel, _>(
                routes::CHANNEL,
                &[&t.id],
                &UpdateChannelRequest {
                    name: Some("mine".into()),
                    ..Default::default()
                },
            )
            .await,
    );
    missing(
        bob.patch::<Channel, _>(
            routes::CHANNEL,
            &[&t.id],
            &UpdateChannelRequest {
                locked: Some(true),
                ..Default::default()
            },
        )
        .await,
    );
    fails(
        bob.patch::<Channel, _>(
            routes::CHANNEL,
            &[&t.id],
            &UpdateChannelRequest {
                topic: Patch::Set("x".into()),
                ..Default::default()
            },
        )
        .await,
        400,
    );
    // moderator locks; the owner can no longer edit or post
    let _: Channel = alice
        .patch(
            routes::CHANNEL,
            &[&t.id],
            &UpdateChannelRequest {
                locked: Some(true),
                archived: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    fails(
        bob.patch::<Channel, _>(
            routes::CHANNEL,
            &[&t.id],
            &UpdateChannelRequest {
                name: Some("again".into()),
                ..Default::default()
            },
        )
        .await,
        403,
    );
    fails(
        bob.post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&t.id],
            &CreateMessageRequest {
                content: "let me in".into(),
                ..Default::default()
            },
        )
        .await,
        403,
    );

    // delete: MANAGE_THREADS only
    missing(bob.delete(routes::CHANNEL, &[&t.id]).await);
    alice.delete(routes::CHANNEL, &[&t.id]).await.unwrap();
    carol_gw
        .expect(|e| matches!(e, Event::ThreadDelete { channel_id, parent_id } if *channel_id == t.id && *parent_id == general).then_some(()))
        .await;
    fails(carol.get::<Channel>(routes::CHANNEL, &[&t.id]).await, 404);

    // deleting a thread made from a message clears the starter's thread link
    let m = send(&alice, general, "starter").await;
    let t2: Channel = alice
        .post(
            routes::MESSAGE_THREADS,
            &[&general, &m.id],
            &thread_req("t2"),
        )
        .await
        .unwrap();
    alice.delete(routes::CHANNEL, &[&t2.id]).await.unwrap();
    let starter: Message = alice
        .get(routes::CHANNEL_MESSAGE, &[&general, &m.id])
        .await
        .unwrap();
    assert!(starter.thread_id.is_none());
    assert!(!starter.flags.contains(MessageFlags::HAS_THREAD));
    // deleting the parent channel removes its threads
    let t3: Channel = alice
        .post(routes::CHANNEL_THREADS, &[&general], &thread_req("t3"))
        .await
        .unwrap();
    alice.delete(routes::CHANNEL, &[&general]).await.unwrap();
    fails(alice.get::<Channel>(routes::CHANNEL, &[&t3.id]).await, 404);
}
