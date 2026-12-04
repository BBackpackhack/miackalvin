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
    for want in [
        "Aurora Halo",
        "Royal Crown",
        "Cat Ears",
        "Hologram",
        "Galaxy Orbit",
    ] {
        assert!(names.contains(&want), "missing {want}: {names:?}");
    }
    assert!(catalog.decorations.iter().all(|d| d.image.animated));
    // The current built-in effects replaced the migration's first set.
    let fx: Vec<&str> = catalog.effects.iter().map(|e| e.name.as_str()).collect();
    for want in ["Starlight", "Cherry Breeze", "Northern Lights"] {
        assert!(fx.contains(&want), "missing {want}: {fx:?}");
    }
    assert!(!fx.contains(&"Sakura Drift"), "{fx:?}");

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
    assert_eq!(catalog.decorations.len(), 10);
    assert_eq!(catalog.effects.len(), 12);
    assert_eq!(sounds.len(), 8);
}

#[tokio::test]
async fn a_new_builtin_revision_replaces_and_unequips_the_old_one() {
    let srv = seeded().await;
    let alice = srv.user("alice").await;
    let db = &srv.state.db;
    // Pretend the instance has revision 1: an old built-in decoration and
    // effect that alice wears, plus an admin's own decoration.
    let old_deco = uuid::Uuid::now_v7();
    let custom = uuid::Uuid::now_v7();
    for (id, pack) in [(old_deco, "Built-in"), (custom, "Custom")] {
        sqlx::query("INSERT INTO avatar_decorations (id, name, image_key, pack) VALUES ($1, 'Old', 'x/y.png', $2)")
            .bind(id)
            .bind(pack)
            .execute(db)
            .await
            .unwrap();
    }
    let old_fx: uuid::Uuid = sqlx::query_scalar("SELECT id FROM profile_effects LIMIT 1")
        .fetch_one(db)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET avatar_decoration_id = $1, profile_effect_id = $2 WHERE username = 'alice'")
        .bind(old_deco)
        .bind(old_fx)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE builtin_versions SET version = 1")
        .execute(db)
        .await
        .unwrap();

    miackalvin_server::seed::seed_builtin_content(
        db,
        srv.state.storage.as_ref(),
        &srv.state.config,
    )
    .await
    .unwrap();

    let catalog: CosmeticsCatalog = alice.get(routes::COSMETICS, &[]).await.unwrap();
    assert_eq!(
        catalog.decorations.len(),
        11,
        "10 built-in + the admin's own"
    );
    assert!(catalog.decorations.iter().any(|d| d.id.0 == custom));
    assert!(!catalog.decorations.iter().any(|d| d.id.0 == old_deco));
    assert!(!catalog.effects.iter().any(|e| e.id.0 == old_fx));
    let (d, e): (Option<uuid::Uuid>, Option<uuid::Uuid>) = sqlx::query_as(
        "SELECT avatar_decoration_id, profile_effect_id FROM users WHERE username = 'alice'",
    )
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!((d, e), (None, None), "removed items are unequipped");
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
