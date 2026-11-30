//! Onboarding: rules screening, role prompts, validation and completion.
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

fn doc(role: RoleId, featured: ChannelId) -> Onboarding {
    Onboarding {
        enabled: true,
        welcome_message: "Welcome **friend**".into(),
        rules: vec!["Be kind".into(), "No spam".into()],
        prompts: vec![
            OnboardingPrompt {
                id: 1,
                title: "What brings you here?".into(),
                single_select: true,
                required: true,
                options: vec![
                    OnboardingOption {
                        id: 10,
                        label: "Gaming".into(),
                        description: None,
                        emoji: Some(ReactionEmoji::Unicode {
                            value: "🎮".into()
                        }),
                        role_ids: vec![role],
                    },
                    OnboardingOption {
                        id: 11,
                        label: "Art".into(),
                        description: Some("drawing & painting".into()),
                        emoji: None,
                        role_ids: vec![],
                    },
                ],
            },
            OnboardingPrompt {
                id: 2,
                title: "Notifications".into(),
                single_select: false,
                required: false,
                options: vec![OnboardingOption {
                    id: 20,
                    label: "Announcements".into(),
                    description: None,
                    emoji: None,
                    role_ids: vec![],
                }],
            },
        ],
        featured_channels: vec![WelcomeChannel {
            channel_id: featured,
            description: "Say hi".into(),
            emoji: None,
        }],
    }
}

fn hello() -> CreateMessageRequest {
    CreateMessageRequest {
        content: "hello".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn screening_and_role_prompts() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Onboarded").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    let gamer = make_role(&srv, gid, 1, false).await;

    let ob: Onboarding = alice
        .put(routes::GUILD_ONBOARDING, &[&gid], &doc(gamer, general))
        .await
        .unwrap();
    assert!(ob.enabled);

    let joined = join(&alice, &g, &bob).await;
    assert!(joined.me.pending);
    let bob_id = uid(&bob).await;
    // pending members are read-only
    assert_eq!(
        status(
            bob.post::<Message, _>(routes::CHANNEL_MESSAGES, &[&general], &hello())
                .await
        ),
        403
    );
    let got: Onboarding = bob.get(routes::GUILD_ONBOARDING, &[&gid]).await.unwrap();
    assert_eq!(got.rules.len(), 2);
    assert_eq!(
        status(
            carol
                .get::<Onboarding>(routes::GUILD_ONBOARDING, &[&gid])
                .await
        ),
        404
    );

    let mut agw = alice.gateway().await;
    let attempt = |accepted, options: Vec<u32>| CompleteOnboardingRequest {
        accepted_rules: accepted,
        options,
    };
    for bad in [
        attempt(false, vec![10]),     // rules not accepted
        attempt(true, vec![]),        // required prompt
        attempt(true, vec![10, 11]),  // single select
        attempt(true, vec![10, 999]), // unknown option
    ] {
        assert_eq!(
            status(
                bob.post::<Member, _>(routes::GUILD_ONBOARDING_COMPLETE, &[&gid], &bad)
                    .await
            ),
            400,
            "{bad:?}"
        );
    }
    assert_eq!(
        status(
            carol
                .post::<Member, _>(
                    routes::GUILD_ONBOARDING_COMPLETE,
                    &[&gid],
                    &attempt(true, vec![10])
                )
                .await
        ),
        404
    );
    let m: Member = bob
        .post(
            routes::GUILD_ONBOARDING_COMPLETE,
            &[&gid],
            &attempt(true, vec![10, 20]),
        )
        .await
        .unwrap();
    assert!(!m.pending);
    assert!(m.roles.contains(&gamer));
    agw.expect(|e| match e {
        Event::MemberUpdate(m) if m.user.id == bob_id && !m.pending => Some(()),
        _ => None,
    })
    .await;
    bob.post::<Message, _>(routes::CHANNEL_MESSAGES, &[&general], &hello())
        .await
        .unwrap();
}

#[tokio::test]
async fn put_validation_and_permissions() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = guild(&alice, "Strict").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    join(&alice, &g, &bob).await;
    let bob_id = uid(&bob).await;
    let mut bgw = bob.gateway().await;

    let low = make_role(&srv, gid, 1, false).await;
    // bob without MANAGE_GUILD
    assert_eq!(
        status(
            bob.put::<Onboarding, _>(routes::GUILD_ONBOARDING, &[&gid], &doc(low, general))
                .await
        ),
        403
    );
    // bob gets MANAGE_GUILD via a role at position 3
    grant_role(&srv, gid, bob_id, Permissions::MANAGE_GUILD, 3).await;
    let high = make_role(&srv, gid, 5, false).await;
    let managed = make_role(&srv, gid, 1, true).await;
    let bad_roles = [
        (high, "above actor"),
        (managed, "managed"),
        (gid.everyone_role(), "@everyone"),
        (RoleId::new(), "unknown"),
    ];
    for (role, why) in bad_roles {
        assert_eq!(
            status(
                bob.put::<Onboarding, _>(routes::GUILD_ONBOARDING, &[&gid], &doc(role, general))
                    .await
            ),
            400,
            "{why}"
        );
    }
    let mut dup = doc(low, general);
    dup.prompts[1].options[0].id = 10;
    assert_eq!(
        status(
            bob.put::<Onboarding, _>(routes::GUILD_ONBOARDING, &[&gid], &dup)
                .await
        ),
        400
    );
    let foreign = doc(low, ChannelId::new());
    assert_eq!(
        status(
            bob.put::<Onboarding, _>(routes::GUILD_ONBOARDING, &[&gid], &foreign)
                .await
        ),
        400
    );
    // the owner can grant any non-managed role
    alice
        .put::<Onboarding, _>(routes::GUILD_ONBOARDING, &[&gid], &doc(high, general))
        .await
        .unwrap();
    bgw.expect(|e| {
        matches!(e, Event::GuildOnboardingUpdate { guild_id, .. } if *guild_id == gid).then_some(())
    })
    .await;
    // bob can save a document using roles below him
    bob.put::<Onboarding, _>(routes::GUILD_ONBOARDING, &[&gid], &doc(low, general))
        .await
        .unwrap();
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE guild_id = $1 AND action = 'onboarding_update'",
    )
    .bind(gid.0)
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    assert_eq!(audits, 2);
}
