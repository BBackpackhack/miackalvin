//! Security regression: onboarding role prompts must not let a non-admin
//! configurer grant roles carrying permissions they do not hold (privilege
//! escalation — a MANAGE_GUILD moderator wiring an ADMINISTRATOR role into a
//! self-service prompt). See docs/security/pentest-2026-12.md (MK-01).
#![allow(clippy::unwrap_used)]

mod common;
mod features_common;

use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{grant_role, join, uid};
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

async fn insert_role(srv: &TestServer, g: GuildId, perms: Permissions, position: i32) -> RoleId {
    let id = RoleId::new();
    sqlx::query(
        "INSERT INTO roles (id, guild_id, name, position, permissions) VALUES ($1,$2,'elevated',$3,$4)",
    )
    .bind(id.0)
    .bind(g.0)
    .bind(position)
    .bind(perms.bits() as i64)
    .execute(&srv.state.db)
    .await
    .unwrap();
    srv.state.perms.invalidate_guild(g);
    id
}

fn prompt_granting(role: RoleId) -> Onboarding {
    Onboarding {
        enabled: true,
        welcome_message: "hi".into(),
        rules: vec![],
        prompts: vec![OnboardingPrompt {
            id: 1,
            title: "pick".into(),
            single_select: false,
            required: false,
            options: vec![OnboardingOption {
                id: 10,
                label: "become admin".into(),
                description: None,
                emoji: None,
                role_ids: vec![role],
            }],
        }],
        featured_channels: vec![],
    }
}

#[tokio::test]
async fn manage_guild_mod_cannot_grant_elevated_role_via_onboarding() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await; // owner
    let bob = srv.user("bob").await; // MANAGE_GUILD moderator, NOT admin
    let carol = srv.user("carol").await; // ordinary member
    let g = guild(&alice, "Esc").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;

    // An ADMINISTRATOR role positioned BELOW the moderator's own role.
    let admin_role = insert_role(&srv, gid, Permissions::ADMINISTRATOR, 5).await;
    // Give bob a MANAGE_GUILD role ABOVE the admin role.
    grant_role(
        &srv,
        gid,
        uid(&bob).await,
        Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES | Permissions::VIEW_CHANNEL,
        10,
    )
    .await;

    // Sanity: the DIRECT grant path already blocks this.
    let direct = bob
        .put::<serde_json::Value, ()>(
            routes::GUILD_MEMBER_ROLE,
            &[&gid, &uid(&carol).await, &admin_role],
            &(),
        )
        .await;
    assert!(
        direct.is_err(),
        "direct assignment of an ADMINISTRATOR role by a MANAGE_GUILD mod must fail"
    );

    // The onboarding path must block it too (the regression).
    let res: Res<Onboarding> = bob
        .put(
            routes::GUILD_ONBOARDING,
            &[&gid],
            &prompt_granting(admin_role),
        )
        .await;
    assert!(
        res.is_err(),
        "put_onboarding granting an ADMINISTRATOR role by a MANAGE_GUILD mod must be rejected"
    );

    // And even if a stale/forged config somehow existed, completing onboarding
    // must not have handed carol the admin role. Since the PUT was rejected, no
    // prompt exists; carol completing with an unknown option id is an error, and
    // she certainly holds no admin role.
    let _ = carol
        .post::<Member, _>(
            routes::GUILD_ONBOARDING_COMPLETE,
            &[&gid],
            &CompleteOnboardingRequest {
                accepted_rules: true,
                options: vec![10],
            },
        )
        .await;
    let member: Member = alice
        .get(routes::GUILD_MEMBER, &[&gid, &uid(&carol).await])
        .await
        .unwrap();
    assert!(
        !member.roles.contains(&admin_role),
        "carol must not hold the ADMINISTRATOR role"
    );
}

#[tokio::test]
async fn owner_and_safe_roles_still_work_in_onboarding() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await; // owner
    let bob = srv.user("bob").await; // MANAGE_GUILD mod
    let g = guild(&alice, "Ok").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;

    // A harmless role below the moderator.
    let safe = insert_role(&srv, gid, Permissions::empty(), 5).await;
    grant_role(
        &srv,
        gid,
        uid(&bob).await,
        Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES | Permissions::VIEW_CHANNEL,
        10,
    )
    .await;

    // The moderator may still grant a role that carries no special permissions.
    let ob: Onboarding = bob
        .put(routes::GUILD_ONBOARDING, &[&gid], &prompt_granting(safe))
        .await
        .unwrap();
    assert!(ob.enabled);

    // The owner may configure an elevated role (owner bypasses the check).
    let admin_role = insert_role(&srv, gid, Permissions::ADMINISTRATOR, 3).await;
    let ob: Onboarding = alice
        .put(
            routes::GUILD_ONBOARDING,
            &[&gid],
            &prompt_granting(admin_role),
        )
        .await
        .unwrap();
    assert!(ob.enabled);
}
