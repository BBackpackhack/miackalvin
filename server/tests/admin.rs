//! Instance administration.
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

#[tokio::test]
async fn every_admin_route_requires_admin() {
    let srv = TestServer::start().await;
    let _root = srv.user("root").await;
    let bob = srv.user("bob").await;
    let anon = srv.client();
    let id = UserId::new();
    let gid = GuildId::new();
    let empty = serde_json::json!({});
    for c in [&bob, &anon] {
        let expect = if c.token.is_some() { 403 } else { 401 };
        let checks: Vec<(&str, Res<serde_json::Value>)> = vec![
            ("stats", c.get(routes::ADMIN_STATS, &[]).await),
            ("users", c.get(routes::ADMIN_USERS, &[]).await),
            (
                "patch user",
                c.patch(routes::ADMIN_USER, &[&id], &empty).await,
            ),
            ("guilds", c.get(routes::ADMIN_GUILDS, &[]).await),
            ("instance", c.get(routes::ADMIN_INSTANCE, &[]).await),
            (
                "patch instance",
                c.patch(routes::ADMIN_INSTANCE, &[], &empty).await,
            ),
            ("invites", c.get(routes::ADMIN_INVITES, &[]).await),
            (
                "create invite",
                c.post(routes::ADMIN_INVITES, &[], &empty).await,
            ),
            ("reports", c.get(routes::ADMIN_REPORTS, &[]).await),
            (
                "notice",
                c.post(
                    routes::ADMIN_NOTICE,
                    &[],
                    &NoticeRequest {
                        message: "x".into(),
                    },
                )
                .await,
            ),
            (
                "effect",
                c.post(
                    routes::ADMIN_EFFECTS,
                    &[],
                    &CreateEffectRequest {
                        name: "x".into(),
                        description: String::new(),
                        renderer: EffectRenderer::Gradient {
                            colors: vec![Color(1), Color(2)],
                            speed: 1.0,
                            angle: 0.0,
                        },
                        pack: String::new(),
                    },
                )
                .await,
            ),
            (
                "decoration",
                c.post(
                    routes::ADMIN_DECORATIONS,
                    &[],
                    &CreateDecorationRequest {
                        name: "x".into(),
                        upload_id: AttachmentId::new(),
                        pack: String::new(),
                    },
                )
                .await,
            ),
            (
                "sound",
                c.post(
                    routes::ADMIN_SOUNDS,
                    &[],
                    &CreateSoundRequest {
                        name: "x".into(),
                        upload_id: AttachmentId::new(),
                        emoji: None,
                        volume: 1.0,
                    },
                )
                .await,
            ),
        ];
        for (name, r) in checks {
            assert_eq!(status(r), expect, "{name}");
        }
        for (name, r) in [
            ("delete user", c.delete(routes::ADMIN_USER, &[&id]).await),
            ("delete guild", c.delete(routes::ADMIN_GUILD, &[&gid]).await),
            (
                "delete invite",
                c.delete(routes::ADMIN_INVITE, &[&"abc"]).await,
            ),
            (
                "delete effect",
                c.delete(routes::ADMIN_EFFECT, &[&EffectId::new()]).await,
            ),
            (
                "delete decoration",
                c.delete(routes::ADMIN_DECORATION, &[&DecorationId::new()])
                    .await,
            ),
        ] {
            assert_eq!(status(r), expect, "{name}");
        }
    }
}

