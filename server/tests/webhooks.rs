//! Webhooks: management permissions, token checks and execution.
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{join, make_channel, make_role, uid};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

async fn exec(
    srv: &TestServer,
    id: WebhookId,
    token: &str,
    body: &ExecuteWebhookRequest,
) -> Res<Message> {
    srv.client()
        .post(routes::WEBHOOK_EXECUTE, &[&id, &token], body)
        .await
}

fn text(c: &str) -> ExecuteWebhookRequest {
    ExecuteWebhookRequest {
        content: c.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn webhook_lifecycle_and_execution() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Hooks").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    join(&alice, &g, &bob).await;
    let mut bgw = bob.gateway().await;

    let req = CreateWebhookRequest {
        name: "CI Bot".into(),
        avatar: Some(
            upload_png(&alice, UploadKind::Avatar)
                .await
                .upload_id
                .to_string(),
        ),
    };
    let wh: Webhook = alice
        .post(routes::CHANNEL_WEBHOOKS, &[&general], &req)
        .await
        .unwrap();
    let token = wh.token.clone().expect("token returned on creation");
    assert!(wh.avatar.is_some());
    // listing never reveals tokens
    let listed: Vec<Webhook> = alice
        .get(routes::CHANNEL_WEBHOOKS, &[&general])
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].token.is_none());
    assert_eq!(
        alice
            .get::<Vec<Webhook>>(routes::GUILD_WEBHOOKS, &[&gid])
            .await
            .unwrap()
            .len(),
        1
    );
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM webhooks WHERE id = $1")
        .bind(wh.id.0)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_ne!(stored, token.as_bytes(), "only the hash is stored");

    // authorization
    let none = CreateWebhookRequest {
        name: "x".into(),
        avatar: None,
    };
    assert_eq!(
        status(
            bob.get::<Vec<Webhook>>(routes::CHANNEL_WEBHOOKS, &[&general])
                .await
        ),
        403
    );
    assert_eq!(
        status(
            bob.get::<Vec<Webhook>>(routes::GUILD_WEBHOOKS, &[&gid])
                .await
        ),
        403
    );
    assert_eq!(
        status(
            bob.post::<Webhook, _>(routes::CHANNEL_WEBHOOKS, &[&general], &none)
                .await
        ),
        403
    );
    assert_eq!(
        status(
            carol
                .get::<Vec<Webhook>>(routes::CHANNEL_WEBHOOKS, &[&general])
                .await
        ),
        404
    );
    assert_eq!(
        status(
            carol
                .get::<Vec<Webhook>>(routes::GUILD_WEBHOOKS, &[&gid])
                .await
        ),
        404
    );
    let rename = UpdateWebhookRequest {
        name: Some("Renamed".into()),
        ..Default::default()
    };
    assert_eq!(
        status(
            bob.patch::<Webhook, _>(routes::WEBHOOK, &[&wh.id], &rename)
                .await
        ),
        403
    );
    assert_eq!(
        status(
            carol
                .patch::<Webhook, _>(routes::WEBHOOK, &[&wh.id], &rename)
                .await
        ),
        404
    );
    assert_eq!(status(carol.delete(routes::WEBHOOK, &[&wh.id]).await), 404);
    // reserved names / encrypted channels
    let bad_name = CreateWebhookRequest {
        name: "everyone".into(),
        avatar: None,
    };
    assert_eq!(
        status(
            alice
                .post::<Webhook, _>(routes::CHANNEL_WEBHOOKS, &[&general], &bad_name)
                .await
        ),
        400
    );
    let secret = make_channel(&srv, gid, ChannelKind::Text, "secret", true).await;
    assert_eq!(
        status(
            alice
                .post::<Webhook, _>(routes::CHANNEL_WEBHOOKS, &[&secret], &none)
                .await
        ),
        400
    );

    // execution
    let alice_id = uid(&alice).await;
    let m = exec(
        &srv,
        wh.id,
        &token,
        &text(&format!("build passed <@{alice_id}>")),
    )
    .await
    .unwrap();
    assert_eq!(m.webhook_id, Some(wh.id));
    assert_eq!(m.author.username, "CI Bot");
    assert!(m.author.is_bot());
    assert_eq!(m.mentions, vec![alice_id]);
    bgw.expect(|e| matches!(e, Event::MessageCreate(x) if x.id == m.id).then_some(()))
        .await;

    // bad tokens
    assert_eq!(
        status(exec(&srv, wh.id, "wrong-token", &text("x")).await),
        404
    );
    let other: Webhook = alice
        .post(
            routes::CHANNEL_WEBHOOKS,
            &[&general],
            &CreateWebhookRequest {
                name: "Other".into(),
                avatar: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        status(exec(&srv, wh.id, other.token.as_ref().unwrap(), &text("x")).await),
        404
    );
    assert_eq!(
        status(exec(&srv, WebhookId::new(), &token, &text("x")).await),
        404
    );
    let mut truncated = token.clone();
    truncated.pop();
    assert_eq!(status(exec(&srv, wh.id, &truncated, &text("x")).await), 404);

    // username override; avatar_url only honoured for local media
    let local = upload_png(&alice, UploadKind::Avatar).await;
    let m = exec(
        &srv,
        wh.id,
        &token,
        &ExecuteWebhookRequest {
            content: "hi".into(),
            username: Some("Deploy".into()),
            avatar_url: Some(format!("{}/media/{}", srv.base, local.key)),
            embeds: vec![],
        },
    )
    .await
    .unwrap();
    assert_eq!(m.author.username, "Deploy");
    assert_eq!(m.author.avatar.as_ref().unwrap().key, local.key);
    let m = exec(
        &srv,
        wh.id,
        &token,
        &ExecuteWebhookRequest {
            content: "hi".into(),
            username: None,
            avatar_url: Some("https://tracker.example/pixel.png".into()),
            embeds: vec![],
        },
    )
    .await
    .unwrap();
    assert_eq!(m.author.avatar, wh.avatar, "remote avatar ignored");

    // validation
    assert_eq!(status(exec(&srv, wh.id, &token, &text("   ")).await), 400);
    let evil = ExecuteWebhookRequest {
        embeds: vec![Embed {
            title: Some("click".into()),
            url: Some("javascript:alert(1)".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(status(exec(&srv, wh.id, &token, &evil).await), 400);
    let rich = ExecuteWebhookRequest {
        embeds: vec![Embed {
            title: Some("Release v1".into()),
            url: Some("https://example.com/r".into()),
            fields: vec![EmbedField {
                name: "Status".into(),
                value: "green".into(),
                inline: true,
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    let m = exec(&srv, wh.id, &token, &rich).await.unwrap();
    assert_eq!(m.embeds.len(), 1);

    // manage: rename, move, delete
    let renamed: Webhook = alice
        .patch(routes::WEBHOOK, &[&wh.id], &rename)
        .await
        .unwrap();
    assert_eq!(renamed.name, "Renamed");
    let other_chan = make_channel(&srv, gid, ChannelKind::Text, "builds", false).await;
    let moved: Webhook = alice
        .patch(
            routes::WEBHOOK,
            &[&wh.id],
            &UpdateWebhookRequest {
                channel_id: Some(other_chan),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(moved.channel_id, other_chan);
    let g2 = guild(&alice, "Elsewhere").await;
    assert_eq!(
        status(
            alice
                .patch::<Webhook, _>(
                    routes::WEBHOOK,
                    &[&wh.id],
                    &UpdateWebhookRequest {
                        channel_id: Some(text_channel(&g2)),
                        ..Default::default()
                    }
                )
                .await
        ),
        400
    );
    assert_eq!(status(bob.delete(routes::WEBHOOK, &[&wh.id]).await), 403);
    alice.delete(routes::WEBHOOK, &[&wh.id]).await.unwrap();
    assert_eq!(status(exec(&srv, wh.id, &token, &text("x")).await), 404);
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE guild_id = $1 AND action LIKE 'webhook_%'",
    )
    .bind(gid.0)
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    assert_eq!(audits, 5);
}
