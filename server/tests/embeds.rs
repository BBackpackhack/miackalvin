//! Link previews against a local site (private fetches enabled for tests),
//! suppression rules and SSRF protection.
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
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

async fn fake_site() -> (String, Arc<AtomicUsize>) {
    use axum::routing::get;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let page = r##"<!doctype html><html><head>
        <title>ignored</title>
        <meta property="og:title" content="Rust 2026 Released">
        <meta property="og:description" content="Faster builds &amp; happier devs.">
        <meta property="og:site_name" content="Rust Blog">
        <meta property="og:type" content="article">
        <meta property="og:image" content="/cover.png">
        <meta name="theme-color" content="#dea584">
        </head><body>hi</body></html>"##;
    let app = axum::Router::new()
        .route(
            "/post",
            get(move || {
                h.fetch_add(1, Ordering::SeqCst);
                async move { ([("content-type", "text/html; charset=utf-8")], page) }
            }),
        )
        .route(
            "/cover.png",
            get(|| async { ([("content-type", "image/png")], png(1600, 800)) }),
        )
        .route(
            "/photo",
            get(|| async {
                (
                    [("content-type", "application/octet-stream")],
                    jpeg_with_exif(64, 48, "SECRET-GPS"),
                )
            }),
        )
        .route(
            "/blank",
            get(|| async { ([("content-type", "text/html")], "<p>no meta</p>") }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, hits)
}

async fn say(c: &Client, ch: ChannelId, content: &str, flags: MessageFlags) -> Message {
    c.post(
        routes::CHANNEL_MESSAGES,
        &[&ch],
        &CreateMessageRequest {
            content: content.into(),
            flags,
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn links_are_unfurled_safely() {
    let (site, hits) = fake_site().await;
    let srv = TestServer::start_with(|c| {
        c.embeds.enabled = true;
        c.security.allow_private_fetch = true;
    })
    .await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = guild(&alice, "Links").await;
    let ch = text_channel(&g);
    join(&alice, &g, &bob).await;
    let mut bgw = bob.gateway().await;

    let m = say(
        &alice,
        ch,
        &format!("new release: {site}/post!"),
        MessageFlags::empty(),
    )
    .await;
    let updated = bgw
        .expect(|e| match e {
            Event::MessageUpdate(x) if x.id == m.id => Some(x.clone()),
            _ => None,
        })
        .await;
    let e = &updated.embeds[0];
    assert_eq!(e.kind, EmbedKind::Article);
    assert_eq!(e.title.as_deref(), Some("Rust 2026 Released"));
    assert_eq!(
        e.description.as_deref(),
        Some("Faster builds & happier devs.")
    );
    assert_eq!(e.site_name.as_deref(), Some("Rust Blog"));
    assert_eq!(e.color, Some(Color(0xdea584)));
    let thumb = e.thumbnail.as_ref().expect("og:image proxied");
    assert!(thumb.key.starts_with("embeds/"));
    assert_eq!(
        (thumb.width, thumb.height),
        (Some(1280), Some(640)),
        "re-encoded + resized"
    );
    let r = raw_get(&srv, &format!("/media/{}", thumb.key)).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "image/png");
    // persisted on the message row
    let stored: serde_json::Value = sqlx::query_scalar("SELECT embeds FROM messages WHERE id = $1")
        .bind(m.id.0)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(stored[0]["title"], "Rust 2026 Released");

    // direct image links become image embeds with metadata stripped
    let m2 = say(&bob, ch, &format!("{site}/photo"), MessageFlags::empty()).await;
    let updated = bgw
        .expect(|e| match e {
            Event::MessageUpdate(x) if x.id == m2.id => Some(x.clone()),
            _ => None,
        })
        .await;
    let img = updated.embeds[0].image.as_ref().unwrap();
    assert_eq!(updated.embeds[0].kind, EmbedKind::Image);
    let body = raw_get(&srv, &format!("/media/{}", img.key))
        .await
        .bytes()
        .await
        .unwrap();
    assert!(!body.windows(10).any(|w| w == b"SECRET-GPS"));

    // suppressed: <url>, code, SUPPRESS_EMBEDS, pages without metadata
    let before = hits.load(Ordering::SeqCst);
    let quiet = [
        say(
            &alice,
            ch,
            &format!("<{site}/post?a=1>"),
            MessageFlags::empty(),
        )
        .await,
        say(
            &alice,
            ch,
            &format!("`{site}/post?a=2`"),
            MessageFlags::empty(),
        )
        .await,
        say(
            &alice,
            ch,
            &format!("{site}/post?a=3"),
            MessageFlags::SUPPRESS_EMBEDS,
        )
        .await,
        say(&alice, ch, &format!("{site}/blank"), MessageFlags::empty()).await,
    ];
    let ids: Vec<MessageId> = quiet.iter().map(|m| m.id).collect();
    bgw.expect_none(
        1500,
        |e| matches!(e, Event::MessageUpdate(x) if ids.contains(&x.id)),
    )
    .await;
    assert_eq!(
        hits.load(Ordering::SeqCst),
        before,
        "suppressed links are never fetched"
    );
}

#[tokio::test]
async fn private_addresses_are_never_fetched() {
    let (site, hits) = fake_site().await;
    let srv = TestServer::start_with(|c| {
        c.embeds.enabled = true;
        c.security.allow_private_fetch = false;
    })
    .await;
    let alice = srv.user("alice").await;
    let g = guild(&alice, "SSRF").await;
    let ch = text_channel(&g);
    let mut agw = alice.gateway().await;
    let m = say(
        &alice,
        ch,
        &format!("{site}/post http://169.254.169.254/latest/meta-data/"),
        MessageFlags::empty(),
    )
    .await;
    agw.expect_none(
        1500,
        |e| matches!(e, Event::MessageUpdate(x) if x.id == m.id),
    )
    .await;
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn embed_links_permission_is_required() {
    let (site, hits) = fake_site().await;
    let srv = TestServer::start_with(|c| {
        c.embeds.enabled = true;
        c.security.allow_private_fetch = true;
    })
    .await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = guild(&alice, "No previews").await;
    let ch = text_channel(&g);
    join(&alice, &g, &bob).await;
    set_everyone(
        &srv,
        g.guild.id,
        Permissions::DEFAULT_EVERYONE - Permissions::EMBED_LINKS,
    )
    .await;
    let mut agw = alice.gateway().await;
    let m = say(
        &bob,
        ch,
        &format!("{site}/post?perm"),
        MessageFlags::empty(),
    )
    .await;
    agw.expect_none(
        1500,
        |e| matches!(e, Event::MessageUpdate(x) if x.id == m.id),
    )
    .await;
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}
