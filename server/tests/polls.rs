//! Poll voting, early expiry and the expiry worker.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[allow(clippy::unwrap_used)]
async fn poll(c: &Client, ch: ChannelId, multi: bool) -> Message {
    c.post(
        routes::CHANNEL_MESSAGES,
        &[&ch],
        &CreateMessageRequest {
            poll: Some(NewPoll {
                question: "Best language?".into(),
                answers: vec![
                    NewPollAnswer {
                        text: "Rust".into(),
                        emoji: None,
                    },
                    NewPollAnswer {
                        text: "Also Rust".into(),
                        emoji: None,
                    },
                ],
                allow_multiselect: multi,
                duration_hours: 1,
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn voting() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let outsider = srv.user("outsider").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Polls").await;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let mut alice_gw = alice.gateway().await;
    let p = poll(&alice, general, false).await;

    bob.put_empty(routes::POLL_VOTE, &[&general, &p.id, &1])
        .await
        .unwrap();
    alice_gw
        .expect(|e| matches!(e, Event::PollVote { user_id, answer_id: 1, added: true, .. } if *user_id == bob_id).then_some(()))
        .await;
    // single-select: a new vote replaces the old one
    bob.put_empty(routes::POLL_VOTE, &[&general, &p.id, &2])
        .await
        .unwrap();
    alice_gw
        .expect(|e| {
            matches!(
                e,
                Event::PollVote {
                    answer_id: 1,
                    added: false,
                    ..
                }
            )
            .then_some(())
        })
        .await;
    alice_gw
        .expect(|e| {
            matches!(
                e,
                Event::PollVote {
                    answer_id: 2,
                    added: true,
                    ..
                }
            )
            .then_some(())
        })
        .await;
    let got: Message = bob
        .get(routes::CHANNEL_MESSAGE, &[&general, &p.id])
        .await
        .unwrap();
    let poll_state = got.poll.unwrap();
    assert_eq!(poll_state.total_votes, 1);
    assert_eq!(poll_state.answers[0].votes, 0);
    assert_eq!(poll_state.answers[1].votes, 1);
    assert!(poll_state.answers[1].me_voted);

    bob.delete(routes::POLL_VOTE, &[&general, &p.id, &2])
        .await
        .unwrap();
    alice_gw
        .expect(|e| {
            matches!(
                e,
                Event::PollVote {
                    answer_id: 2,
                    added: false,
                    ..
                }
            )
            .then_some(())
        })
        .await;

    fails(
        bob.put_empty(routes::POLL_VOTE, &[&general, &p.id, &9])
            .await,
        404,
    );
    fails(
        outsider
            .put_empty(routes::POLL_VOTE, &[&general, &p.id, &1])
            .await,
        404,
    );
    let plain = send(&alice, general, "not a poll").await;
    fails(
        bob.put_empty(routes::POLL_VOTE, &[&general, &plain.id, &1])
            .await,
        404,
    );

    // multi-select keeps every vote
    let multi = poll(&alice, general, true).await;
    for a in [1u8, 2] {
        bob.put_empty(routes::POLL_VOTE, &[&general, &multi.id, &a])
            .await
            .unwrap();
    }
    let got: Message = bob
        .get(routes::CHANNEL_MESSAGE, &[&general, &multi.id])
        .await
        .unwrap();
    let ps = got.poll.unwrap();
    assert!(ps.answers.iter().all(|a| a.votes == 1 && a.me_voted));
}

#[tokio::test]
async fn expire_early() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = make_guild(&alice, "Polls").await;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let mut bob_gw = bob.gateway().await;
    let p = poll(&alice, general, false).await;
    bob.put_empty(routes::POLL_VOTE, &[&general, &p.id, &1])
        .await
        .unwrap();

    missing(
        bob.post_empty::<Message>(routes::POLL_EXPIRE, &[&general, &p.id])
            .await,
    );
    let ended: Message = alice
        .post_empty(routes::POLL_EXPIRE, &[&general, &p.id])
        .await
        .unwrap();
    let ps = ended.poll.unwrap();
    assert!(ps.finalized);
    assert!(ps.expires_at.unwrap() <= chrono::Utc::now());
    bob_gw
        .expect(|e| matches!(e, Event::MessageUpdate(m) if m.id == p.id && m.poll.as_ref().unwrap().finalized).then_some(()))
        .await;
    let result = bob_gw
        .expect(|e| match e {
            Event::MessageCreate(m) if m.kind == MessageKind::PollResult => Some(m.clone()),
            _ => None,
        })
        .await;
    assert_eq!(result.reply_to, Some(p.id));
    assert!(
        result.embeds[0]
            .description
            .as_ref()
            .unwrap()
            .contains("Rust")
    );
    // no more voting; ending twice is harmless
    fails(
        bob.put_empty(routes::POLL_VOTE, &[&general, &p.id, &2])
            .await,
        400,
    );
    fails(
        bob.delete(routes::POLL_VOTE, &[&general, &p.id, &1]).await,
        400,
    );
    let again: Message = alice
        .post_empty(routes::POLL_EXPIRE, &[&general, &p.id])
        .await
        .unwrap();
    assert!(again.poll.unwrap().finalized);
    bob_gw
        .expect_none(
            300,
            |e| matches!(e, Event::MessageCreate(m) if m.kind == MessageKind::PollResult),
        )
        .await;
}

#[tokio::test]
async fn worker_finalizes_expired_polls() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = make_guild(&alice, "Polls").await;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let mut bob_gw = bob.gateway().await;
    let p = poll(&alice, general, false).await;
    let still_open = poll(&alice, general, false).await;
    // nothing expired yet
    assert_eq!(
        miackalvin_server::api::polls::finalize_expired(&srv.state)
            .await
            .unwrap(),
        0
    );
    let past = serde_json::to_value(chrono::Utc::now() - chrono::Duration::minutes(1)).unwrap();
    sqlx::query("UPDATE messages SET poll = jsonb_set(poll, '{expires_at}', $2) WHERE id = $1")
        .bind(p.id.0)
        .bind(past)
        .execute(&srv.state.db)
        .await
        .unwrap();
    // expired-but-not-finalized polls already reject votes
    fails(
        bob.put_empty(routes::POLL_VOTE, &[&general, &p.id, &1])
            .await,
        400,
    );
    assert_eq!(
        miackalvin_server::api::polls::finalize_expired(&srv.state)
            .await
            .unwrap(),
        1
    );
    bob_gw
        .expect(|e| matches!(e, Event::MessageCreate(m) if m.kind == MessageKind::PollResult && m.reply_to == Some(p.id)).then_some(()))
        .await;
    let got: Message = bob
        .get(routes::CHANNEL_MESSAGE, &[&general, &p.id])
        .await
        .unwrap();
    assert!(got.poll.unwrap().finalized);
    let open: Message = bob
        .get(routes::CHANNEL_MESSAGE, &[&general, &still_open.id])
        .await
        .unwrap();
    assert!(!open.poll.unwrap().finalized);
    // idempotent
    assert_eq!(
        miackalvin_server::api::polls::finalize_expired(&srv.state)
            .await
            .unwrap(),
        0
    );
}

/// Concurrent single-select votes must never leave a voter with two answers.
#[tokio::test]
async fn concurrent_single_select_votes_keep_one_answer() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = make_guild(&alice, "Polls").await;
    let general = chan(&g, "general");
    join(&alice, &g, &bob).await;
    let p = poll(&alice, general, false).await;
    let votes = (0..20u8).map(|i| {
        let b = bob.clone();
        let answer = 1 + (i % 2);
        async move {
            let _ = b
                .put_empty(routes::POLL_VOTE, &[&general, &p.id, &answer])
                .await;
        }
    });
    futures::future::join_all(votes).await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM poll_votes WHERE message_id = $1")
        .bind(p.id.0)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(
        n, 1,
        "single-select poll must keep exactly one vote per user"
    );
}
