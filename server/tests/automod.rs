//! AutoMod: rule CRUD, permissions and enforcement (block, alert, timeout).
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

fn say(c: &str) -> CreateMessageRequest {
    CreateMessageRequest {
        content: c.into(),
        ..Default::default()
    }
}

fn keyword_rule(alert: ChannelId, exempt: Vec<ChannelId>) -> CreateAutomodRule {
    CreateAutomodRule {
        name: "No swearing".into(),
        enabled: true,
        trigger: AutomodTrigger::Keyword {
            keywords: vec!["darn".into(), "*frick*".into()],
            allow: vec![],
        },
        actions: vec![
            AutomodAction::Block {
                custom_message: Some("Language!".into()),
            },
            AutomodAction::Alert { channel_id: alert },
        ],
        exempt_roles: vec![],
        exempt_channels: exempt,
    }
}

#[tokio::test]
async fn keyword_rule_blocks_alerts_and_respects_exemptions() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Clean Chat").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    let modlog = make_channel(&srv, gid, ChannelKind::Text, "mod-log", false).await;
    let offtopic = make_channel(&srv, gid, ChannelKind::Text, "off-topic", false).await;
    join(&alice, &g, &bob).await;
    let bob_id = uid(&bob).await;

    // permissions
    assert_eq!(
        status(
            bob.get::<Vec<AutomodRule>>(routes::GUILD_AUTOMOD, &[&gid])
                .await
        ),
        403
    );
    assert_eq!(
        status(
            carol
                .get::<Vec<AutomodRule>>(routes::GUILD_AUTOMOD, &[&gid])
                .await
        ),
        404
    );
    assert_eq!(
        status(
            bob.post::<AutomodRule, _>(
                routes::GUILD_AUTOMOD,
                &[&gid],
                &keyword_rule(modlog, vec![])
            )
            .await
        ),
        403
    );

    let rule: AutomodRule = alice
        .post(
            routes::GUILD_AUTOMOD,
            &[&gid],
            &keyword_rule(modlog, vec![offtopic]),
        )
        .await
        .unwrap();
    assert_eq!(
        alice
            .get::<Vec<AutomodRule>>(routes::GUILD_AUTOMOD, &[&gid])
            .await
            .unwrap()
            .len(),
        1
    );

    let err = bob
        .post::<Message, _>(routes::CHANNEL_MESSAGES, &[&general], &say("well DARN it"))
        .await
        .unwrap_err();
    assert_eq!(err.status, 403);
    assert_eq!(err.body.code, ErrorCode::AutomodBlocked);
    assert_eq!(err.body.message, "Language!");
    bob.post::<Message, _>(
        routes::CHANNEL_MESSAGES,
        &[&general],
        &say("darnation is fine"),
    )
    .await
    .unwrap();
    // exempt channel
    bob.post::<Message, _>(routes::CHANNEL_MESSAGES, &[&offtopic], &say("darn"))
        .await
        .unwrap();
    // owner / MANAGE_GUILD are exempt
    alice
        .post::<Message, _>(routes::CHANNEL_MESSAGES, &[&general], &say("darn"))
        .await
        .unwrap();

    // alert landed in mod-log with an embed
    let log: Vec<Message> = alice
        .get(routes::CHANNEL_MESSAGES, &[&modlog])
        .await
        .unwrap();
    assert_eq!(log.len(), 1);
    let e = &log[0].embeds[0];
    assert!(e.title.as_ref().unwrap().contains("No swearing"));
    assert_eq!(e.description.as_deref(), Some("well DARN it"));
    assert!(e.fields.iter().any(|f| f.value == "blocked"));
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE guild_id = $1 AND action = 'automod_block' AND target_id = $2",
    )
    .bind(gid.0)
    .bind(bob_id.to_string())
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    assert_eq!(audits, 1);

    // exempt role
    let helper = grant_role(&srv, gid, bob_id, Permissions::empty(), 1).await;
    let mut with_role = keyword_rule(modlog, vec![]);
    with_role.exempt_roles = vec![helper];
    alice
        .patch::<AutomodRule, _>(routes::GUILD_AUTOMOD_RULE, &[&gid, &rule.id], &with_role)
        .await
        .unwrap();
    bob.post::<Message, _>(routes::CHANNEL_MESSAGES, &[&general], &say("darn"))
        .await
        .unwrap();

    // disabled rules don't apply; deleted rules are gone
    let mut disabled = keyword_rule(modlog, vec![]);
    disabled.enabled = false;
    alice
        .patch::<AutomodRule, _>(routes::GUILD_AUTOMOD_RULE, &[&gid, &rule.id], &disabled)
        .await
        .unwrap();
    sqlx::query("DELETE FROM member_roles WHERE role_id = $1")
        .bind(helper.0)
        .execute(&srv.state.db)
        .await
        .unwrap();
    srv.state.perms.invalidate_member(gid, bob_id);
    bob.post::<Message, _>(routes::CHANNEL_MESSAGES, &[&general], &say("frickin darn"))
        .await
        .unwrap();
    assert_eq!(
        status(
            bob.delete(routes::GUILD_AUTOMOD_RULE, &[&gid, &rule.id])
                .await
        ),
        403
    );
    alice
        .delete(routes::GUILD_AUTOMOD_RULE, &[&gid, &rule.id])
        .await
        .unwrap();
    assert_eq!(
        status(
            alice
                .delete(routes::GUILD_AUTOMOD_RULE, &[&gid, &rule.id])
                .await
        ),
        404
    );
}

