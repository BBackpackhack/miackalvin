//! Guild invite listing and revocation.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[tokio::test]
async fn list_and_revoke_invites() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let outsider = srv.user("outsider").await;
    let g = make_guild(&alice, "Invites").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut alice_gw = alice.gateway().await;

    let bobs: Invite = bob
        .post(
            routes::CHANNEL_INVITES,
            &[&general],
            &CreateInviteRequest::default(),
        )
        .await
        .unwrap();
    let alices: Invite = alice
        .post(
            routes::CHANNEL_INVITES,
            &[&general],
            &CreateInviteRequest::default(),
        )
        .await
        .unwrap();

    let list: Vec<Invite> = alice.get(routes::GUILD_INVITES, &[&gid]).await.unwrap();
    assert!(list.iter().any(|i| i.code == bobs.code));
    assert!(list.iter().any(|i| i.code == alices.code));
    missing(bob.get::<Vec<Invite>>(routes::GUILD_INVITES, &[&gid]).await);
    fails(
        outsider
            .get::<Vec<Invite>>(routes::GUILD_INVITES, &[&gid])
            .await,
        404,
    );

    // creators can revoke their own; others need MANAGE_GUILD / MANAGE_CHANNELS
    missing(carol.delete(routes::INVITE, &[&alices.code]).await);
    fails(outsider.delete(routes::INVITE, &[&alices.code]).await, 404);
    bob.delete(routes::INVITE, &[&bobs.code]).await.unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::InviteDelete { code, .. } if *code == bobs.code).then_some(())
        })
        .await;
    alice.delete(routes::INVITE, &[&alices.code]).await.unwrap();
    fails(
        srv.client()
            .get::<Invite>(routes::INVITE, &[&alices.code])
            .await,
        400,
    );
    fails(alice.delete(routes::INVITE, &[&alices.code]).await, 404);
    let log: Vec<AuditLogEntry> = alice.get(routes::GUILD_AUDIT_LOG, &[&gid]).await.unwrap();
    assert!(log.iter().any(|e| e.action == AuditAction::InviteCreate));
    assert!(log.iter().any(|e| e.action == AuditAction::InviteDelete));
}
