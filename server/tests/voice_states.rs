//! REST voice moderation: server mute/deaf, move, disconnect, stage speakers.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

fn vreq() -> UpdateVoiceStateRequest {
    UpdateVoiceStateRequest {
        channel_id: Patch::Keep,
        mute: None,
        deaf: None,
        suppress: None,
        request_to_speak: None,
    }
}

async fn patch_vs(c: &Client, g: GuildId, who: &str, req: &UpdateVoiceStateRequest) -> Res<()> {
    c.patch(routes::GUILD_VOICE_STATE, &[&g, &who], req).await
}

#[tokio::test]
async fn mute_move_disconnect() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let outsider = srv.user("outsider").await;
    let (bob_id, carol_id) = (uid(&bob).await, uid(&carol).await);
    let g = make_guild(&alice, "Voice").await;
    let gid = g.guild.id;
    let vc = g
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .unwrap()
        .id;
    let vc2 = make_channel(&alice, gid, &channel_req("Second", ChannelKind::Voice))
        .await
        .id;
    join(&alice, &g, &bob).await;
    join(&alice, &g, &carol).await;
    let mut alice_gw = alice.gateway().await;
    let mut bob_gw = bob.gateway().await;
    let bob_s = bob_id.to_string();

    // not connected yet
    fails(
        patch_vs(
            &alice,
            gid,
            &bob_s,
            &UpdateVoiceStateRequest {
                mute: Some(true),
                ..vreq()
            },
        )
        .await,
        400,
    );
    join_voice(&mut bob_gw, bob_id, gid, vc).await;

    // authorization
    missing(
        patch_vs(
            &carol,
            gid,
            &bob_s,
            &UpdateVoiceStateRequest {
                mute: Some(true),
                ..vreq()
            },
        )
        .await,
    );
    missing(
        patch_vs(
            &carol,
            gid,
            &bob_s,
            &UpdateVoiceStateRequest {
                deaf: Some(true),
                ..vreq()
            },
        )
        .await,
    );
    missing(
        patch_vs(
            &carol,
            gid,
            &bob_s,
            &UpdateVoiceStateRequest {
                channel_id: Patch::Clear,
                ..vreq()
            },
        )
        .await,
    );
    fails(
        patch_vs(
            &outsider,
            gid,
            &bob_s,
            &UpdateVoiceStateRequest {
                mute: Some(true),
                ..vreq()
            },
        )
        .await,
        404,
    );
    fails(
        patch_vs(
            &alice,
            gid,
            "not-a-user",
            &UpdateVoiceStateRequest {
                mute: Some(true),
                ..vreq()
            },
        )
        .await,
        404,
    );

    // server mute + deafen
    patch_vs(
        &alice,
        gid,
        &bob_s,
        &UpdateVoiceStateRequest {
            mute: Some(true),
            deaf: Some(true),
            ..vreq()
        },
    )
    .await
    .unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::VoiceStateUpdate(v) if v.user_id == bob_id && v.mute && v.deaf)
                .then_some(())
        })
        .await;
    // a muter role works too
    let muter = make_role(&alice, gid, "muter", Permissions::MUTE_MEMBERS).await;
    grant(&alice, gid, carol_id, muter.id).await;
    patch_vs(
        &carol,
        gid,
        &bob_s,
        &UpdateVoiceStateRequest {
            mute: Some(false),
            ..vreq()
        },
    )
    .await
    .unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::VoiceStateUpdate(v) if v.user_id == bob_id && !v.mute).then_some(())
        })
        .await;

    // move: destination must be a voice channel the target can connect to
    fails(
        patch_vs(
            &alice,
            gid,
            &bob_s,
            &UpdateVoiceStateRequest {
                channel_id: Patch::Set(chan(&g, "general")),
                ..vreq()
            },
        )
        .await,
        400,
    );
    patch_vs(
        &alice,
        gid,
        &bob_s,
        &UpdateVoiceStateRequest {
            channel_id: Patch::Set(vc2),
            ..vreq()
        },
    )
    .await
    .unwrap();
    alice_gw
        .expect(|e| matches!(e, Event::VoiceStateUpdate(v) if v.user_id == bob_id && v.channel_id == Some(vc2)).then_some(()))
        .await;
    assert_eq!(
        srv.state.voice.user_voice_state(bob_id).unwrap().channel_id,
        Some(vc2)
    );

    // disconnect
    patch_vs(
        &alice,
        gid,
        &bob_s,
        &UpdateVoiceStateRequest {
            channel_id: Patch::Clear,
            ..vreq()
        },
    )
    .await
    .unwrap();
    alice_gw
        .expect(|e| {
            matches!(e, Event::VoiceStateUpdate(v) if v.user_id == bob_id && v.channel_id.is_none())
                .then_some(())
        })
        .await;
    assert!(srv.state.voice.user_voice_state(bob_id).is_none());

    // self-disconnect via @me needs no permission
    let mut bob_gw2 = bob.gateway().await;
    join_voice(&mut bob_gw2, bob_id, gid, vc).await;
    patch_vs(
        &bob,
        gid,
        "@me",
        &UpdateVoiceStateRequest {
            channel_id: Patch::Clear,
            ..vreq()
        },
    )
    .await
    .unwrap();
    assert!(srv.state.voice.user_voice_state(bob_id).is_none());

    let log: Vec<AuditLogEntry> = alice.get(routes::GUILD_AUDIT_LOG, &[&gid]).await.unwrap();
    for a in [
        AuditAction::MemberServerMute,
        AuditAction::MemberMove,
        AuditAction::MemberDisconnect,
    ] {
        assert!(log.iter().any(|e| e.action == a), "{a:?}");
    }
    assert_eq!(
        log.iter()
            .filter(|e| e.action == AuditAction::MemberDisconnect)
            .count(),
        1,
        "self-disconnect isn't audited"
    );
}

