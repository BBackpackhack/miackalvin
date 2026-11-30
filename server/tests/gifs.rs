//! GIF libraries, search and the external-provider privacy proxy (against a
//! fake provider on localhost).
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
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

async fn add_gif(
    c: &Client,
    route: &str,
    args: &[&dyn std::fmt::Display],
    title: &str,
    tags: &[&str],
) -> Res<Gif> {
    let up = c
        .upload(UploadKind::Gif, "a.gif", "image/gif", gif(3, 24, 16))
        .await
        .unwrap();
    c.post(
        route,
        args,
        &CreateGifRequest {
            upload_id: up.upload_id,
            title: title.into(),
            tags: tags.iter().map(|s| s.to_string()).collect(),
        },
    )
    .await
}

#[tokio::test]
async fn personal_and_guild_libraries() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "GIF Club").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;

    let mine = add_gif(
        &alice,
        routes::ME_GIFS,
        &[],
        "Happy Dance",
        &["Party", "party", "yay"],
    )
    .await
    .unwrap();
    assert_eq!(mine.owner, GifOwner::User(uid(&alice).await));
    assert_eq!(mine.tags, vec!["party", "yay"]);
    assert_eq!((mine.width, mine.height), (24, 16));
    assert!(
        raw_get(&srv, &format!("/media/{}", mine.preview_key))
            .await
            .status()
            == 200
    );
    // personal libraries are private
    assert!(
        bob.get::<Vec<Gif>>(routes::ME_GIFS, &[])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(status(bob.delete(routes::GIF, &[&mine.id]).await), 404);

    let gg = add_gif(&bob, routes::GUILD_GIFS, &[&gid], "Server Meme", &["meme"])
        .await
        .unwrap();
    assert_eq!(gg.owner, GifOwner::Guild(gid));
    assert_eq!(
        alice
            .get::<Vec<Gif>>(routes::GUILD_GIFS, &[&gid])
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        status(carol.get::<Vec<Gif>>(routes::GUILD_GIFS, &[&gid]).await),
        404
    );
    assert_eq!(
        status(add_gif(&carol, routes::GUILD_GIFS, &[&gid], "x", &[]).await),
        404
    );

    // search: title or tag match, guild library only for members
    let r: GifSearchResponse = alice
        .get_q(
            routes::GIF_SEARCH,
            &[],
            &GifSearchQuery {
                q: Some("dance".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(r.library.len(), 1);
    assert!(r.external.is_empty(), "no provider configured");
    let r: GifSearchResponse = alice
        .get_q(
            routes::GIF_SEARCH,
            &[],
            &GifSearchQuery {
                q: Some("MEME".into()),
                guild_id: Some(gid),
                limit: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(r.library.len(), 1);
    assert_eq!(r.library[0].id, gg.id);
    assert_eq!(
        status(
            carol
                .get_q::<GifSearchResponse, _>(
                    routes::GIF_SEARCH,
                    &[],
                    &GifSearchQuery {
                        q: Some("meme".into()),
                        guild_id: Some(gid),
                        limit: None,
                    }
                )
                .await
        ),
        404
    );
    // LIKE wildcards are literal
    let r: GifSearchResponse = alice
        .get_q(
            routes::GIF_SEARCH,
            &[],
            &GifSearchQuery {
                q: Some("%".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(r.library.is_empty());
    let t: GifSearchResponse = alice
        .get_q(
            routes::GIF_TRENDING,
            &[],
            &GifSearchQuery {
                guild_id: Some(gid),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(t.library.len(), 2);

    // guild GIF deletion: creator (CREATE_EXPRESSIONS) or MANAGE_EXPRESSIONS
    let other = add_gif(&alice, routes::GUILD_GIFS, &[&gid], "Owner's", &[])
        .await
        .unwrap();
    assert_eq!(status(bob.delete(routes::GIF, &[&other.id]).await), 403);
    bob.delete(routes::GIF, &[&gg.id]).await.unwrap();
    alice.delete(routes::GIF, &[&other.id]).await.unwrap();
    alice.delete(routes::GIF, &[&mine.id]).await.unwrap();
    assert!(
        alice
            .get::<Vec<Gif>>(routes::ME_GIFS, &[])
            .await
            .unwrap()
            .is_empty()
    );

    // without CREATE_EXPRESSIONS bob can't add guild GIFs
    set_everyone(
        &srv,
        gid,
        Permissions::DEFAULT_EVERYONE - Permissions::CREATE_EXPRESSIONS,
    )
    .await;
    assert_eq!(
        status(add_gif(&bob, routes::GUILD_GIFS, &[&gid], "x", &[]).await),
        403
    );
    // validation
    assert_eq!(
        status(add_gif(&alice, routes::ME_GIFS, &[], &"x".repeat(101), &[]).await),
        400
    );
}

/// Fake Tenor-compatible API + media CDN.
async fn fake_provider() -> (String, Arc<AtomicUsize>) {
    use axum::routing::get;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let hits = Arc::new(AtomicUsize::new(0));
    let b2 = base.clone();
    let b3 = base.clone();
    let h2 = hits.clone();
    let app = axum::Router::new()
        .route(
            "/v2/search",
            get(
                move |q: axum::extract::Query<std::collections::HashMap<String, String>>| {
                    let base = b2.clone();
                    async move {
                        assert_eq!(q.get("key").map(String::as_str), Some("test-key"));
                        let term = q.get("q").cloned().unwrap_or_default();
                        axum::Json(serde_json::json!({"results":[
                            {"id":"t1","title":format!("{term} gif"),"media_formats":{
                                "gif":{"url":format!("{base}/media/a.gif"),"dims":[24,16]},
                                "tinygif":{"url":format!("{base}/media/a.gif"),"dims":[24,16]}}},
                            {"id":"t2","title":"html","media_formats":{
                                "gif":{"url":format!("{base}/media/evil.gif"),"dims":[1,1]}}},
                            {"id":"t3","title":"elsewhere","media_formats":{
                                "gif":{"url":"https://example.com/x.gif","dims":[1,1]}}}
                        ]}))
                    }
                },
            ),
        )
        .route(
            "/v2/featured",
            get(move || {
                let base = b3.clone();
                async move {
                    axum::Json(serde_json::json!({"results":[
                        {"id":"f1","title":"trend","media_formats":{
                            "gif":{"url":format!("{base}/media/a.gif"),"dims":[24,16]}}}
                    ]}))
                }
            }),
        )
        .route(
            "/media/a.gif",
            get(move || {
                h2.fetch_add(1, Ordering::SeqCst);
                async { ([("content-type", "image/gif")], gif(2, 24, 16)) }
            }),
        )
        .route(
            "/media/evil.gif",
            get(|| async { ([("content-type", "image/gif")], "<script>alert(1)</script>") }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, hits)
}

#[tokio::test]
async fn external_provider_is_proxied() {
    let (base, hits) = fake_provider().await;
    let host = base.trim_start_matches("http://").to_string();
    let srv = TestServer::start_with(|c| {
        c.gifs.provider = Some("tenor".into());
        c.gifs.api_key = Some("test-key".into());
        c.gifs.base_url = Some(format!("{base}/v2"));
        c.gifs.media_hosts = vec![host.clone()];
        c.security.allow_private_fetch = true;
    })
    .await;
    let alice = srv.user("alice").await;
    let info: InstanceInfo = alice.get(routes::INSTANCE, &[]).await.unwrap();
    assert!(info.gif_provider_enabled);

    let r: GifSearchResponse = alice
        .get_q(
            routes::GIF_SEARCH,
            &[],
            &GifSearchQuery {
                q: Some("cat".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // the off-list item is dropped; URLs are rewritten to the proxy
    assert_eq!(r.external.len(), 2);
    assert_eq!(r.external[0].title, "cat gif");
    for e in &r.external {
        assert!(e.url.starts_with("/gifs/proxy/"));
        assert!(!e.url.contains("127.0.0.1"));
    }
    let resp = raw_get(&srv, &r.external[0].url).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "image/gif");
    assert_eq!(resp.headers()["x-content-type-options"], "nosniff");
    assert_eq!(
        resp.headers()["content-security-policy"],
        "sandbox; default-src 'none'"
    );
    assert_eq!(resp.bytes().await.unwrap().to_vec(), gif(2, 24, 16));
    // second request is served from the cache
    assert_eq!(raw_get(&srv, &r.external[0].url).await.status(), 200);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // allow-listed host but not an image → refused
    assert_eq!(raw_get(&srv, &r.external[1].url).await.status(), 404);
    // hosts outside the allow-list are never fetched (SSRF / open proxy)
    for target in [
        "http://example.com/x.gif".to_string(),
        format!(
            "http://{}/media/a.gif",
            host.replace("127.0.0.1", "localhost")
        ),
        "http://169.254.169.254/latest/meta-data/".to_string(),
        "file:///etc/passwd".to_string(),
    ] {
        let p = miackalvin_server::api::gifs::proxy_path(&target);
        assert_eq!(raw_get(&srv, &p).await.status(), 404, "{target}");
    }
    assert_eq!(raw_get(&srv, "/gifs/proxy/not*base64").await.status(), 404);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let t: GifSearchResponse = alice
        .get_q(routes::GIF_TRENDING, &[], &GifSearchQuery::default())
        .await
        .unwrap();
    assert_eq!(t.external.len(), 1);
    assert_eq!(t.external[0].provider_id, "f1");
}

#[tokio::test]
async fn proxy_disabled_without_provider() {
    let srv = TestServer::start().await;
    let p = miackalvin_server::api::gifs::proxy_path("https://media.tenor.com/a.gif");
    assert_eq!(raw_get(&srv, &p).await.status(), 404);
}