#[tokio::test]
async fn rule_validation() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let g = guild(&alice, "Validator").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    let voice = voice_channel(&g);
    let base = |trigger| CreateAutomodRule {
        name: "r".into(),
        enabled: true,
        trigger,
        actions: vec![AutomodAction::Block {
            custom_message: None,
        }],
        exempt_roles: vec![],
        exempt_channels: vec![],
    };
    let bad = vec![
        base(AutomodTrigger::Regex {
            patterns: vec!["(unclosed".into()],
        }),
        base(AutomodTrigger::Regex {
            patterns: vec![r"(?:a{100}){100}{100}".into()],
        }),
        base(AutomodTrigger::Regex {
            patterns: vec!["x".repeat(limits::AUTOMOD_REGEX_MAX_LEN + 1)],
        }),
        base(AutomodTrigger::Keyword {
            keywords: vec!["**".into()],
            allow: vec![],
        }),
        base(AutomodTrigger::Keyword {
            keywords: vec![],
            allow: vec![],
        }),
        base(AutomodTrigger::MentionSpam { max_mentions: 0 }),
        base(AutomodTrigger::Flood {
            max_messages: 5,
            window_secs: 100_000,
        }),
        base(AutomodTrigger::Links {
            allowed_domains: vec!["bad domain".into()],
        }),
        CreateAutomodRule {
            actions: vec![],
            ..base(AutomodTrigger::MentionSpam { max_mentions: 5 })
        },
        CreateAutomodRule {
            actions: vec![AutomodAction::Alert { channel_id: voice }],
            ..base(AutomodTrigger::MentionSpam { max_mentions: 5 })
        },
        CreateAutomodRule {
            actions: vec![AutomodAction::Timeout { duration_secs: 0 }],
            ..base(AutomodTrigger::MentionSpam { max_mentions: 5 })
        },
        CreateAutomodRule {
            exempt_roles: vec![RoleId::new()],
            ..base(AutomodTrigger::MentionSpam { max_mentions: 5 })
        },
    ];
    for (i, r) in bad.iter().enumerate() {
        assert_eq!(
            status(
                alice
                    .post::<AutomodRule, _>(routes::GUILD_AUTOMOD, &[&gid], r)
                    .await
            ),
            400,
            "case {i}"
        );
    }
    // a valid regex rule works end to end
    alice
        .post::<AutomodRule, _>(
            routes::GUILD_AUTOMOD,
            &[&gid],
            &base(AutomodTrigger::Regex {
                patterns: vec![r"free\s+nitro".into()],
            }),
        )
        .await
        .unwrap();
    let bob = srv.user("bob").await;
    join(&alice, &g, &bob).await;
    let e = bob
        .post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &say("FREE   nitro here"),
        )
        .await
        .unwrap_err();
    assert_eq!(e.body.code, ErrorCode::AutomodBlocked);
}