#[tokio::test]
async fn stage_speakers() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let bob_id = uid(&bob).await;
    let g = make_guild(&alice, "Stage").await;
    let gid = g.guild.id;
    let stage = make_channel(&alice, gid, &channel_req("Town Hall", ChannelKind::Stage))
        .await
        .id;
    join(&alice, &g, &bob).await;
    let mut alice_gw = alice.gateway().await;
    let mut bob_gw = bob.gateway().await;
    join_voice(&mut bob_gw, bob_id, gid, stage).await;
    assert!(srv.state.voice.user_voice_state(bob_id).unwrap().suppress);

    // raise hand
    patch_vs(
        &bob,
        gid,
        "@me",
        &UpdateVoiceStateRequest {
            request_to_speak: Some(true),
            ..vreq()
        },
    )
    .await
    .unwrap();
    alice_gw
        .expect(|e| matches!(e, Event::VoiceStateUpdate(v) if v.user_id == bob_id && v.request_to_speak_at.is_some()).then_some(()))
        .await;
    // can't promote yourself without MUTE_MEMBERS, nor raise others' hands
    missing(
        patch_vs(
            &bob,
            gid,
            "@me",
            &UpdateVoiceStateRequest {
                suppress: Some(false),
                ..vreq()
            },
        )
        .await,
    );
    let alice_id = uid(&alice).await;
    join_voice(&mut alice_gw, alice_id, gid, stage).await;
    fails(
        patch_vs(
            &bob,
            gid,
            &alice_id.to_string(),
            &UpdateVoiceStateRequest {
                request_to_speak: Some(true),
                ..vreq()
            },
        )
        .await,
        403,
    );
    // moderator invites bob to speak
    patch_vs(
        &alice,
        gid,
        &bob_id.to_string(),
        &UpdateVoiceStateRequest {
            suppress: Some(false),
            ..vreq()
        },
    )
    .await
    .unwrap();
    alice_gw
        .expect(|e| matches!(e, Event::VoiceStateUpdate(v) if v.user_id == bob_id && !v.suppress && v.request_to_speak_at.is_none()).then_some(()))
        .await;
    // moving yourself back to the audience is always allowed
    patch_vs(
        &bob,
        gid,
        "@me",
        &UpdateVoiceStateRequest {
            suppress: Some(true),
            ..vreq()
        },
    )
    .await
    .unwrap();
    assert!(srv.state.voice.user_voice_state(bob_id).unwrap().suppress);
    // suppress only applies to stages
    let vc = g
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .unwrap()
        .id;
    join_voice(&mut bob_gw, bob_id, gid, vc).await;
    fails(
        patch_vs(
            &alice,
            gid,
            &bob_id.to_string(),
            &UpdateVoiceStateRequest {
                suppress: Some(false),
                ..vreq()
            },
        )
        .await,
        400,
    );
}
