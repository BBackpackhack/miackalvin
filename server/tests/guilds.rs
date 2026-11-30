//! Guild settings, deletion, channel management, preview and leaving.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::OverwriteTarget;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[tokio::test]
async fn update_guild_settings() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = make_guild(&alice, "Rustaceans").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let mut bob_gw = bob.gateway().await;

    // non-member: 404, member without MANAGE_GUILD: 403
    let patch = UpdateGuildRequest {
        name: Some("Renamed".into()),
        ..Default::default()
    };
    fails(
        carol
            .patch::<Guild, _>(routes::GUILD, &[&gid], &patch)
            .await,
        404,
    );
    missing(bob.patch::<Guild, _>(routes::GUILD, &[&gid], &patch).await);

    let updated: Guild = alice
        .patch(
            routes::GUILD,
            &[&gid],
            &UpdateGuildRequest {
                name: Some("Renamed".into()),
                description: Patch::Set("A place for crabs".into()),
                afk_timeout_secs: Some(600),
                verification_level: Some(VerificationLevel::Low),
                discoverable: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.name, "Renamed");
    assert_eq!(updated.description.as_deref(), Some("A place for crabs"));
    assert_eq!(updated.afk_timeout_secs, 600);
    assert_eq!(updated.verification_level, VerificationLevel::Low);
    bob_gw
        .expect(|e| matches!(e, Event::GuildUpdate(g) if g.name == "Renamed").then_some(()))
        .await;

    // validation
    let bad = fails(
        alice
            .patch::<Guild, _>(
                routes::GUILD,
                &[&gid],
                &UpdateGuildRequest {
                    name: Some("x".into()),
                    afk_timeout_secs: Some(5),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    assert!(bad.body.fields.contains_key("name"));
    assert!(bad.body.fields.contains_key("afk_timeout_secs"));

    // channel references must be suitable channels of this guild
    let voice = g
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .unwrap()
        .id;
    let general = chan(&g, "general");
    fails(
        alice
            .patch::<Guild, _>(
                routes::GUILD,
                &[&gid],
                &UpdateGuildRequest {
                    system_channel_id: Patch::Set(voice),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    let other = make_guild(&carol, "Other").await;
    fails(
        alice
            .patch::<Guild, _>(
                routes::GUILD,
                &[&gid],
                &UpdateGuildRequest {
                    rules_channel_id: Patch::Set(chan(&other, "general")),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    let ok: Guild = alice
        .patch(
            routes::GUILD,
            &[&gid],
            &UpdateGuildRequest {
                afk_channel_id: Patch::Set(voice),
                rules_channel_id: Patch::Set(general),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(ok.afk_channel_id, Some(voice));
    assert_eq!(ok.rules_channel_id, Some(general));

    // theme validation
    let theme = miackalvin_proto::theme::Theme {
        format: 1,
        name: "Evil".into(),
        author: String::new(),
        base: Default::default(),
        tokens: [("accent".to_string(), "url(http://x)".to_string())].into(),
        background_key: None,
    };
    fails(
        alice
            .patch::<Guild, _>(
                routes::GUILD,
                &[&gid],
                &UpdateGuildRequest {
                    theme: Patch::Set(theme.clone()),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    let mut good_theme = theme;
    good_theme.tokens = [("accent".to_string(), "#ff8800".to_string())].into();
    let themed: Guild = alice
        .patch(
            routes::GUILD,
            &[&gid],
            &UpdateGuildRequest {
                theme: Patch::Set(good_theme),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(themed.theme.is_some());

    // vanity codes: validated, unique, usable as invites
    fails(
        alice
            .patch::<Guild, _>(
                routes::GUILD,
                &[&gid],
                &UpdateGuildRequest {
                    vanity_code: Patch::Set("Bad Code".into()),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    let v: Guild = alice
        .patch(
            routes::GUILD,
            &[&gid],
            &UpdateGuildRequest {
                vanity_code: Patch::Set("crabs".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(v.vanity_code.as_deref(), Some("crabs"));
    let inv: Invite = srv.client().get(routes::INVITE, &[&"crabs"]).await.unwrap();
    assert_eq!(inv.guild.id, gid);
    let taken = fails(
        carol
            .patch::<Guild, _>(
                routes::GUILD,
                &[&other.guild.id],
                &UpdateGuildRequest {
                    vanity_code: Patch::Set("crabs".into()),
                    ..Default::default()
                },
            )
            .await,
        409,
    );
    assert_eq!(taken.body.code, ErrorCode::Conflict);

    // audit log records the update
    let log: Vec<AuditLogEntry> = alice
        .get_q(
            routes::GUILD_AUDIT_LOG,
            &[&gid],
            &AuditLogQuery {
                action: Some(AuditAction::GuildUpdate),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(log.len() >= 4);
    assert!(log.iter().any(|e| e.changes.get("name").is_some()));
}

#[tokio::test]
async fn guild_images() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let me = uid(&alice).await;
    let g = make_guild(&alice, "Pics").await;
    let gid = g.guild.id;
    let icon = fake_upload(&srv, me, UploadKind::GuildIcon).await;
    let wrong = fake_upload(&srv, me, UploadKind::Avatar).await;
    fails(
        alice
            .patch::<Guild, _>(
                routes::GUILD,
                &[&gid],
                &UpdateGuildRequest {
                    icon: Patch::Set(wrong.to_string()),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    let updated: Guild = alice
        .patch(
            routes::GUILD,
            &[&gid],
            &UpdateGuildRequest {
                icon: Patch::Set(icon.to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(
        updated
            .icon
            .unwrap()
            .key
            .contains(&icon.0.simple().to_string())
    );
    // an upload can only be claimed once
    fails(
        alice
            .patch::<Guild, _>(
                routes::GUILD,
                &[&gid],
                &UpdateGuildRequest {
                    banner: Patch::Set(icon.to_string()),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    let cleared: Guild = alice
        .patch(
            routes::GUILD,
            &[&gid],
            &UpdateGuildRequest {
                icon: Patch::Clear,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(cleared.icon.is_none());
}

#[tokio::test]
async fn ownership_transfer() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Kingdom").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let admin = make_role(&alice, gid, "admin", Permissions::MANAGE_GUILD).await;
    grant(&alice, gid, bob_id, admin.id).await;

    // MANAGE_GUILD isn't enough to transfer ownership
    fails(
        bob.patch::<Guild, _>(
            routes::GUILD,
            &[&gid],
            &UpdateGuildRequest {
                owner_id: Some(bob_id),
                ..Default::default()
            },
        )
        .await,
        403,
    );
    // the owner can't leave
    fails(alice.delete(routes::ME_GUILD, &[&gid]).await, 403);
    // the new owner must be a member
    let carol = srv.user("carol").await;
    let carol_id = uid(&carol).await;
    fails(
        alice
            .patch::<Guild, _>(
                routes::GUILD,
                &[&gid],
                &UpdateGuildRequest {
                    owner_id: Some(carol_id),
                    ..Default::default()
                },
            )
            .await,
        400,
    );
    let mut bob_gw = bob.gateway().await;
    let moved: Guild = alice
        .patch(
            routes::GUILD,
            &[&gid],
            &UpdateGuildRequest {
                owner_id: Some(bob_id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(moved.owner_id, bob_id);
    bob_gw
        .expect(|e| matches!(e, Event::GuildUpdate(g) if g.owner_id == bob_id).then_some(()))
        .await;
    // permissions follow immediately: alice lost owner powers, bob gained them
    missing(
        alice
            .patch::<Guild, _>(
                routes::GUILD,
                &[&gid],
                &UpdateGuildRequest {
                    name: Some("Mine".into()),
                    ..Default::default()
                },
            )
            .await,
    );
    let _: Role = bob
        .post(
            routes::GUILD_ROLES,
            &[&gid],
            &CreateRoleRequest {
                name: "new".into(),
                permissions: Some(Permissions::BAN_MEMBERS),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // the former owner may now leave; the new one can't
    alice.delete(routes::ME_GUILD, &[&gid]).await.unwrap();
    fails(bob.delete(routes::ME_GUILD, &[&gid]).await, 403);
}

#[tokio::test]
async fn delete_guild() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = make_guild(&alice, "Doomed").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let mut bob_gw = bob.gateway().await;
    fails(carol.delete(routes::GUILD, &[&gid]).await, 404);
    fails(bob.delete(routes::GUILD, &[&gid]).await, 403);
    alice.delete(routes::GUILD, &[&gid]).await.unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::GuildDelete { guild_id, unavailable: false } if *guild_id == gid)
                .then_some(())
        })
        .await;
    fails(bob.get::<Guild>(routes::GUILD, &[&gid]).await, 404);
    fails(alice.get::<Guild>(routes::GUILD, &[&gid]).await, 404);
    fails(
        alice
            .get::<Vec<Message>>(routes::CHANNEL_MESSAGES, &[&chan(&g, "general")])
            .await,
        404,
    );
}

#[tokio::test]
async fn guild_channels() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = make_guild(&alice, "Channels").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let mut bob_gw = bob.gateway().await;
    let mut alice_gw = alice.gateway().await;

    // authorization
    let req = channel_req("Off Topic", ChannelKind::Text);
    fails(
        carol
            .post::<Channel, _>(routes::GUILD_CHANNELS, &[&gid], &req)
            .await,
        404,
    );
    missing(
        bob.post::<Channel, _>(routes::GUILD_CHANNELS, &[&gid], &req)
            .await,
    );
    fails(
        carol
            .get::<Vec<Channel>>(routes::GUILD_CHANNELS, &[&gid])
            .await,
        404,
    );

    // names of text-like channels are normalised; voice names aren't
    let ch = make_channel(&alice, gid, &req).await;
    assert_eq!(ch.name, "off-topic");
    bob_gw
        .expect(|e| matches!(e, Event::ChannelCreate(c) if c.id == ch.id).then_some(()))
        .await;
    let vc = make_channel(&alice, gid, &channel_req("Chill Zone", ChannelKind::Voice)).await;
    assert_eq!(vc.name, "Chill Zone");
    assert!(vc.bitrate.is_some());

    // categories, parents and forums
    let cat = make_channel(&alice, gid, &channel_req("Stuff", ChannelKind::Category)).await;
    let mut child = channel_req("child", ChannelKind::Text);
    child.parent_id = Some(cat.id);
    let child = make_channel(&alice, gid, &child).await;
    assert_eq!(child.parent_id, Some(cat.id));
    let mut bad_parent = channel_req("x", ChannelKind::Text);
    bad_parent.parent_id = Some(ch.id);
    fails(
        alice
            .post::<Channel, _>(routes::GUILD_CHANNELS, &[&gid], &bad_parent)
            .await,
        400,
    );
    let mut forum = channel_req("Help", ChannelKind::Forum);
    forum.available_tags = vec![NewForumTag {
        id: None,
        name: "question".into(),
        emoji: None,
        moderated: false,
    }];
    let forum = make_channel(&alice, gid, &forum).await;
    assert_eq!(forum.available_tags.len(), 1);
    let mut bad = channel_req("x", ChannelKind::Category);
    bad.e2ee = true;
    fails(
        alice
            .post::<Channel, _>(routes::GUILD_CHANNELS, &[&gid], &bad)
            .await,
        400,
    );
    let mut dm = channel_req("x", ChannelKind::Dm);
    dm.topic = Some("t".into());
    fails(
        alice
            .post::<Channel, _>(routes::GUILD_CHANNELS, &[&gid], &dm)
            .await,
        400,
    );
    let mut e2ee = channel_req("vault", ChannelKind::Text);
    e2ee.e2ee = true;
    assert!(make_channel(&alice, gid, &e2ee).await.e2ee);

    // private channel via creation overwrites: bob neither sees nor hears of it
    let mut private = channel_req("staff", ChannelKind::Text);
    private.overwrites = vec![miackalvin_proto::permissions::PermissionOverwrite {
        target: OverwriteTarget::Role(gid.everyone_role()),
        allow: Permissions::empty(),
        deny: Permissions::VIEW_CHANNEL,
    }];
    let staff = make_channel(&alice, gid, &private).await;
    alice_gw
        .expect(|e| matches!(e, Event::ChannelCreate(c) if c.id == staff.id).then_some(()))
        .await;
    bob_gw
        .expect_none(
            300,
            |e| matches!(e, Event::ChannelCreate(c) if c.id == staff.id),
        )
        .await;
    let listed: Vec<Channel> = bob.get(routes::GUILD_CHANNELS, &[&gid]).await.unwrap();
    assert!(listed.iter().any(|c| c.id == ch.id));
    assert!(!listed.iter().any(|c| c.id == staff.id));
    let all: Vec<Channel> = alice.get(routes::GUILD_CHANNELS, &[&gid]).await.unwrap();
    assert!(all.iter().any(|c| c.id == staff.id));

    // a mod with MANAGE_CHANNELS but not MANAGE_ROLES can't set overwrites
    let bob_id = uid(&bob).await;
    let r = make_role(&alice, gid, "builder", Permissions::MANAGE_CHANNELS).await;
    grant(&alice, gid, bob_id, r.id).await;
    let _ = make_channel(&bob, gid, &channel_req("bobs", ChannelKind::Text)).await;
    missing(
        bob.post::<Channel, _>(routes::GUILD_CHANNELS, &[&gid], &private)
            .await,
    );

    // reorder (positions + parent)
    let no_updates: Vec<PositionUpdate<ChannelId>> = vec![];
    fails(
        carol
            .patch::<(), _>(routes::GUILD_CHANNELS, &[&gid], &no_updates)
            .await,
        404,
    );
    alice
        .patch::<(), _>(
            routes::GUILD_CHANNELS,
            &[&gid],
            &vec![
                PositionUpdate {
                    id: ch.id,
                    position: 0,
                    parent_id: Patch::Set(cat.id),
                },
                PositionUpdate {
                    id: child.id,
                    position: 5,
                    parent_id: Patch::Clear,
                },
            ],
        )
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ChannelUpdate(c) if c.id == ch.id && c.parent_id == Some(cat.id))
                .then_some(())
        })
        .await;
    let after: Vec<Channel> = alice.get(routes::GUILD_CHANNELS, &[&gid]).await.unwrap();
    let c2 = after.iter().find(|c| c.id == child.id).unwrap();
    assert_eq!((c2.position, c2.parent_id), (5, None));
    fails(
        alice
            .patch::<(), _>(
                routes::GUILD_CHANNELS,
                &[&gid],
                &vec![PositionUpdate {
                    id: cat.id,
                    position: 1,
                    parent_id: Patch::Set(cat.id),
                }],
            )
            .await,
        400,
    );
}

#[tokio::test]
async fn preview_and_leave() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = make_guild(&alice, "Club").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;

    let p: GuildPreview = bob.get(routes::GUILD_PREVIEW, &[&gid]).await.unwrap();
    assert_eq!(p.member_count, 2);
    fails(
        carol
            .get::<GuildPreview>(routes::GUILD_PREVIEW, &[&gid])
            .await,
        404,
    );
    let _: Guild = alice
        .patch(
            routes::GUILD,
            &[&gid],
            &UpdateGuildRequest {
                discoverable: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let p: GuildPreview = carol.get(routes::GUILD_PREVIEW, &[&gid]).await.unwrap();
    assert_eq!(p.name, "Club");

    let bob_id = uid(&bob).await;
    let mut alice_gw = alice.gateway().await;
    let mut bob_gw = bob.gateway().await;
    fails(carol.delete(routes::ME_GUILD, &[&gid]).await, 404);
    bob.delete(routes::ME_GUILD, &[&gid]).await.unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::MemberRemove { user_id, .. } if *user_id == bob_id).then_some(())
        })
        .await;
    bob_gw
        .expect(|e| {
            matches!(e, Event::GuildDelete { guild_id, .. } if *guild_id == gid).then_some(())
        })
        .await;
    fails(bob.get::<Guild>(routes::GUILD, &[&gid]).await, 404);
    // bob no longer receives guild traffic
    send(&alice, chan(&g, "general"), "anyone there?").await;
    bob_gw
        .expect_none(300, |e| matches!(e, Event::MessageCreate(_)))
        .await;
}
