//! Member list/search, nicknames, roles, timeouts, kicks, self profile and
//! gateway member chunks.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::{ClientMessage, Event, Subscribe};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[tokio::test]
async fn list_search_get() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let bobby = srv.user("bobby").await;
    let carol = srv.user("carol").await;
    let outsider = srv.user("outsider").await;
    let g = make_guild(&alice, "Members").await;
    let gid = g.guild.id;
    for c in [&bob, &bobby, &carol] {
        join(&alice, &g, c).await;
    }
    let all: Vec<Member> = bob.get(routes::GUILD_MEMBERS, &[&gid]).await.unwrap();
    assert_eq!(all.len(), 4);
    fails(
        outsider
            .get::<Vec<Member>>(routes::GUILD_MEMBERS, &[&gid])
            .await,
        404,
    );

    let found: Vec<Member> = bob
        .get_q(
            routes::GUILD_MEMBERS,
            &[&gid],
            &MembersQuery {
                query: Some("BOB".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut names: Vec<_> = found.iter().map(|m| m.user.username.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["bob", "bobby"]);
    // LIKE wildcards are escaped
    let none: Vec<Member> = bob
        .get_q(
            routes::GUILD_MEMBERS,
            &[&gid],
            &MembersQuery {
                query: Some("%".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(none.is_empty());
    // nickname search
    let carol_id = uid(&carol).await;
    let _: Member = alice
        .patch(
            routes::GUILD_MEMBER,
            &[&gid, &carol_id],
            &UpdateMemberRequest {
                nickname: Patch::Set("Zed".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let zed: Vec<Member> = bob
        .get_q(
            routes::GUILD_MEMBERS,
            &[&gid],
            &MembersQuery {
                query: Some("ze".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(zed.len(), 1);
    assert_eq!(zed[0].user.id, carol_id);

    // pagination
    let page1: Vec<Member> = bob
        .get_q(
            routes::GUILD_MEMBERS,
            &[&gid],
            &MembersQuery {
                limit: Some(2),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page1.len(), 2);
    let page2: Vec<Member> = bob
        .get_q(
            routes::GUILD_MEMBERS,
            &[&gid],
            &MembersQuery {
                limit: Some(2),
                after: Some(page1[1].user.id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page2.len(), 2);
    assert!(
        page2
            .iter()
            .all(|m| !page1.iter().any(|p| p.user.id == m.user.id))
    );

    // single member
    let m: Member = bob
        .get(routes::GUILD_MEMBER, &[&gid, &carol_id])
        .await
        .unwrap();
    assert_eq!(m.nickname.as_deref(), Some("Zed"));
    fails(
        bob.get::<Member>(routes::GUILD_MEMBER, &[&gid, &uid(&outsider).await])
            .await,
        404,
    );
    fails(
        outsider
            .get::<Member>(routes::GUILD_MEMBER, &[&gid, &carol_id])
            .await,
        404,
    );
}

#[tokio::test]
async fn nicknames_and_self_profile() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let (alice_id, bob_id, carol_id) = (uid(&alice).await, uid(&bob).await, uid(&carol).await);
    let g = make_guild(&alice, "Nicks").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut alice_gw = alice.gateway().await;

    let me: Member = bob
        .patch(
            routes::GUILD_MEMBER_ME,
            &[&gid],
            &UpdateSelfMemberRequest {
                nickname: Patch::Set("Bobert".into()),
                bio: Patch::Set("hi there".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(me.nickname.as_deref(), Some("Bobert"));
    assert_eq!(me.bio.as_deref(), Some("hi there"));
    alice_gw
        .expect(|e| {
            matches!(e, Event::MemberUpdate(m) if m.nickname.as_deref() == Some("Bobert"))
                .then_some(())
        })
        .await;
    // self via GUILD_MEMBER works with CHANGE_NICKNAME
    let _: Member = bob
        .patch(
            routes::GUILD_MEMBER,
            &[&gid, &bob_id],
            &UpdateMemberRequest {
                nickname: Patch::Clear,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // others need MANAGE_NICKNAMES + hierarchy
    missing(
        bob.patch::<Member, _>(
            routes::GUILD_MEMBER,
            &[&gid, &carol_id],
            &UpdateMemberRequest {
                nickname: Patch::Set("lol".into()),
                ..Default::default()
            },
        )
        .await,
    );
    let nick_mod = make_role(&alice, gid, "nick", Permissions::MANAGE_NICKNAMES).await;
    grant(&alice, gid, bob_id, nick_mod.id).await;
    let _: Member = bob
        .patch(
            routes::GUILD_MEMBER,
            &[&gid, &carol_id],
            &UpdateMemberRequest {
                nickname: Patch::Set("Caz".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    fails(
        bob.patch::<Member, _>(
            routes::GUILD_MEMBER,
            &[&gid, &alice_id],
            &UpdateMemberRequest {
                nickname: Patch::Set("owner".into()),
                ..Default::default()
            },
        )
        .await,
        403,
    );
    fails(
        alice
            .patch::<Member, _>(
                routes::GUILD_MEMBER,
                &[&gid, &carol_id],
                &UpdateMemberRequest {
                    nickname: Patch::Set("x".repeat(limits::NICKNAME_MAX + 1)),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    // revoking CHANGE_NICKNAME from @everyone applies immediately
    let _: Role = alice
        .patch(
            routes::GUILD_ROLE,
            &[&gid, &gid.everyone_role()],
            &UpdateRoleRequest {
                permissions: Some(Permissions::DEFAULT_EVERYONE - Permissions::CHANGE_NICKNAME),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    missing(
        carol
            .patch::<Member, _>(
                routes::GUILD_MEMBER_ME,
                &[&gid],
                &UpdateSelfMemberRequest {
                    nickname: Patch::Set("me".into()),
                    ..Default::default()
                },
            )
            .await,
    );
    // guild avatar via upload (bio/avatar don't need CHANGE_NICKNAME)
    let up = fake_upload(&srv, carol_id, UploadKind::Avatar).await;
    let m: Member = carol
        .patch(
            routes::GUILD_MEMBER_ME,
            &[&gid],
            &UpdateSelfMemberRequest {
                avatar: Patch::Set(up.to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(m.avatar.is_some());
    let banner_wrong_kind = fake_upload(&srv, carol_id, UploadKind::Avatar).await;
    fails(
        carol
            .patch::<Member, _>(
                routes::GUILD_MEMBER_ME,
                &[&gid],
                &UpdateSelfMemberRequest {
                    banner: Patch::Set(banner_wrong_kind.to_string()),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    let outsider = srv.user("outsider").await;
    fails(
        outsider
            .patch::<Member, _>(
                routes::GUILD_MEMBER_ME,
                &[&gid],
                &UpdateSelfMemberRequest::default(),
            )
            .await,
        404,
    );
}

#[tokio::test]
async fn timeouts_and_roles_via_patch() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let (alice_id, bob_id, carol_id) = (uid(&alice).await, uid(&bob).await, uid(&carol).await);
    let g = make_guild(&alice, "Timeouts").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;

    let until = chrono::Utc::now() + chrono::Duration::minutes(10);
    let timeout = UpdateMemberRequest {
        timeout_until: Patch::Set(until),
        reason: Some("spam".into()),
        ..Default::default()
    };
    missing(
        carol
            .patch::<Member, _>(routes::GUILD_MEMBER, &[&gid, &bob_id], &timeout)
            .await,
    );
    let m: Member = alice
        .patch(routes::GUILD_MEMBER, &[&gid, &bob_id], &timeout)
        .await
        .unwrap();
    assert!(m.timeout_until.is_some());
    // effective immediately: bob is read-only
    missing(
        bob.post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &CreateMessageRequest {
                content: "let me talk".into(),
                ..Default::default()
            },
        )
        .await,
    );
    let _: Vec<Message> = bob
        .get(routes::CHANNEL_MESSAGES, &[&general])
        .await
        .unwrap();
    // too long / in the past
    for t in [
        chrono::Utc::now() + chrono::Duration::days(29),
        chrono::Utc::now() - chrono::Duration::minutes(1),
    ] {
        fails(
            alice
                .patch::<Member, _>(
                    routes::GUILD_MEMBER,
                    &[&gid, &carol_id],
                    &UpdateMemberRequest {
                        timeout_until: Patch::Set(t),
                        ..Default::default()
                    },
                )
                .await,
            400,
        );
    }
    // moderators can't time out the owner or themselves
    let moderator = make_role(&alice, gid, "mod", Permissions::MODERATE_MEMBERS).await;
    grant(&alice, gid, carol_id, moderator.id).await;
    fails(
        carol
            .patch::<Member, _>(routes::GUILD_MEMBER, &[&gid, &alice_id], &timeout)
            .await,
        403,
    );
    fails(
        carol
            .patch::<Member, _>(routes::GUILD_MEMBER, &[&gid, &carol_id], &timeout)
            .await,
        400,
    );
    // clearing the timeout restores access immediately
    let _: Member = carol
        .patch(
            routes::GUILD_MEMBER,
            &[&gid, &bob_id],
            &UpdateMemberRequest {
                timeout_until: Patch::Clear,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    send(&bob, general, "free!").await;

    // roles via PATCH
    let r1 = make_role(&alice, gid, "r1", Permissions::empty()).await;
    let r2 = make_role(&alice, gid, "r2", Permissions::empty()).await;
    let mut bob_gw = bob.gateway().await;
    let m: Member = alice
        .patch(
            routes::GUILD_MEMBER,
            &[&gid, &bob_id],
            &UpdateMemberRequest {
                roles: Some(vec![r1.id, r2.id, gid.everyone_role()]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(m.roles.len(), 2);
    bob_gw
        .expect(|e| {
            matches!(e, Event::MemberUpdate(m) if m.user.id == bob_id && m.roles.len() == 2)
                .then_some(())
        })
        .await;
    let m: Member = alice
        .patch(
            routes::GUILD_MEMBER,
            &[&gid, &bob_id],
            &UpdateMemberRequest {
                roles: Some(vec![r2.id]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(m.roles, vec![r2.id]);
    fails(
        alice
            .patch::<Member, _>(
                routes::GUILD_MEMBER,
                &[&gid, &bob_id],
                &UpdateMemberRequest {
                    roles: Some(vec![RoleId::new()]),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    missing(
        bob.patch::<Member, _>(
            routes::GUILD_MEMBER,
            &[&gid, &carol_id],
            &UpdateMemberRequest {
                roles: Some(vec![]),
                ..Default::default()
            },
        )
        .await,
    );
    let log: Vec<AuditLogEntry> = alice.get(routes::GUILD_AUDIT_LOG, &[&gid]).await.unwrap();
    assert!(
        log.iter()
            .any(|e| e.action == AuditAction::MemberTimeout && e.reason.as_deref() == Some("spam"))
    );
    assert!(
        log.iter()
            .any(|e| e.action == AuditAction::MemberRoleUpdate)
    );
}

#[tokio::test]
async fn kick() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let (alice_id, bob_id, carol_id) = (uid(&alice).await, uid(&bob).await, uid(&carol).await);
    let g = make_guild(&alice, "Kicks").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut alice_gw = alice.gateway().await;
    let mut carol_gw = carol.gateway().await;

    missing(bob.delete(routes::GUILD_MEMBER, &[&gid, &carol_id]).await);
    let kicker = make_role(&alice, gid, "kicker", Permissions::KICK_MEMBERS).await;
    grant(&alice, gid, bob_id, kicker.id).await;
    fails(
        bob.delete(routes::GUILD_MEMBER, &[&gid, &alice_id]).await,
        403,
    );
    fails(
        bob.delete(routes::GUILD_MEMBER, &[&gid, &bob_id]).await,
        400,
    );
    fails(
        bob.delete(routes::GUILD_MEMBER, &[&gid, &UserId::new()])
            .await,
        404,
    );
    // equal rank can't kick each other
    grant(&alice, gid, carol_id, kicker.id).await;
    fails(
        bob.delete(routes::GUILD_MEMBER, &[&gid, &carol_id]).await,
        403,
    );
    alice
        .delete(routes::GUILD_MEMBER_ROLE, &[&gid, &carol_id, &kicker.id])
        .await
        .unwrap();

    bob.delete_body(
        routes::GUILD_MEMBER,
        &[&gid, &carol_id],
        &ReasonBody {
            reason: Some("rude".into()),
        },
    )
    .await
    .unwrap();
    carol_gw
        .expect(|e| {
            matches!(e, Event::GuildDelete { guild_id, .. } if *guild_id == gid).then_some(())
        })
        .await;
    alice_gw
        .expect(|e| {
            matches!(e, Event::MemberRemove { user_id, .. } if *user_id == carol_id).then_some(())
        })
        .await;
    fails(carol.get::<Guild>(routes::GUILD, &[&gid]).await, 404);
    let log: Vec<AuditLogEntry> = alice
        .get_q(
            routes::GUILD_AUDIT_LOG,
            &[&gid],
            &AuditLogQuery {
                action: Some(AuditAction::MemberKick),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].reason.as_deref(), Some("rude"));
    assert_eq!(log[0].target_id, Some(carol_id.to_string()));
    // carol can rejoin (kicks aren't bans)
    join(&alice, &g, &carol).await;
}

#[tokio::test]
async fn gateway_member_chunks() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let outsider = srv.user("outsider").await;
    let (alice_id, carol_id) = (uid(&alice).await, uid(&carol).await);
    let g = make_guild(&alice, "Chunks").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let _alice_gw = alice.gateway().await;
    let mut bob_gw = bob.gateway().await;

    bob_gw
        .send(&ClientMessage::Subscribe(Subscribe {
            guild_id: gid,
            channels: vec![],
            members: true,
        }))
        .await;
    let (members, presences) = bob_gw
        .expect(|e| match e {
            Event::MembersChunk {
                guild_id,
                members,
                presences,
            } if *guild_id == gid => Some((members.clone(), presences.clone())),
            _ => None,
        })
        .await;
    assert_eq!(members.len(), 3);
    assert!(presences.iter().any(|p| p.user_id == alice_id));
    assert!(
        !presences.iter().any(|p| p.user_id == carol_id),
        "carol is offline"
    );

    bob_gw
        .send(&ClientMessage::RequestMembers {
            guild_id: gid,
            user_ids: vec![carol_id],
        })
        .await;
    let members = bob_gw
        .expect(|e| match e {
            Event::MembersChunk { members, .. } => Some(members.clone()),
            _ => None,
        })
        .await;
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].user.id, carol_id);

    // non-members get nothing
    let mut out_gw = outsider.gateway().await;
    out_gw
        .send(&ClientMessage::Subscribe(Subscribe {
            guild_id: gid,
            channels: vec![],
            members: true,
        }))
        .await;
    out_gw
        .send(&ClientMessage::RequestMembers {
            guild_id: gid,
            user_ids: vec![carol_id],
        })
        .await;
    out_gw
        .expect_none(400, |e| matches!(e, Event::MembersChunk { .. }))
        .await;
}
