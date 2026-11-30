//! Reports: creation visibility rules, guild moderator queue, status updates.
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{join, make_channel, make_role, uid};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

fn report(target: ReportTarget, reason: &str) -> CreateReportRequest {
    CreateReportRequest {
        target,
        reason: reason.into(),
    }
}

#[tokio::test]
async fn reporting_flow() {
    let srv = TestServer::start().await;
    let root = srv.user("root").await; // first user = instance admin
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Reported").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    join(&alice, &g, &bob).await;
    let msg: Message = alice
        .post(
            routes::CHANNEL_MESSAGES,
            &[&general],
            &CreateMessageRequest {
                content: "something rude".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let msg_target = ReportTarget::Message {
        channel_id: general,
        message_id: msg.id,
    };

    let rep: Report = bob
        .post(routes::REPORTS, &[], &report(msg_target.clone(), "rude"))
        .await
        .unwrap();
    assert_eq!(rep.guild_id, Some(gid));
    assert_eq!(rep.status, ReportStatus::Open);
    assert_eq!(
        status(
            bob.post::<Report, _>(routes::REPORTS, &[], &report(msg_target.clone(), "again"))
                .await
        ),
        409
    );
    // can't report what you can't see / yourself / empty reasons
    assert_eq!(
        status(
            carol
                .post::<Report, _>(routes::REPORTS, &[], &report(msg_target.clone(), "x"))
                .await
        ),
        404
    );
    assert_eq!(
        status(
            alice
                .post::<Report, _>(routes::REPORTS, &[], &report(msg_target.clone(), "x"))
                .await
        ),
        400
    );
    assert_eq!(
        status(
            bob.post::<Report, _>(routes::REPORTS, &[], &report(msg_target.clone(), "  "))
                .await
        ),
        400
    );
    let carol_id = uid(&carol).await;
    assert_eq!(
        status(
            bob.post::<Report, _>(
                routes::REPORTS,
                &[],
                &report(ReportTarget::User { user_id: carol_id }, "x")
            )
            .await
        ),
        404
    );
    let alice_id = uid(&alice).await;
    let user_rep: Report = bob
        .post(
            routes::REPORTS,
            &[],
            &report(ReportTarget::User { user_id: alice_id }, "spammer"),
        )
        .await
        .unwrap();
    assert_eq!(user_rep.guild_id, None);
    assert_eq!(
        status(
            carol
                .post::<Report, _>(
                    routes::REPORTS,
                    &[],
                    &report(ReportTarget::Guild { guild_id: gid }, "x")
                )
                .await
        ),
        404
    );
    let guild_rep: Report = bob
        .post(
            routes::REPORTS,
            &[],
            &report(ReportTarget::Guild { guild_id: gid }, "bad guild"),
        )
        .await
        .unwrap();
    assert_eq!(
        guild_rep.guild_id, None,
        "guild reports go to instance admins"
    );

    // guild queue: moderators only, only that guild's message reports
    let queue: Vec<Report> = alice.get(routes::GUILD_REPORTS, &[&gid]).await.unwrap();
    assert_eq!(queue.iter().map(|r| r.id).collect::<Vec<_>>(), vec![rep.id]);
    assert_eq!(
        status(bob.get::<Vec<Report>>(routes::GUILD_REPORTS, &[&gid]).await),
        403
    );
    assert_eq!(
        status(
            carol
                .get::<Vec<Report>>(routes::GUILD_REPORTS, &[&gid])
                .await
        ),
        404
    );
    grant_role(&srv, gid, uid(&bob).await, Permissions::MODERATE_MEMBERS, 1).await;
    assert_eq!(
        bob.get::<Vec<Report>>(routes::GUILD_REPORTS, &[&gid])
            .await
            .unwrap()
            .len(),
        1
    );

    // status updates
    let resolve = UpdateReportRequest {
        status: ReportStatus::Resolved,
    };
    assert_eq!(
        status(
            carol
                .patch::<Report, _>(routes::REPORT, &[&rep.id], &resolve)
                .await
        ),
        404
    );
    let done: Report = alice
        .patch(routes::REPORT, &[&rep.id], &resolve)
        .await
        .unwrap();
    assert_eq!(done.status, ReportStatus::Resolved);
    // guild mods can't touch instance-level reports; admins can
    assert_eq!(
        status(
            alice
                .patch::<Report, _>(routes::REPORT, &[&user_rep.id], &resolve)
                .await
        ),
        404
    );
    let d: Report = root
        .patch(
            routes::REPORT,
            &[&user_rep.id],
            &UpdateReportRequest {
                status: ReportStatus::Dismissed,
            },
        )
        .await
        .unwrap();
    assert_eq!(d.status, ReportStatus::Dismissed);
    assert_eq!(
        status(
            root.patch::<Report, _>(routes::REPORT, &[&ReportId::new()], &resolve)
                .await
        ),
        404
    );
}
