//! Built-in avatar decorations and default soundboard sounds (`seed.rs`).
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;

use common::*;
use miackalvin_proto::models::*;
use miackalvin_proto::*;

async fn seeded() -> TestServer {
    TestServer::start_with(|c| c.instance.seed_builtin_content = true).await
}

#[tokio::test]
async fn builtin_catalogue_is_seeded_and_served() {
    let srv = seeded().await;
    let alice = srv.user("alice").await;

    let catalog: CosmeticsCatalog = alice.get(routes::COSMETICS, &[]).await.unwrap();
    assert!(
        catalog.decorations.len() >= 8,
        "{} decorations",
        catalog.decorations.len()
    );
    let names: Vec<&str> = catalog
        .decorations
        .iter()
        .map(|d| d.name.as_str())
        .collect();
    for want in ["Neon Ring", "Sparkles", "Flames", "Sakura Petals", "Frost"] {
        assert!(names.contains(&want), "missing {want}: {names:?}");
    }
    assert!(catalog.decorations.iter().all(|d| d.image.animated));
    // Seeded effects from the migration are still there too.
    assert!(!catalog.effects.is_empty());

    let sounds: Vec<Sound> = alice.get(routes::DEFAULT_SOUNDS, &[]).await.unwrap();
    assert!(sounds.len() >= 8, "{} sounds", sounds.len());
    for s in &sounds {
        assert!(s.guild_id.is_none());
        assert!(s.duration_ms > 0 && s.duration_ms <= 3_000, "{}", s.name);
        assert!(s.emoji.is_some());
    }

    // The stored media is served with the right type.
    let http = reqwest::Client::new();
    let deco = &catalog.decorations[0];
    let r = http
        .get(format!("{}/media/{}", srv.base, deco.image.key))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "image/png");
    let body = r.bytes().await.unwrap();
    assert!(body.windows(4).any(|w| w == b"acTL"), "APNG");

    let r = http
        .get(format!("{}/media/{}", srv.base, sounds[0].key))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "audio/wav");
}

#[tokio::test]
async fn seeding_is_skipped_when_catalogues_exist() {
    let srv = seeded().await;
    // A second pass (e.g. a restart) must not duplicate anything.
    miackalvin_server::seed::seed_builtin_content(
        &srv.state.db,
        srv.state.storage.as_ref(),
        &srv.state.config,
    )
    .await
    .unwrap();
    let alice = srv.user("alice").await;
    let catalog: CosmeticsCatalog = alice.get(routes::COSMETICS, &[]).await.unwrap();
    let sounds: Vec<Sound> = alice.get(routes::DEFAULT_SOUNDS, &[]).await.unwrap();
    assert_eq!(catalog.decorations.len(), 8);
    assert_eq!(sounds.len(), 8);
}

#[tokio::test]
async fn default_sounds_require_auth_and_seeding_can_be_disabled() {
    let srv = TestServer::start().await; // seeding disabled in test config
    let anon = srv.client();
    assert_eq!(
        anon.get::<Vec<Sound>>(routes::DEFAULT_SOUNDS, &[])
            .await
            .unwrap_err()
            .status,
        401
    );
    let alice = srv.user("alice").await;
    let catalog: CosmeticsCatalog = alice.get(routes::COSMETICS, &[]).await.unwrap();
    assert!(catalog.decorations.is_empty());
    assert!(
        alice
            .get::<Vec<Sound>>(routes::DEFAULT_SOUNDS, &[])
            .await
            .unwrap()
            .is_empty()
    );
}
