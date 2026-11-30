//! Role CRUD, ordering, assignment, hierarchy and permission-cache invalidation.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::OverwriteTarget;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[tokio::test]
async fn role_crud() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = make_guild(&alice, "Roles").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let mut bob_gw = bob.gateway().await;

    let req = CreateRoleRequest {
        name: "Helpers".into(),
        color: Some(ColorStyle {
            primary: Color(0x00ff88),
            secondary: None,
        }),
        hoist: true,
        ..Default::default()
    };
    fails(
        carol
            .post::<Role, _>(routes::GUILD_ROLES, &[&gid], &req)
            .await,
        404,
    );
    missing(
        bob.post::<Role, _>(routes::GUILD_ROLES, &[&gid], &req)
            .await,
    );
    let role: Role = alice
        .post(routes::GUILD_ROLES, &[&gid], &req)
        .await
        .unwrap();
    assert_eq!(role.position, 1);
    assert!(role.hoist);
    bob_gw
        .expect(|e| matches!(e, Event::RoleCreate(r) if r.id == role.id).then_some(()))
        .await;
    // new roles go to the bottom; existing ones shift up
    let second = make_role(&alice, gid, "Second", Permissions::empty()).await;
    assert_eq!(second.position, 1);
    let roles: Vec<Role> = bob.get(routes::GUILD_ROLES, &[&gid]).await.unwrap();
    assert_eq!(roles.len(), 3);
    assert_eq!(roles.iter().find(|r| r.id == role.id).unwrap().position, 2);
    fails(
        carol.get::<Vec<Role>>(routes::GUILD_ROLES, &[&gid]).await,
        404,
    );

    // validation
    fails(
        alice
            .post::<Role, _>(
                routes::GUILD_ROLES,
                &[&gid],
                &CreateRoleRequest {
                    name: "x".repeat(limits::ROLE_NAME_MAX + 1),
                    ..Default::default()
                },
            )
            .await,
        400,
    );

    // update
    let patch = UpdateRoleRequest {
        name: Some("Helpers+".into()),
        color: Patch::Clear,
        mentionable: Some(true),
        ..Default::default()
    };
    missing(
        bob.patch::<Role, _>(routes::GUILD_ROLE, &[&gid, &role.id], &patch)
            .await,
    );
    let updated: Role = alice
        .patch(routes::GUILD_ROLE, &[&gid, &role.id], &patch)
        .await
        .unwrap();
    assert_eq!(updated.name, "Helpers+");
    assert!(updated.color.is_none() && updated.mentionable);
    bob_gw
        .expect(|e| matches!(e, Event::RoleUpdate(r) if r.name == "Helpers+").then_some(()))
        .await;
    // @everyone: only permissions are editable, and it can't be deleted
    let everyone = gid.everyone_role();
    fails(
        alice
            .patch::<Role, _>(
                routes::GUILD_ROLE,
                &[&gid, &everyone],
                &UpdateRoleRequest {
                    name: Some("all".into()),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    fails(
        alice.delete(routes::GUILD_ROLE, &[&gid, &everyone]).await,
        400,
    );
    fails(
        alice
            .patch::<Role, _>(routes::GUILD_ROLE, &[&gid, &RoleId::new()], &patch)
            .await,
        404,
    );

    // delete
    missing(bob.delete(routes::GUILD_ROLE, &[&gid, &role.id]).await);
    alice
        .delete(routes::GUILD_ROLE, &[&gid, &role.id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::RoleDelete { role_id, .. } if *role_id == role.id).then_some(())
        })
        .await;
    let log: Vec<AuditLogEntry> = alice.get(routes::GUILD_AUDIT_LOG, &[&gid]).await.unwrap();
    for a in [
        AuditAction::RoleCreate,
        AuditAction::RoleUpdate,
        AuditAction::RoleDelete,
    ] {
        assert!(log.iter().any(|e| e.action == a), "{a:?}");
    }

    // managed roles can't be assigned or deleted
    let managed = RoleId::new();
    sqlx::query(
        "INSERT INTO roles (id, guild_id, name, position, managed) VALUES ($1,$2,'bot',1,TRUE)",
    )
    .bind(managed.0)
    .bind(gid.0)
    .execute(&srv.state.db)
    .await
    .unwrap();
    srv.state.perms.invalidate_guild(gid);
    let bob_id = uid(&bob).await;
    fails(
        alice
            .put_empty(routes::GUILD_MEMBER_ROLE, &[&gid, &bob_id, &managed])
            .await,
        403,
    );
    fails(
        alice.delete(routes::GUILD_ROLE, &[&gid, &managed]).await,
        403,
    );
}

#[tokio::test]
async fn hierarchy() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let bob_id = uid(&bob).await;
    let carol_id = uid(&carol).await;
    let g = make_guild(&alice, "Ranks").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    // bottom → top: low(1) mod(2) high(3)
    let high = make_role(&alice, gid, "high", Permissions::empty()).await;
    let moderator = make_role(
        &alice,
        gid,
        "mod",
        Permissions::MANAGE_ROLES | Permissions::KICK_MEMBERS,
    )
    .await;
    let low = make_role(&alice, gid, "low", Permissions::KICK_MEMBERS).await;
    let roles: Vec<Role> = alice.get(routes::GUILD_ROLES, &[&gid]).await.unwrap();
    let pos = |id: RoleId| roles.iter().find(|r| r.id == id).unwrap().position;
    assert!(pos(low.id) < pos(moderator.id) && pos(moderator.id) < pos(high.id));
    grant(&alice, gid, bob_id, moderator.id).await;
    let mut carol_gw = carol.gateway().await;

    // can assign roles below; not own top role or higher
    bob.put_empty(routes::GUILD_MEMBER_ROLE, &[&gid, &carol_id, &low.id])
        .await
        .unwrap();
    carol_gw
        .expect(|e| matches!(e, Event::MemberUpdate(m) if m.user.id == carol_id && m.roles.contains(&low.id)).then_some(()))
        .await;
    for r in [moderator.id, high.id] {
        fails(
            bob.put_empty(routes::GUILD_MEMBER_ROLE, &[&gid, &carol_id, &r])
                .await,
            403,
        );
    }
    fails(
        bob.patch::<Role, _>(
            routes::GUILD_ROLE,
            &[&gid, &high.id],
            &UpdateRoleRequest {
                name: Some("pwned".into()),
                ..Default::default()
            },
        )
        .await,
        403,
    );
    fails(
        bob.delete(routes::GUILD_ROLE, &[&gid, &moderator.id]).await,
        403,
    );
    // can't grant permissions he lacks
    missing(
        bob.post::<Role, _>(
            routes::GUILD_ROLES,
            &[&gid],
            &CreateRoleRequest {
                name: "evil".into(),
                permissions: Some(Permissions::BAN_MEMBERS),
                ..Default::default()
            },
        )
        .await,
    );
    missing(
        bob.patch::<Role, _>(
            routes::GUILD_ROLE,
            &[&gid, &low.id],
            &UpdateRoleRequest {
                permissions: Some(Permissions::KICK_MEMBERS | Permissions::ADMINISTRATOR),
                ..Default::default()
            },
        )
        .await,
    );
    let ok: Role = bob
        .patch(
            routes::GUILD_ROLE,
            &[&gid, &low.id],
            &UpdateRoleRequest {
                permissions: Some(Permissions::empty()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(ok.permissions.is_empty());
    // removing a role from someone
    bob.delete(routes::GUILD_MEMBER_ROLE, &[&gid, &carol_id, &low.id])
        .await
        .unwrap();
    let m: Member = alice
        .get(routes::GUILD_MEMBER, &[&gid, &carol_id])
        .await
        .unwrap();
    assert!(m.roles.is_empty());
    fails(
        bob.put_empty(routes::GUILD_MEMBER_ROLE, &[&gid, &UserId::new(), &low.id])
            .await,
        404,
    );
    missing(
        carol
            .put_empty(routes::GUILD_MEMBER_ROLE, &[&gid, &carol_id, &low.id])
            .await,
    );

    // reordering: bob can't move roles to/above his own; alice can reorder anything
    fails(
        bob.patch::<Vec<Role>, _>(
            routes::GUILD_ROLES,
            &[&gid],
            &vec![PositionUpdate {
                id: low.id,
                position: pos(high.id),
                parent_id: Patch::Keep,
            }],
        )
        .await,
        403,
    );
    let reordered: Vec<Role> = alice
        .patch(
            routes::GUILD_ROLES,
            &[&gid],
            &vec![PositionUpdate {
                id: high.id,
                position: 1,
                parent_id: Patch::Keep,
            }],
        )
        .await
        .unwrap();
    let p = |id: RoleId| reordered.iter().find(|r| r.id == id).unwrap().position;
    assert_eq!(p(high.id), 1);
    assert!(p(low.id) < p(moderator.id));
    // now bob outranks "high" and may manage it
    bob.put_empty(routes::GUILD_MEMBER_ROLE, &[&gid, &carol_id, &high.id])
        .await
        .unwrap();
    fails(
        alice
            .patch::<Vec<Role>, _>(
                routes::GUILD_ROLES,
                &[&gid],
                &vec![PositionUpdate {
                    id: gid.everyone_role(),
                    position: 3,
                    parent_id: Patch::Keep,
                }],
            )
            .await,
        400,
    );
}

#[tokio::test]
async fn role_changes_invalidate_permissions() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Cache").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut bob_gw = bob.gateway().await;
    let mut carol_gw = carol.gateway().await;

    // private channel visible to the "viewer" role
    let viewer = make_role(&alice, gid, "viewer", Permissions::empty()).await;
    let mut req = channel_req("vault", ChannelKind::Text);
    req.overwrites = vec![
        miackalvin_proto::permissions::PermissionOverwrite {
            target: OverwriteTarget::Role(gid.everyone_role()),
            allow: Permissions::empty(),
            deny: Permissions::VIEW_CHANNEL,
        },
        miackalvin_proto::permissions::PermissionOverwrite {
            target: OverwriteTarget::Role(viewer.id),
            allow: Permissions::VIEW_CHANNEL,
            deny: Permissions::empty(),
        },
    ];
    let vault = make_channel(&alice, gid, &req).await;
    fails(bob.get::<Channel>(routes::CHANNEL, &[&vault.id]).await, 404);

    grant(&alice, gid, bob_id, viewer.id).await;
    bob_gw
        .expect(|e| matches!(e, Event::ChannelCreate(c) if c.id == vault.id).then_some(()))
        .await;
    let _: Channel = bob.get(routes::CHANNEL, &[&vault.id]).await.unwrap();
    carol_gw
        .expect_none(
            300,
            |e| matches!(e, Event::ChannelCreate(c) if c.id == vault.id),
        )
        .await;
    alice
        .delete(routes::GUILD_MEMBER_ROLE, &[&gid, &bob_id, &viewer.id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelDelete { channel_id, .. } if *channel_id == vault.id)
                .then_some(())
        })
        .await;
    fails(bob.get::<Channel>(routes::CHANNEL, &[&vault.id]).await, 404);

    // role permission changes take effect immediately
    let general = chan(&g, "general");
    let talker = make_role(&alice, gid, "talker", Permissions::SEND_MESSAGES).await;
    let _: Role = alice
        .patch(
            routes::GUILD_ROLE,
            &[&gid, &gid.everyone_role()],
            &UpdateRoleRequest {
                permissions: Some(Permissions::DEFAULT_EVERYONE - Permissions::SEND_MESSAGES),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    missing(
        bob.post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &CreateMessageRequest {
                content: "hi".into(),
                ..Default::default()
            },
        )
        .await,
    );
    grant(&alice, gid, bob_id, talker.id).await;
    send(&bob, general, "I can talk").await;
    let _: Role = alice
        .patch(
            routes::GUILD_ROLE,
            &[&gid, &talker.id],
            &UpdateRoleRequest {
                permissions: Some(Permissions::empty()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    missing(
        bob.post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &CreateMessageRequest {
                content: "still?".into(),
                ..Default::default()
            },
        )
        .await,
    );

    // @everyone losing VIEW_CHANNEL hides every channel at once
    let _: Role = alice
        .patch(
            routes::GUILD_ROLE,
            &[&gid, &gid.everyone_role()],
            &UpdateRoleRequest {
                permissions: Some(Permissions::empty()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    carol_gw
        .expect(|e| {
            matches!(e, Event::ChannelDelete { channel_id, .. } if *channel_id == general)
                .then_some(())
        })
        .await;
    fails(
        carol.get::<Channel>(routes::CHANNEL, &[&general]).await,
        404,
    );

    // deleting a role that grants access revokes it
    let _: Role = alice
        .patch(
            routes::GUILD_ROLE,
            &[&gid, &gid.everyone_role()],
            &UpdateRoleRequest {
                permissions: Some(Permissions::DEFAULT_EVERYONE),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    grant(&alice, gid, bob_id, viewer.id).await;
    let _: Channel = bob.get(routes::CHANNEL, &[&vault.id]).await.unwrap();
    alice
        .delete(routes::GUILD_ROLE, &[&gid, &viewer.id])
        .await
        .unwrap();
    fails(bob.get::<Channel>(routes::CHANNEL, &[&vault.id]).await, 404);
    let left: Channel = alice.get(routes::CHANNEL, &[&vault.id]).await.unwrap();
    assert_eq!(
        left.overwrites.len(),
        1,
        "role overwrite removed with the role"
    );
}
