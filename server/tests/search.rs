//! Message search: full text, filters, visibility and E2EE exclusion.
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{join, make_channel, make_role, uid};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

async fn say(c: &Client, ch: ChannelId, text: &str) -> Message {
    c.post(
        routes::CHANNEL_MESSAGES,
        &[&ch],
        &CreateMessageRequest {
            content: text.into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

async fn find(c: &Client, g: GuildId, q: SearchQuery) -> Res<SearchResults> {
    c.get_q(routes::GUILD_SEARCH, &[&g], &q).await
}

fn text(q: &str) -> SearchQuery {
    SearchQuery {
        q: Some(q.into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn search_respects_visibility_and_filters() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Searchable").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    let staff = make_channel(&srv, gid, ChannelKind::Text, "staff", false).await;
    deny_in_channel(&srv, gid, staff, Permissions::VIEW_CHANNEL).await;
    let secret = make_channel(&srv, gid, ChannelKind::Text, "secret", true).await;
    join(&alice, &g, &bob).await;
    let (alice_id, bob_id) = (uid(&alice).await, uid(&bob).await);

    let m1 = say(&alice, general, "The quick brown fox jumps").await;
    let m2 = say(&bob, general, &format!("lazy dogs and a fox <@{alice_id}>")).await;
    let m3 = say(&bob, general, "check https://example.com/fox").await;
    let hidden = say(&alice, staff, "fox plans for staff only").await;
    // an E2EE row with (impossible) plaintext must still never be searched
    sqlx::query(
        "INSERT INTO messages (id, channel_id, guild_id, author_id, content, enc_ciphertext, enc_group_id, enc_epoch, enc_sender_device)
         VALUES ($1,$2,$3,$4,'fox ciphertext leak','\\x00','\\x00',0,$5)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(secret.0)
    .bind(gid.0)
    .bind(alice_id.0)
    .bind(uuid::Uuid::now_v7())
    .execute(&srv.state.db)
    .await
    .unwrap();

    let r = find(&bob, gid, text("fox")).await.unwrap();
    assert_eq!(r.total, 3);
    assert_eq!(
        r.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m3.id, m2.id, m1.id],
        "newest first; hidden + E2EE excluded"
    );
    let r = find(&alice, gid, text("fox")).await.unwrap();
    assert_eq!(r.total, 4, "owner sees the staff channel");
    assert!(r.messages.iter().any(|m| m.id == hidden.id));
    assert_eq!(status(find(&carol, gid, text("fox")).await), 404);

    // web-search syntax
    let r = find(&bob, gid, text("fox -lazy")).await.unwrap();
    assert_eq!(r.total, 2);
    let r = find(&bob, gid, text("\"quick brown\"")).await.unwrap();
    assert_eq!(r.messages[0].id, m1.id);
    let r = find(&bob, gid, text("'); DROP TABLE messages; --"))
        .await
        .unwrap();
    assert_eq!(r.total, 0);

    // filters
    let r = find(
        &bob,
        gid,
        SearchQuery {
            author_id: Some(bob_id),
            ..text("fox")
        },
    )
    .await
    .unwrap();
    assert_eq!(r.total, 2);
    let r = find(
        &bob,
        gid,
        SearchQuery {
            has: Some("link".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        r.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m3.id]
    );
    let r = find(
        &bob,
        gid,
        SearchQuery {
            mentions: Some(alice_id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        r.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m2.id]
    );
    sqlx::query("UPDATE messages SET pinned_at = now() WHERE id = $1")
        .bind(m1.id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let r = find(
        &bob,
        gid,
        SearchQuery {
            pinned: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        r.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m1.id]
    );
    let r = find(
        &bob,
        gid,
        SearchQuery {
            before: Some(m2.created_at()),
            ..text("fox")
        },
    )
    .await
    .unwrap();
    assert_eq!(
        r.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m1.id]
    );
    let r = find(
        &bob,
        gid,
        SearchQuery {
            after: Some(m2.created_at()),
            ..text("fox")
        },
    )
    .await
    .unwrap();
    assert_eq!(
        r.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m3.id]
    );
    let up = upload_png(&bob, UploadKind::Attachment).await;
    let pic: Message = bob
        .post(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &CreateMessageRequest {
                content: "my fox picture".into(),
                attachments: vec![AttachmentRef {
                    upload_id: up.upload_id,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    for has in ["image", "file"] {
        let r = find(
            &bob,
            gid,
            SearchQuery {
                has: Some(has.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            r.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![pic.id],
            "{has}"
        );
    }
    let r = find(
        &bob,
        gid,
        SearchQuery {
            has: Some("video".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r.total, 0);
    assert_eq!(
        status(
            find(
                &bob,
                gid,
                SearchQuery {
                    has: Some("bogus".into()),
                    ..Default::default()
                }
            )
            .await
        ),
        400
    );
    assert_eq!(status(find(&bob, gid, SearchQuery::default()).await), 400);

    // channel scoping
    let r = find(
        &alice,
        gid,
        SearchQuery {
            channel_id: Some(staff),
            ..text("fox")
        },
    )
    .await
    .unwrap();
    assert_eq!(r.total, 1);
    assert_eq!(
        status(
            find(
                &bob,
                gid,
                SearchQuery {
                    channel_id: Some(staff),
                    ..text("fox")
                }
            )
            .await
        ),
        404
    );
    assert_eq!(
        status(
            find(
                &bob,
                gid,
                SearchQuery {
                    channel_id: Some(secret),
                    ..text("fox")
                }
            )
            .await
        ),
        404
    );

    // pagination
    let p1 = find(
        &bob,
        gid,
        SearchQuery {
            limit: Some(2),
            ..text("fox")
        },
    )
    .await
    .unwrap();
    let p2 = find(
        &bob,
        gid,
        SearchQuery {
            limit: Some(2),
            offset: Some(2),
            ..text("fox")
        },
    )
    .await
    .unwrap();
    assert_eq!((p1.total, p1.messages.len(), p2.messages.len()), (4, 2, 2));
    assert!(
        p1.messages
            .iter()
            .all(|m| !p2.messages.iter().any(|n| n.id == m.id))
    );
    let big = find(
        &bob,
        gid,
        SearchQuery {
            limit: Some(500),
            ..text("fox")
        },
    )
    .await
    .unwrap();
    assert!(big.messages.len() <= 25);

    // read history is required
    deny_in_channel(&srv, gid, general, Permissions::READ_MESSAGE_HISTORY).await;
    assert_eq!(find(&bob, gid, text("fox")).await.unwrap().total, 0);
}
