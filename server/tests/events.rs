//! Scheduled events: CRUD, visibility, RSVP and status transitions.
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use chrono::{Duration, Utc};
use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{join, make_channel, make_role, uid};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

fn external(name: &str, start: Timestamp) -> CreateEventRequest {
    CreateEventRequest {
        name: name.into(),
        description: "bring snacks".into(),
        location: EventLocation::External {
            location: "The Park".into(),
        },
        start_at: start,
        end_at: Some(start + Duration::hours(2)),
        cover: None,
    }
}

#[tokio::test]
async fn event_crud_permissions_and_rsvp() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Meetups").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let mut bgw = bob.gateway().await;
    let soon = Utc::now() + Duration::days(1);

    let cover = upload_png(&alice, UploadKind::EventCover).await;
    let mut req = external("Picnic", soon);
    req.cover = Some(cover.upload_id.to_string());
    let ev: ScheduledEvent = alice
        .post(routes::GUILD_EVENTS, &[&gid], &req)
        .await
        .unwrap();
    assert_eq!(ev.status, EventStatus::Scheduled);
    assert_eq!(ev.cover.as_ref().unwrap().key, cover.key);
    bgw.expect(|e| matches!(e, Event::EventCreate(x) if x.id == ev.id).then_some(()))
        .await;

    let vc = voice_channel(&g);
    let voice: ScheduledEvent = alice
        .post(
            routes::GUILD_EVENTS,
            &[&gid],
            &CreateEventRequest {
                name: "Game night".into(),
                description: String::new(),
                location: EventLocation::Voice { channel_id: vc },
                start_at: soon,
                end_at: None,
                cover: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(voice.location, EventLocation::Voice { channel_id: vc });

    // non-members
    assert_eq!(
        status(
            carol
                .get::<Vec<ScheduledEvent>>(routes::GUILD_EVENTS, &[&gid])
                .await
        ),
        404
    );
    assert_eq!(
        status(
            carol
                .post::<ScheduledEvent, _>(routes::GUILD_EVENTS, &[&gid], &external("x", soon))
                .await
        ),
        404
    );
    assert_eq!(
        status(
            carol
                .put_empty(routes::GUILD_EVENT_INTEREST, &[&gid, &ev.id])
                .await
        ),
        404
    );

    // validation
    for bad in [
        external("past", Utc::now() - Duration::hours(1)),
        CreateEventRequest {
            end_at: Some(soon - Duration::hours(1)),
            ..external("backwards", soon)
        },
        CreateEventRequest {
            end_at: None,
            ..external("no end", soon)
        },
        CreateEventRequest {
            location: EventLocation::Voice {
                channel_id: text_channel(&g),
            },
            ..external("text channel", soon)
        },
        CreateEventRequest {
            location: EventLocation::Stage { channel_id: vc },
            ..external("wrong kind", soon)
        },
        external("", soon),
    ] {
        assert_eq!(
            status(
                alice
                    .post::<ScheduledEvent, _>(routes::GUILD_EVENTS, &[&gid], &bad)
                    .await
            ),
            400,
            "{}",
            bad.name
        );
    }

    // RSVP
    bob.put_empty(routes::GUILD_EVENT_INTEREST, &[&gid, &ev.id])
        .await
        .unwrap();
    let mine = bgw
        .expect(|e| match e {
            Event::EventUpdate(x) if x.id == ev.id && x.me_interested => Some(x.clone()),
            _ => None,
        })
        .await;
    assert_eq!(mine.interested_count, 1);
    let bobs: Vec<ScheduledEvent> = bob.get(routes::GUILD_EVENTS, &[&gid]).await.unwrap();
    let e1 = bobs.iter().find(|e| e.id == ev.id).unwrap();
    assert!(e1.me_interested && e1.interested_count == 1);
    let alices: Vec<ScheduledEvent> = alice.get(routes::GUILD_EVENTS, &[&gid]).await.unwrap();
    let e1 = alices.iter().find(|e| e.id == ev.id).unwrap();
    assert!(!e1.me_interested && e1.interested_count == 1);
    bob.delete(routes::GUILD_EVENT_INTEREST, &[&gid, &ev.id])
        .await
        .unwrap();

    // members with CREATE_EVENTS manage only their own
    let bobs_ev: ScheduledEvent = bob
        .post(routes::GUILD_EVENTS, &[&gid], &external("Bob's", soon))
        .await
        .unwrap();
    let rename = UpdateEventRequest {
        name: Some("Renamed".into()),
        ..Default::default()
    };
    assert_eq!(
        status(
            bob.patch::<ScheduledEvent, _>(routes::GUILD_EVENT, &[&gid, &ev.id], &rename)
                .await
        ),
        403
    );
    let r: ScheduledEvent = bob
        .patch(routes::GUILD_EVENT, &[&gid, &bobs_ev.id], &rename)
        .await
        .unwrap();
    assert_eq!(r.name, "Renamed");
    assert_eq!(
        status(bob.delete(routes::GUILD_EVENT, &[&gid, &ev.id]).await),
        403
    );
    set_everyone(
        &srv,
        gid,
        Permissions::DEFAULT_EVERYONE - Permissions::CREATE_EVENTS,
    )
    .await;
    assert_eq!(
        status(
            bob.post::<ScheduledEvent, _>(routes::GUILD_EVENTS, &[&gid], &external("x", soon))
                .await
        ),
        403
    );
    assert_eq!(
        status(bob.delete(routes::GUILD_EVENT, &[&gid, &bobs_ev.id]).await),
        403
    );

    // status transitions
    let active: ScheduledEvent = alice
        .patch(
            routes::GUILD_EVENT,
            &[&gid, &ev.id],
            &UpdateEventRequest {
                status: Some(EventStatus::Active),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(active.status, EventStatus::Active);
    assert_eq!(
        status(
            alice
                .patch::<ScheduledEvent, _>(
                    routes::GUILD_EVENT,
                    &[&gid, &ev.id],
                    &UpdateEventRequest {
                        status: Some(EventStatus::Scheduled),
                        ..Default::default()
                    },
                )
                .await
        ),
        400
    );

    alice
        .delete(routes::GUILD_EVENT, &[&gid, &ev.id])
        .await
        .unwrap();
    bgw.expect(|e| {
        matches!(e, Event::EventDelete { event_id, .. } if *event_id == ev.id).then_some(())
    })
    .await;
    assert_eq!(
        status(alice.delete(routes::GUILD_EVENT, &[&gid, &ev.id]).await),
        404
    );
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE guild_id = $1 AND action LIKE 'event_%'",
    )
    .bind(gid.0)
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    assert!(audits >= 5, "{audits}");
}

#[tokio::test]
async fn events_in_hidden_channels_are_hidden() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = guild(&alice, "Secret Society").await;
    let gid = g.guild.id;
    let hidden = make_channel(&srv, gid, ChannelKind::Voice, "staff-voice", false).await;
    deny_in_channel(&srv, gid, hidden, Permissions::VIEW_CHANNEL).await;
    let ev: ScheduledEvent = alice
        .post(
            routes::GUILD_EVENTS,
            &[&gid],
            &CreateEventRequest {
                name: "Staff meeting".into(),
                description: String::new(),
                location: EventLocation::Voice { channel_id: hidden },
                start_at: Utc::now() + Duration::hours(3),
                end_at: None,
                cover: None,
            },
        )
        .await
        .unwrap();
    let full = join(&alice, &g, &bob).await;
    assert!(full.scheduled_events.is_empty(), "hidden from GUILD_CREATE");
    assert!(
        bob.get::<Vec<ScheduledEvent>>(routes::GUILD_EVENTS, &[&gid])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        status(
            bob.put_empty(routes::GUILD_EVENT_INTEREST, &[&gid, &ev.id])
                .await
        ),
        404
    );
    // bob can't create events there either
    let err = bob
        .post::<ScheduledEvent, _>(
            routes::GUILD_EVENTS,
            &[&gid],
            &CreateEventRequest {
                name: "sneaky".into(),
                description: String::new(),
                location: EventLocation::Voice { channel_id: hidden },
                start_at: Utc::now() + Duration::hours(3),
                end_at: None,
                cover: None,
            },
        )
        .await;
    assert_eq!(status(err), 400);
    assert_eq!(
        alice
            .get::<Vec<ScheduledEvent>>(routes::GUILD_EVENTS, &[&gid])
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn worker_advances_statuses() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let g = guild(&alice, "Clockwork").await;
    let gid = g.guild.id;
    let mut agw = alice.gateway().await;
    let now = Utc::now();
    let ev: ScheduledEvent = alice
        .post(
            routes::GUILD_EVENTS,
            &[&gid],
            &CreateEventRequest {
                end_at: Some(now + Duration::hours(1)),
                ..external("Starting now", now)
            },
        )
        .await
        .unwrap();
    let n = miackalvin_server::api::events::run_transitions(&srv.state)
        .await
        .unwrap();
    assert_eq!(n, 1);
    agw.expect(|e| match e {
        Event::EventUpdate(x) if x.id == ev.id && x.status == EventStatus::Active => Some(()),
        _ => None,
    })
    .await;
    sqlx::query("UPDATE scheduled_events SET end_at = now() - interval '1 minute' WHERE id = $1")
        .bind(ev.id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();
    miackalvin_server::api::events::run_transitions(&srv.state)
        .await
        .unwrap();
    agw.expect(|e| match e {
        Event::EventUpdate(x) if x.id == ev.id && x.status == EventStatus::Completed => Some(()),
        _ => None,
    })
    .await;
    // completed events drop out of the upcoming list
    assert!(
        alice
            .get::<Vec<ScheduledEvent>>(routes::GUILD_EVENTS, &[&gid])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        miackalvin_server::api::events::run_transitions(&srv.state)
            .await
            .unwrap(),
        0
    );
}

/// `(me_interested, interested_count)` of the next EVENT_UPDATE for `id` on
/// each gateway.
async fn rsvp_views(gws: &mut [&mut Gateway], id: EventId) -> Vec<(bool, u32)> {
    let mut out = vec![];
    for gw in gws.iter_mut() {
        let ev = gw
            .expect(|e| match e {
                Event::EventUpdate(x) if x.id == id => Some(x.clone()),
                _ => None,
            })
            .await;
        out.push((ev.me_interested, ev.interested_count));
    }
    out
}

/// EVENT_CREATE / EVENT_UPDATE are tailored per recipient: everyone sees the
/// shared interest count, but `me_interested` is their own RSVP state.
#[tokio::test]
async fn broadcasts_carry_each_recipients_rsvp() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "RSVP club").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut agw = alice.gateway().await;
    let mut bgw = bob.gateway().await;
    let mut cgw = carol.gateway().await;
    let soon = Utc::now() + Duration::days(1);

    let ev: ScheduledEvent = alice
        .post(routes::GUILD_EVENTS, &[&gid], &external("Party", soon))
        .await
        .unwrap();
    for gw in [&mut agw, &mut bgw, &mut cgw] {
        let created = gw
            .expect(|e| match e {
                Event::EventCreate(x) if x.id == ev.id => Some(x.clone()),
                _ => None,
            })
            .await;
        assert!(!created.me_interested);
    }

    // bob is interested, alice and carol are not
    bob.put_empty(routes::GUILD_EVENT_INTEREST, &[&gid, &ev.id])
        .await
        .unwrap();
    assert_eq!(
        rsvp_views(&mut [&mut agw, &mut bgw, &mut cgw], ev.id).await,
        vec![(false, 1), (true, 1), (false, 1)]
    );

    // an organiser edit keeps everyone's own RSVP state
    let renamed: ScheduledEvent = alice
        .patch(
            routes::GUILD_EVENT,
            &[&gid, &ev.id],
            &UpdateEventRequest {
                name: Some("Party!".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!renamed.me_interested);
    assert_eq!(
        rsvp_views(&mut [&mut agw, &mut bgw, &mut cgw], ev.id).await,
        vec![(false, 1), (true, 1), (false, 1)]
    );

    // carol joins in
    carol
        .put_empty(routes::GUILD_EVENT_INTEREST, &[&gid, &ev.id])
        .await
        .unwrap();
    assert_eq!(
        rsvp_views(&mut [&mut agw, &mut bgw, &mut cgw], ev.id).await,
        vec![(false, 2), (true, 2), (true, 2)]
    );

    // worker-driven status changes are tailored too
    sqlx::query("UPDATE scheduled_events SET start_at = now() - interval '1 minute' WHERE id = $1")
        .bind(ev.id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();
    miackalvin_server::api::events::run_transitions(&srv.state)
        .await
        .unwrap();
    assert_eq!(
        rsvp_views(&mut [&mut agw, &mut bgw, &mut cgw], ev.id).await,
        vec![(false, 2), (true, 2), (true, 2)]
    );

    // bob changes his mind
    bob.delete(routes::GUILD_EVENT_INTEREST, &[&gid, &ev.id])
        .await
        .unwrap();
    assert_eq!(
        rsvp_views(&mut [&mut agw, &mut bgw, &mut cgw], ev.id).await,
        vec![(false, 1), (false, 1), (true, 1)]
    );
    // the REST view agrees
    let carols: Vec<ScheduledEvent> = carol.get(routes::GUILD_EVENTS, &[&gid]).await.unwrap();
    assert!(carols[0].me_interested && carols[0].status == EventStatus::Active);
}