#[tokio::test]
async fn user_management() {
    let srv = TestServer::start().await;
    let root = srv.user("root").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let (root_id, bob_id, carol_id) = (uid(&root).await, uid(&bob).await, uid(&carol).await);
    let g = guild(&bob, "Bob's Place").await;
    join(&bob, &g, &carol).await;

    let st: InstanceStats = root.get(routes::ADMIN_STATS, &[]).await.unwrap();
    assert_eq!((st.users, st.guilds), (3, 1));
    let all: Vec<AdminUser> = root.get(routes::ADMIN_USERS, &[]).await.unwrap();
    assert_eq!(all.len(), 3);
    let found: Vec<AdminUser> = root
        .get_q(
            routes::ADMIN_USERS,
            &[],
            &AdminUserQuery {
                q: Some("CAR".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].guild_count, 1);
    let none: Vec<AdminUser> = root
        .get_q(
            routes::ADMIN_USERS,
            &[],
            &AdminUserQuery {
                q: Some("_".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(none.is_empty(), "LIKE wildcards are escaped");

    // self-protection
    assert_eq!(
        status(
            root.patch::<AdminUser, _>(
                routes::ADMIN_USER,
                &[&root_id],
                &AdminUpdateUser {
                    instance_admin: Some(false),
                    ..Default::default()
                }
            )
            .await
        ),
        400
    );
    assert_eq!(
        status(
            root.patch::<AdminUser, _>(
                routes::ADMIN_USER,
                &[&root_id],
                &AdminUpdateUser {
                    disabled: Some(true),
                    ..Default::default()
                }
            )
            .await
        ),
        400
    );
    assert_eq!(
        status(root.delete(routes::ADMIN_USER, &[&root_id]).await),
        400
    );

    // disable → sessions revoked; enable → can log in again
    let u: AdminUser = root
        .patch(
            routes::ADMIN_USER,
            &[&carol_id],
            &AdminUpdateUser {
                disabled: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(u.disabled && u.user.flags.contains(UserFlags::DISABLED));
    assert_eq!(status(carol.get::<CurrentUser>(routes::ME, &[]).await), 401);
    root.patch::<AdminUser, _>(
        routes::ADMIN_USER,
        &[&carol_id],
        &AdminUpdateUser {
            disabled: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let r: LoginResponse = srv
        .client()
        .post(
            routes::AUTH_LOGIN,
            &[],
            &LoginRequest {
                username: "carol".into(),
                password: "correct horse battery".into(),
                device_name: String::new(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(r, LoginResponse::Success(_)));

    // approval queue
    sqlx::query("UPDATE users SET approved = FALSE WHERE id = $1")
        .bind(carol_id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let pending: Vec<AdminUser> = root
        .get_q(
            routes::ADMIN_USERS,
            &[],
            &AdminUserQuery {
                pending_only: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        pending.iter().map(|u| u.user.id).collect::<Vec<_>>(),
        vec![carol_id]
    );
    root.patch::<AdminUser, _>(
        routes::ADMIN_USER,
        &[&carol_id],
        &AdminUpdateUser {
            approved: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // grant admin
    let u: AdminUser = root
        .patch(
            routes::ADMIN_USER,
            &[&bob_id],
            &AdminUpdateUser {
                instance_admin: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(u.user.flags.contains(UserFlags::INSTANCE_ADMIN));
    bob.get::<InstanceStats>(routes::ADMIN_STATS, &[])
        .await
        .unwrap();
    root.patch::<AdminUser, _>(
        routes::ADMIN_USER,
        &[&bob_id],
        &AdminUpdateUser {
            instance_admin: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        status(bob.get::<InstanceStats>(routes::ADMIN_STATS, &[]).await),
        403
    );

    // deletion: guild owners refused; others anonymised
    assert_eq!(
        status(root.delete(routes::ADMIN_USER, &[&bob_id]).await),
        409
    );
    let carol = {
        let r: LoginResponse = srv
            .client()
            .post(
                routes::AUTH_LOGIN,
                &[],
                &LoginRequest {
                    username: "carol".into(),
                    password: "correct horse battery".into(),
                    device_name: String::new(),
                },
            )
            .await
            .unwrap();
        let LoginResponse::Success(s) = r else {
            panic!()
        };
        let mut c = srv.client();
        c.token = Some(s.token);
        c
    };
    root.delete(routes::ADMIN_USER, &[&carol_id]).await.unwrap();
    assert_eq!(status(carol.get::<CurrentUser>(routes::ME, &[]).await), 401);
    let gone: AdminUser = root
        .get_q::<Vec<AdminUser>, _>(
            routes::ADMIN_USERS,
            &[],
            &AdminUserQuery {
                q: Some("deleted_user".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(gone.user.id, carol_id);
    assert!(gone.disabled && gone.guild_count == 0 && gone.email.is_none());
    assert_eq!(
        status(root.delete(routes::ADMIN_USER, &[&UserId::new()]).await),
        404
    );
}

#[tokio::test]
async fn guilds_instance_invites_reports_notice() {
    let srv = TestServer::start().await;
    let root = srv.user("root").await;
    let bob = srv.user("bob").await;
    let g = guild(&bob, "Doomed").await;
    let mut bgw = bob.gateway().await;

    let gs: Vec<GuildPreview> = root.get(routes::ADMIN_GUILDS, &[]).await.unwrap();
    assert_eq!(gs.len(), 1);
    root.delete(routes::ADMIN_GUILD, &[&g.guild.id])
        .await
        .unwrap();
    bgw.expect(|e| {
        matches!(e, Event::GuildDelete { guild_id, .. } if *guild_id == g.guild.id).then_some(())
    })
    .await;
    assert_eq!(
        status(bob.get::<Guild>(routes::GUILD, &[&g.guild.id]).await),
        404
    );
    assert_eq!(
        status(root.delete(routes::ADMIN_GUILD, &[&g.guild.id]).await),
        404
    );

    // instance settings
    let info: InstanceInfo = root
        .patch(
            routes::ADMIN_INSTANCE,
            &[],
            &AdminUpdateInstance {
                name: Some("My Chat".into()),
                description: Some("cozy".into()),
                registration: Some(RegistrationMode::InviteOnly),
                max_upload_bytes: Some(20 * 1024 * 1024),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (info.name.as_str(), info.registration, info.max_upload_bytes),
        ("My Chat", RegistrationMode::InviteOnly, 20 * 1024 * 1024)
    );
    assert_eq!(
        status(
            root.patch::<InstanceInfo, _>(
                routes::ADMIN_INSTANCE,
                &[],
                &AdminUpdateInstance {
                    max_upload_bytes: Some(10),
                    ..Default::default()
                }
            )
            .await
        ),
        400
    );
    assert_eq!(
        root.get::<InstanceInfo>(routes::ADMIN_INSTANCE, &[])
            .await
            .unwrap()
            .name,
        "My Chat"
    );

    // instance invites gate registration
    let reg = |code: Option<String>| RegisterRequest {
        username: "newbie".into(),
        password: "correct horse battery".into(),
        email: None,
        display_name: None,
        invite_code: code,
        device_name: String::new(),
    };
    assert_eq!(
        status(
            srv.client()
                .post::<AuthResponse, _>(routes::AUTH_REGISTER, &[], &reg(None))
                .await
        ),
        400
    );
    let inv: InstanceInvite = root
        .post(
            routes::ADMIN_INVITES,
            &[],
            &CreateInviteRequest {
                max_age_secs: None,
                max_uses: Some(1),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        root.get::<Vec<InstanceInvite>>(routes::ADMIN_INVITES, &[])
            .await
            .unwrap()
            .len(),
        1
    );
    srv.client()
        .post::<AuthResponse, _>(routes::AUTH_REGISTER, &[], &reg(Some(inv.code.clone())))
        .await
        .unwrap();
    root.delete(routes::ADMIN_INVITE, &[&inv.code])
        .await
        .unwrap();
    assert_eq!(
        status(root.delete(routes::ADMIN_INVITE, &[&inv.code]).await),
        404
    );

    // reports (all of them)
    let bob_id = uid(&bob).await;
    let g2 = guild(&bob, "Second").await;
    let root_id = uid(&root).await;
    join(&bob, &g2, &root).await;
    bob.post::<Report, _>(
        routes::REPORTS,
        &[],
        &CreateReportRequest {
            target: ReportTarget::User { user_id: root_id },
            reason: "testing".into(),
        },
    )
    .await
    .unwrap();
    let reps: Vec<Report> = root.get(routes::ADMIN_REPORTS, &[]).await.unwrap();
    assert_eq!(reps.len(), 1);
    assert_eq!(reps[0].reporter_id, bob_id);

    // notice reaches everyone online
    root.post::<(), _>(
        routes::ADMIN_NOTICE,
        &[],
        &NoticeRequest {
            message: "Maintenance at 10pm".into(),
        },
    )
    .await
    .unwrap();
    let msg = bgw
        .expect(|e| match e {
            Event::Notice { message } => Some(message.clone()),
            _ => None,
        })
        .await;
    assert_eq!(msg, "Maintenance at 10pm");
    assert_eq!(
        status(
            root.post::<(), _>(
                routes::ADMIN_NOTICE,
                &[],
                &NoticeRequest {
                    message: " ".into()
                }
            )
            .await
        ),
        400
    );
}

#[tokio::test]
async fn cosmetics_and_default_sounds() {
    let srv = TestServer::start().await;
    let root = srv.user("root").await;
    let bob = srv.user("bob").await;
    let catalog: CosmeticsCatalog = bob.get(routes::COSMETICS, &[]).await.unwrap();
    assert!(catalog.effects.len() >= 6, "built-in effects are seeded");
    for e in &catalog.effects {
        let mut v = miackalvin_server::error::Validator::new();
        miackalvin_server::api::admin::validate_renderer(&e.renderer, &mut v);
        assert!(v.finish().is_ok(), "seeded effect {} is valid", e.name);
    }

    let particles =
        |motion: &str, colors: usize, rate: f32, sprite: Option<Asset>| CreateEffectRequest {
            name: "Snow".into(),
            description: "flakes".into(),
            renderer: EffectRenderer::Particles {
                sprite,
                colors: (0..colors).map(|i| Color(0x112233 + i as u32)).collect(),
                rate,
                motion: motion.into(),
                size: 1.0,
                shape: "snowflake".into(),
                glow: true,
                spin: 1.0,
            },
            pack: "Winter".into(),
        };
    for bad in [
        particles("spiral", 3, 10.0, None),
        particles("fall", 17, 10.0, None),
        particles("fall", 0, 10.0, None),
        particles("fall", 3, 500.0, None),
        particles("fall", 3, f32::NAN, None),
        particles(
            "fall",
            3,
            10.0,
            Some(Asset {
                key: "avatar/nope.png".into(),
                animated: false,
            }),
        ),
    ] {
        assert_eq!(
            status(
                root.post::<ProfileEffect, _>(routes::ADMIN_EFFECTS, &[], &bad)
                    .await
            ),
            400
        );
    }
    let sprite = upload_png(&root, UploadKind::Cosmetic).await;
    let fx: ProfileEffect = root
        .post(
            routes::ADMIN_EFFECTS,
            &[],
            &particles(
                "fall",
                3,
                12.0,
                Some(Asset {
                    key: sprite.key.clone(),
                    animated: false,
                }),
            ),
        )
        .await
        .unwrap();
    // bob equips it, then it's deleted and unequipped
    bob.patch::<CurrentUser, _>(
        routes::ME,
        &[],
        &UpdateProfileRequest {
            profile_effect: Patch::Set(fx.id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    root.delete(routes::ADMIN_EFFECT, &[&fx.id]).await.unwrap();
    let me: CurrentUser = bob.get(routes::ME, &[]).await.unwrap();
    assert!(me.profile.profile_effect.is_none());
    assert_eq!(
        status(root.delete(routes::ADMIN_EFFECT, &[&fx.id]).await),
        404
    );

    let ring = root
        .upload(
            UploadKind::Cosmetic,
            "ring.gif",
            "image/gif",
            gif(3, 64, 64),
        )
        .await
        .unwrap();
    let deco: AvatarDecoration = root
        .post(
            routes::ADMIN_DECORATIONS,
            &[],
            &CreateDecorationRequest {
                name: "Sparkle ring".into(),
                upload_id: ring.upload_id,
                pack: "Basics".into(),
            },
        )
        .await
        .unwrap();
    assert!(deco.image.animated);
    let catalog: CosmeticsCatalog = bob.get(routes::COSMETICS, &[]).await.unwrap();
    assert!(catalog.decorations.iter().any(|d| d.id == deco.id));
    root.delete(routes::ADMIN_DECORATION, &[&deco.id])
        .await
        .unwrap();

    let up = upload_sound(&root).await;
    let s: Sound = root
        .post(
            routes::ADMIN_SOUNDS,
            &[],
            &CreateSoundRequest {
                name: "Ding".into(),
                upload_id: up.upload_id,
                emoji: None,
                volume: 0.7,
            },
        )
        .await
        .unwrap();
    assert!(s.guild_id.is_none());
    let defaults: Vec<Sound> = bob.get(routes::DEFAULT_SOUNDS, &[]).await.unwrap();
    assert_eq!(
        defaults.iter().map(|d| d.id).collect::<Vec<_>>(),
        vec![s.id]
    );
}
