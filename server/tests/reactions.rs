//! Reactions: unicode/custom/external emoji, burst, permissions, moderation, limits.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::OverwriteTarget;
use miackalvin_proto::*;

async fn react(c: &Client, ch: ChannelId, m: MessageId, emoji: &str) -> Res<()> {
    c.put_empty(routes::REACTION_ME, &[&ch, &m, &emoji]).await
}

#[tokio::test]
async fn unicode_reactions() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let outsider = srv.user("outsider").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Reacts").await;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let mut alice_gw = alice.gateway().await;
    let m = send(&alice, general, "react to me").await;

    react(&bob, general, m.id, "👍").await.unwrap();
    alice_gw
        .expect(|e| matches!(e, Event::ReactionAdd { user_id, emoji: ReactionEmoji::Unicode { value }, burst: false, .. } if *user_id == bob_id && value == "👍").then_some(()))
        .await;
    react(&alice, general, m.id, "👍").await.unwrap();
    // idempotent
    react(&alice, general, m.id, "👍").await.unwrap();
    let got: Message = bob
        .get(routes::CHANNEL_MESSAGE, &[&general, &m.id])
        .await
        .unwrap();
    assert_eq!(got.reactions.len(), 1);
    assert_eq!(got.reactions[0].count, 2);
    assert!(got.reactions[0].me);

    // burst reactions are tracked separately
    bob.put_empty(routes::REACTION_ME, &[&general, &m.id, &"👍"])
        .await
        .unwrap();
    let url = bob.url(routes::REACTION_ME, &[&general, &m.id, &"🔥"]);
    let r = bob
        .http
        .put(format!("{url}?burst=true"))
        .bearer_auth(bob.token.clone().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 204);
    let got: Message = bob
        .get(routes::CHANNEL_MESSAGE, &[&general, &m.id])
        .await
        .unwrap();
    let fire = got
        .reactions
        .iter()
        .find(|r| {
            r.emoji
                == ReactionEmoji::Unicode {
                    value: "🔥".into()
                }
        })
        .unwrap();
    assert_eq!((fire.count, fire.burst_count, fire.me_burst), (0, 1, true));

    let users: Vec<User> = alice
        .get(routes::REACTION, &[&general, &m.id, &"👍"])
        .await
        .unwrap();
    assert_eq!(users.len(), 2);

    bob.delete(routes::REACTION_ME, &[&general, &m.id, &"👍"])
        .await
        .unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::ReactionRemove { user_id, .. } if *user_id == bob_id).then_some(())
        })
        .await;

    // invalid / unauthorized
    fails(react(&bob, general, m.id, "abc").await, 400);
    fails(react(&bob, general, m.id, "\u{202E}x").await, 400);
    fails(react(&outsider, general, m.id, "👍").await, 404);
    fails(react(&bob, general, MessageId::new(), "👍").await, 404);
    fails(
        outsider
            .get::<Vec<User>>(routes::REACTION, &[&general, &m.id, &"👍"])
            .await,
        404,
    );
}

