//! Guild discovery.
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

#[tokio::test]
async fn only_discoverable_guilds_are_listed() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let public = guild(&alice, "Rust Learners").await;
    let busy = guild(&alice, "Busy Board Games").await;
    let _private = guild(&alice, "Secret Rust Club").await;
    join(&alice, &busy, &bob).await;
    sqlx::query(
        "UPDATE guilds SET discoverable = TRUE, description = 'learn rust together' WHERE id = $1",
    )
    .bind(public.guild.id.0)
    .execute(&srv.state.db)
    .await
    .unwrap();
    sqlx::query("UPDATE guilds SET discoverable = TRUE WHERE id = $1")
        .bind(busy.guild.id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();

    let all: Vec<GuildPreview> = bob.get(routes::DISCOVERY, &[]).await.unwrap();
    assert_eq!(
        all.iter().map(|g| g.id).collect::<Vec<_>>(),
        vec![busy.guild.id, public.guild.id],
        "ordered by member count; private guilds hidden"
    );
    assert_eq!(all[0].member_count, 2);
    let rust: Vec<GuildPreview> = bob
        .get_q(
            routes::DISCOVERY,
            &[],
            &DiscoveryQuery {
                q: Some("rust".into()),
                offset: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        rust.iter().map(|g| g.id).collect::<Vec<_>>(),
        vec![public.guild.id]
    );
    let by_desc: Vec<GuildPreview> = bob
        .get_q(
            routes::DISCOVERY,
            &[],
            &DiscoveryQuery {
                q: Some("TOGETHER".into()),
                offset: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(by_desc.len(), 1);
    let wildcard: Vec<GuildPreview> = bob
        .get_q(
            routes::DISCOVERY,
            &[],
            &DiscoveryQuery {
                q: Some("%".into()),
                offset: None,
            },
        )
        .await
        .unwrap();
    assert!(wildcard.is_empty());
    let page2: Vec<GuildPreview> = bob
        .get_q(
            routes::DISCOVERY,
            &[],
            &DiscoveryQuery {
                q: None,
                offset: Some(1),
            },
        )
        .await
        .unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(
        status(
            srv.client()
                .get::<Vec<GuildPreview>>(routes::DISCOVERY, &[])
                .await
        ),
        401
    );
}

#[tokio::test]
async fn discoverable_guilds_can_be_joined_by_id() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let public = guild(&alice, "Open Hall").await;
    let private = guild(&alice, "Back Room").await;
    sqlx::query("UPDATE guilds SET discoverable = TRUE WHERE id = $1")
        .bind(public.guild.id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();

    let preview: Invite = bob.get(routes::INVITE, &[&public.guild.id]).await.unwrap();
    assert_eq!(preview.guild.id, public.guild.id);
    let joined: GuildFull = bob
        .post_empty(routes::INVITE, &[&public.guild.id])
        .await
        .unwrap();
    assert_eq!(joined.guild.id, public.guild.id);
    assert_eq!(joined.guild.member_count, 2);

    // Not discoverable: the id is not an invite.
    assert_eq!(
        status(
            bob.post_empty::<GuildFull>(routes::INVITE, &[&private.guild.id])
                .await
        ),
        400
    );
    assert_eq!(
        status(
            bob.get::<Invite>(routes::INVITE, &[&private.guild.id])
                .await
        ),
        400
    );
}