#[tokio::test]
async fn mention_spam_times_out_and_links_are_filtered() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = guild(&alice, "Strict Links").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    join(&alice, &g, &bob).await;
    let (alice_id, bob_id) = (uid(&alice).await, uid(&bob).await);
    let mut agw = alice.gateway().await;

    alice
        .post::<AutomodRule, _>(
            routes::GUILD_AUTOMOD,
            &[&gid],
            &CreateAutomodRule {
                name: "links".into(),
                enabled: true,
                trigger: AutomodTrigger::Links {
                    allowed_domains: vec!["rust-lang.org".into()],
                },
                actions: vec![AutomodAction::Block {
                    custom_message: None,
                }],
                exempt_roles: vec![],
                exempt_channels: vec![],
            },
        )
        .await
        .unwrap();
    bob.post::<Message, _>(
        routes::CHANNEL_MESSAGES,
        &[&general],
        &say("read https://doc.rust-lang.org/book"),
    )
    .await
    .unwrap();
    let e = bob
        .post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &say("http://evil.example/x"),
        )
        .await
        .unwrap_err();
    assert_eq!(e.body.code, ErrorCode::AutomodBlocked);

    alice
        .post::<AutomodRule, _>(
            routes::GUILD_AUTOMOD,
            &[&gid],
            &CreateAutomodRule {
                name: "mentions".into(),
                enabled: true,
                trigger: AutomodTrigger::MentionSpam { max_mentions: 2 },
                actions: vec![AutomodAction::Timeout { duration_secs: 600 }],
                exempt_roles: vec![],
                exempt_channels: vec![],
            },
        )
        .await
        .unwrap();
    let spam = format!("<@{alice_id}> <@{alice_id}> <@{alice_id}>");
    // timeout-only rule: the message goes through, then the author is timed out
    bob.post::<Message, _>(routes::CHANNEL_MESSAGES, &[&general], &say(&spam))
        .await
        .unwrap();
    agw.expect(|e| match e {
        Event::MemberUpdate(m) if m.user.id == bob_id && m.timeout_until.is_some() => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(
        status(
            bob.post::<Message, _>(routes::CHANNEL_MESSAGES, &[&general], &say("hi"))
                .await
        ),
        403
    );
}

#[tokio::test]
async fn flood_rule() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = guild(&alice, "Calm").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    join(&alice, &g, &bob).await;
    alice
        .post::<AutomodRule, _>(
            routes::GUILD_AUTOMOD,
            &[&gid],
            &CreateAutomodRule {
                name: "flood".into(),
                enabled: true,
                trigger: AutomodTrigger::Flood {
                    max_messages: 3,
                    window_secs: 60,
                },
                actions: vec![AutomodAction::Block {
                    custom_message: None,
                }],
                exempt_roles: vec![],
                exempt_channels: vec![],
            },
        )
        .await
        .unwrap();
    for i in 0..3 {
        bob.post::<Message, _>(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &say(&format!("msg {i}")),
        )
        .await
        .unwrap();
    }
    let e = bob
        .post::<Message, _>(routes::CHANNEL_MESSAGES, &[&general], &say("one too many"))
        .await
        .unwrap_err();
    assert_eq!(e.body.code, ErrorCode::AutomodBlocked);
}