#[tokio::test]
async fn add_reactions_permission_and_limits() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = make_guild(&alice, "Limits").await;
    let gid = g.guild.id;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    overwrite(
        &alice,
        general,
        OverwriteTarget::Role(gid.everyone_role()),
        Permissions::empty(),
        Permissions::ADD_REACTIONS,
    )
    .await;
    let m = send(&alice, general, "no new reactions").await;
    missing(react(&bob, general, m.id, "🎉").await);
    react(&alice, general, m.id, "🎉").await.unwrap();
    // joining an existing reaction only needs READ_MESSAGE_HISTORY
    react(&bob, general, m.id, "🎉").await.unwrap();

    // max distinct emoji per message
    let m2 = send(&alice, general, "lots").await;
    let emojis: Vec<String> = (0x1F600u32..)
        .take(limits::MAX_REACTIONS_PER_MESSAGE)
        .map(|c| char::from_u32(c).unwrap().to_string())
        .collect();
    for e in &emojis {
        react(&alice, general, m2.id, e).await.unwrap();
    }
    fails(react(&alice, general, m2.id, "🚀").await, 400);
    // adding to an existing one is still fine
    react(&bob, general, m2.id, &emojis[0]).await.unwrap();

    // timed-out members can't react at all
    let bob_id = uid(&bob).await;
    let _: Member = alice
        .patch(
            routes::GUILD_MEMBER,
            &[&gid, &bob_id],
            &miackalvin_proto::rest::UpdateMemberRequest {
                timeout_until: miackalvin_proto::rest::Patch::Set(
                    chrono::Utc::now() + chrono::Duration::minutes(5),
                ),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let f = fails(react(&bob, general, m2.id, &emojis[1]).await, 403);
    assert_eq!(f.body.code, ErrorCode::TimedOut);
}

#[tokio::test]
async fn custom_emoji() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let ga = make_guild(&alice, "Home").await;
    let gb = make_guild(&carol, "Elsewhere").await;
    let general = chan(&ga, "general");
    join(&alice, &ga, &bob).await;
    join(&alice, &ga, &carol).await;
    let insert = |g: GuildId, name: &'static str| {
        let db = srv.state.db.clone();
        async move {
            let id = EmojiId::new();
            sqlx::query(
                "INSERT INTO emojis (id, guild_id, name, key) VALUES ($1,$2,$3,'emoji/x.webp')",
            )
            .bind(id.0)
            .bind(g.0)
            .bind(name)
            .execute(&db)
            .await
            .unwrap();
            id
        }
    };
    let home = insert(ga.guild.id, "party").await;
    let away = insert(gb.guild.id, "wave").await;
    let mut alice_gw = alice.gateway().await;
    let m = send(&alice, general, "custom").await;

    // the stored name comes from the database, not the client
    react(&bob, general, m.id, &format!("whatever:{home}"))
        .await
        .unwrap();
    let (id, name) = alice_gw
        .expect(|e| match e {
            Event::ReactionAdd {
                emoji: ReactionEmoji::Custom { id, name, .. },
                ..
            } => Some((*id, name.clone())),
            _ => None,
        })
        .await;
    assert_eq!((id, name.as_str()), (home, "party"));
    let got: Message = alice
        .get(routes::CHANNEL_MESSAGE, &[&general, &m.id])
        .await
        .unwrap();
    assert!(
        matches!(&got.reactions[0].emoji, ReactionEmoji::Custom { name, .. } if name == "party")
    );
    fails(
        react(&bob, general, m.id, &format!("x:{}", EmojiId::new())).await,
        404,
    );
    // external emoji: bob isn't in its guild
    fails(
        react(&bob, general, m.id, &format!("wave:{away}")).await,
        403,
    );
    // carol is (and has USE_EXTERNAL_EMOJIS by default)
    react(&carol, general, m.id, &format!("wave:{away}"))
        .await
        .unwrap();
    // without USE_EXTERNAL_EMOJIS it's refused
    overwrite(
        &alice,
        general,
        OverwriteTarget::Role(ga.guild.id.everyone_role()),
        Permissions::empty(),
        Permissions::USE_EXTERNAL_EMOJIS,
    )
    .await;
    let m2 = send(&alice, general, "again").await;
    missing(react(&carol, general, m2.id, &format!("wave:{away}")).await);
    // removing my own custom reaction
    carol
        .delete(
            routes::REACTION_ME,
            &[&general, &m.id, &format!("wave:{away}")],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn reaction_moderation() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let (bob_id, carol_id) = (uid(&bob).await, uid(&carol).await);
    let g = make_guild(&alice, "Mods").await;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut bob_gw = bob.gateway().await;
    let m = send(&alice, general, "moderate me").await;
    react(&bob, general, m.id, "😀").await.unwrap();
    react(&carol, general, m.id, "😀").await.unwrap();
    react(&carol, general, m.id, "😎").await.unwrap();

    missing(
        bob.delete(routes::REACTION_USER, &[&general, &m.id, &"😀", &carol_id])
            .await,
    );
    // removing your own via the user route is allowed
    bob.delete(routes::REACTION_USER, &[&general, &m.id, &"😀", &bob_id])
        .await
        .unwrap();
    alice
        .delete(routes::REACTION_USER, &[&general, &m.id, &"😀", &carol_id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ReactionRemove { user_id, .. } if *user_id == carol_id).then_some(())
        })
        .await;

    react(&bob, general, m.id, "😎").await.unwrap();
    missing(
        bob.delete(routes::REACTION, &[&general, &m.id, &"😎"])
            .await,
    );
    alice
        .delete(routes::REACTION, &[&general, &m.id, &"😎"])
        .await
        .unwrap();
    let got: Message = alice
        .get(routes::CHANNEL_MESSAGE, &[&general, &m.id])
        .await
        .unwrap();
    assert!(got.reactions.is_empty());

    react(&bob, general, m.id, "🙂").await.unwrap();
    missing(bob.delete(routes::REACTIONS, &[&general, &m.id]).await);
    alice
        .delete(routes::REACTIONS, &[&general, &m.id])
        .await
        .unwrap();
    bob_gw
        .expect(|e| {
            matches!(e, Event::ReactionRemoveAll { message_id, .. } if *message_id == m.id)
                .then_some(())
        })
        .await;
}
