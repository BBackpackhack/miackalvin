//! End-to-end MLS scenarios against the in-memory [`FakeRelay`].
// Test helpers outside `#[test]` fns (incl. `common`) unwrap freely too.
#![allow(clippy::unwrap_used)]

mod common;

use common::{Conflict, Dev, FakeRelay, body, member_set};
use miackalvin_crypto::CryptoError;
use miackalvin_crypto::session::{E2eeClient, Processed, RejectOutcome, SkipReason};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::ids::{ChannelId, DeviceId, UserId};
use miackalvin_proto::models::Device;
use miackalvin_proto::rest::{ClaimedKeyPackage, MlsQuery};

/// Alice creates a DM with Bob; returns (relay, channel, alice, bob).
fn dm() -> (FakeRelay, ChannelId, Dev, Dev) {
    let mut relay = FakeRelay::new();
    let mut alice = Dev::new(UserId::new());
    let mut bob = Dev::new(UserId::new());
    bob.publish_key_packages(&mut relay, 3);
    alice.publish_key_packages(&mut relay, 3);
    let ch = ChannelId::new();
    alice.client.create_group(ch).unwrap();
    let applied = alice.add_users(&mut relay, ch, &[bob.user()]);
    assert!(applied.own);
    assert_eq!(applied.epoch, 1);
    assert_eq!(applied.changes.added.len(), 1);
    assert_eq!(applied.changes.added[0].device_id, bob.device());
    bob.join(&mut relay, ch);
    (relay, ch, alice, bob)
}

#[test]
fn dm_alice_bob_exchange_messages_with_verified_sender() {
    let (_relay, ch, mut alice, mut bob) = dm();

    assert_eq!(member_set(&alice, ch), member_set(&bob, ch));
    assert_eq!(
        alice.client.epoch(ch).unwrap(),
        bob.client.epoch(ch).unwrap()
    );

    let p = alice.client.encrypt(ch, &body("hi bob")).unwrap();
    assert_eq!(p.sender_device, alice.device());
    assert_eq!(p.group_id.as_slice(), ch.0.as_bytes());
    let d = bob.client.decrypt(&p).unwrap();
    assert_eq!(d.body.content, "hi bob");
    assert_eq!(d.sender_user, alice.user());
    assert_eq!(d.sender_device, alice.device());
    assert_eq!(
        d.sender_identity_key,
        Some(alice.client.identity().public_key())
    );
    assert_eq!(d.channel_id, ch);

    let r = bob.client.encrypt(ch, &body("hi alice")).unwrap();
    let d = alice.client.decrypt(&r).unwrap();
    assert_eq!(d.body.content, "hi alice");
    assert_eq!(d.sender_user, bob.user());

    // Several messages in a row, decrypted out of order.
    let m1 = alice.client.encrypt(ch, &body("one")).unwrap();
    let m2 = alice.client.encrypt(ch, &body("two")).unwrap();
    assert_eq!(bob.client.decrypt(&m2).unwrap().body.content, "two");
    assert_eq!(bob.client.decrypt(&m1).unwrap().body.content, "one");

    // A ciphertext decrypts once (its key is deleted afterwards).
    assert!(matches!(
        bob.client.decrypt(&m1),
        Err(CryptoError::AlreadyDecrypted)
    ));

    // The device can't decrypt its own messages.
    let own = alice.client.encrypt(ch, &body("mine")).unwrap();
    assert!(matches!(
        alice.client.decrypt(&own),
        Err(CryptoError::OwnMessage)
    ));

    // The unauthenticated sender_device field is checked against the MLS credential.
    let mut spoofed = alice.client.encrypt(ch, &body("spoof")).unwrap();
    spoofed.sender_device = DeviceId::new();
    assert!(matches!(
        bob.client.decrypt(&spoofed),
        Err(CryptoError::SenderMismatch { .. })
    ));

    // Epoch field must match the ciphertext header.
    let mut wrong_epoch = alice.client.encrypt(ch, &body("e")).unwrap();
    wrong_epoch.epoch += 1;
    assert!(bob.client.decrypt(&wrong_epoch).is_err());

    // Bit-flipped ciphertext fails.
    let mut tampered = alice.client.encrypt(ch, &body("t")).unwrap();
    let n = tampered.ciphertext.0.len();
    tampered.ciphertext.0[n - 5] ^= 0x40;
    assert!(bob.client.decrypt(&tampered).is_err());

    // Rich body survives the round trip.
    let mut rich = body("with extras");
    rich.mentions = vec![bob.user()];
    rich.reply_to = Some(miackalvin_proto::ids::MessageId::new());
    let p = alice.client.encrypt(ch, &rich).unwrap();
    assert_eq!(bob.client.decrypt(&p).unwrap().body, rich);
}

#[test]
fn group_of_three_users_with_multi_device_and_removal() {
    let mut relay = FakeRelay::new();
    let alice_user = UserId::new();
    let bob_user = UserId::new();
    let carol_user = UserId::new();
    let mut alice = Dev::new(alice_user);
    let mut bob1 = Dev::new(bob_user);
    let mut bob2 = Dev::new(bob_user);
    let mut carol = Dev::new(carol_user);
    for d in [&mut bob1, &mut bob2, &mut carol] {
        d.publish_key_packages(&mut relay, 2);
    }

    let ch = ChannelId::new();
    alice.client.create_group(ch).unwrap();
    let applied = alice.add_users(&mut relay, ch, &[bob_user, carol_user]);
    assert_eq!(
        applied.changes.added.len(),
        3,
        "both of Bob's devices plus Carol"
    );
    for d in [&mut bob1, &mut bob2, &mut carol] {
        d.join(&mut relay, ch);
    }
    let view = member_set(&alice, ch);
    assert_eq!(view.len(), 4);
    for d in [&bob1, &bob2, &carol] {
        assert_eq!(member_set(d, ch), view);
        assert_eq!(d.client.epoch(ch).unwrap(), 1);
    }

    // Everyone decrypts Alice's message.
    let p = alice.client.encrypt(ch, &body("hello all")).unwrap();
    for d in [&mut bob1, &mut bob2, &mut carol] {
        let m = d.client.decrypt(&p).unwrap();
        assert_eq!(m.body.content, "hello all");
        assert_eq!(m.sender_user, alice_user);
    }
    // Bob's second device sends; Bob's first device sees it as from Bob (device 2).
    let p = bob2.client.encrypt(ch, &body("from bob2")).unwrap();
    let m = bob1.client.decrypt(&p).unwrap();
    assert_eq!((m.sender_user, m.sender_device), (bob_user, bob2.device()));
    assert_eq!(alice.client.decrypt(&p).unwrap().body.content, "from bob2");
    assert_eq!(carol.client.decrypt(&p).unwrap().body.content, "from bob2");

    // Alice removes Carol.
    let req = alice.client.remove_user(ch, carol_user).unwrap();
    let applied = alice.commit(&mut relay, ch, req).unwrap();
    assert_eq!(applied.changes.removed.len(), 1);
    assert_eq!(applied.changes.removed[0].user_id, carol_user);
    assert!(applied.welcome.is_none());

    for d in [&mut bob1, &mut bob2] {
        let out = d.sync(&relay, ch);
        let [Processed::Commit(c)] = out.as_slice() else {
            panic!("expected one commit, got {out:?}");
        };
        assert!(!c.self_removed);
        assert_eq!(c.committer.user_id, alice_user);
        assert_eq!(c.changes.removed[0].device_id, carol.device());
        assert_eq!(d.client.members(ch).unwrap().len(), 3);
    }
    let out = carol.sync(&relay, ch);
    let [Processed::Commit(c)] = out.as_slice() else {
        panic!("expected one commit, got {out:?}");
    };
    assert!(c.self_removed);
    assert!(!carol.client.is_member(ch));

    // New messages are unreadable for Carol; remaining members carry on.
    let p = alice.client.encrypt(ch, &body("carol is gone")).unwrap();
    assert!(carol.client.decrypt(&p).is_err());
    assert_eq!(
        bob1.client.decrypt(&p).unwrap().body.content,
        "carol is gone"
    );
    assert_eq!(
        bob2.client.decrypt(&p).unwrap().body.content,
        "carol is gone"
    );
    assert!(matches!(
        carol.client.encrypt(ch, &body("x")),
        Err(CryptoError::NotMember(_))
    ));
    assert!(matches!(
        carol.client.self_update(ch),
        Err(CryptoError::NotMember(_))
    ));

    let p = bob1.client.encrypt(ch, &body("still here")).unwrap();
    assert_eq!(alice.client.decrypt(&p).unwrap().body.content, "still here");
    assert_eq!(bob2.client.decrypt(&p).unwrap().body.content, "still here");
    assert!(carol.client.decrypt(&p).is_err());

    // Removing a single device of a user.
    let req = bob1.client.remove_devices(ch, &[bob2.device()]).unwrap();
    bob1.commit(&mut relay, ch, req).unwrap();
    alice.sync(&relay, ch);
    let out = bob2.sync(&relay, ch);
    assert!(matches!(out.as_slice(), [Processed::Commit(c)] if c.self_removed));
    assert_eq!(member_set(&alice, ch), member_set(&bob1, ch));
    assert_eq!(alice.client.members(ch).unwrap().len(), 2);

    // Carol can now drop the group.
    carol.client.forget_group(ch).unwrap();
    assert!(!carol.client.has_group(ch));
    assert!(carol.client.channels().is_empty());
}

#[test]
fn removal_errors() {
    let (_relay, ch, mut alice, _bob) = dm();
    assert!(matches!(
        alice.client.remove_devices(ch, &[alice.device()]),
        Err(CryptoError::CannotRemoveSelf)
    ));
    assert!(matches!(
        alice.client.remove_user(ch, UserId::new()),
        Err(CryptoError::NothingToRemove)
    ));
    assert!(matches!(
        alice.client.remove_user(ChannelId::new(), UserId::new()),
        Err(CryptoError::UnknownGroup(_))
    ));
}

#[test]
fn concurrent_commits_loser_applies_winner_then_retries() {
    let (mut relay, ch, mut alice, mut bob) = dm();
    let mut carol = Dev::new(UserId::new());
    let mut dave = Dev::new(UserId::new());
    carol.publish_key_packages(&mut relay, 2);
    dave.publish_key_packages(&mut relay, 2);

    // Both race at epoch 1: Alice adds Carol, Bob adds Dave.
    let alice_req = {
        let claimed = relay.claim(&[carol.user()], alice.device());
        alice.client.add_members(ch, &claimed).unwrap()
    };
    let bob_req = {
        let claimed = relay.claim(&[dave.user()], bob.device());
        bob.client.add_members(ch, &claimed).unwrap()
    };
    assert_eq!(alice_req.epoch, Some(1));
    assert_eq!(bob_req.epoch, Some(1));
    // While a commit is in flight, sending is blocked.
    assert!(matches!(
        bob.client.encrypt(ch, &body("x")),
        Err(CryptoError::PendingCommit(_))
    ));
    assert!(bob.client.has_pending_commit(ch));

    alice.commit(&mut relay, ch, alice_req).unwrap();
    assert_eq!(bob.commit(&mut relay, ch, bob_req).unwrap_err(), Conflict);

    // Bob: sync first (applies the winner, discarding his own commit) ...
    let out = bob.sync(&relay, ch);
    let [Processed::Commit(c)] = out.as_slice() else {
        panic!("expected the winning commit, got {out:?}");
    };
    assert!(c.discarded_own_commit);
    assert_eq!(c.changes.added[0].user_id, carol.user());
    // ... then acknowledges the 409 (nothing left to discard) ...
    assert_eq!(
        bob.client.on_commit_rejected(ch).unwrap(),
        RejectOutcome::NothingPending
    );
    // ... and retries with a fresh claim.
    bob.add_users(&mut relay, ch, &[dave.user()]);
    alice.sync(&relay, ch);
    carol.join(&mut relay, ch);
    dave.join(&mut relay, ch);

    let view = member_set(&alice, ch);
    assert_eq!(view.len(), 4);
    for d in [&bob, &carol, &dave] {
        assert_eq!(member_set(d, ch), view);
        assert_eq!(d.client.epoch(ch).unwrap(), 3);
    }
    let p = dave.client.encrypt(ch, &body("hi from dave")).unwrap();
    for d in [&mut alice, &mut bob, &mut carol] {
        assert_eq!(d.client.decrypt(&p).unwrap().body.content, "hi from dave");
    }

    // Second race, other order of handling: reject first, then sync.
    let a = alice.client.self_update(ch).unwrap();
    let b = bob.client.self_update(ch).unwrap();
    alice.commit(&mut relay, ch, a).unwrap();
    assert_eq!(bob.commit(&mut relay, ch, b).unwrap_err(), Conflict);
    assert_eq!(
        bob.client.on_commit_rejected(ch).unwrap(),
        RejectOutcome::RetryAfterSync
    );
    let out = bob.sync(&relay, ch);
    assert!(matches!(out.as_slice(), [Processed::Commit(c)] if !c.discarded_own_commit));
    let b = bob.client.self_update(ch).unwrap();
    bob.commit(&mut relay, ch, b).unwrap();
    for d in [&mut alice, &mut carol, &mut dave] {
        d.sync(&relay, ch);
    }
    assert_eq!(relay.server_epoch(ch), 5);
    let p = bob.client.encrypt(ch, &body("converged")).unwrap();
    for d in [&mut alice, &mut carol, &mut dave] {
        assert_eq!(d.client.epoch(ch).unwrap(), 5);
        assert_eq!(d.client.decrypt(&p).unwrap().body.content, "converged");
    }
}

#[test]
fn group_creation_race_loser_discards_and_joins_winner() {
    let mut relay = FakeRelay::new();
    let mut alice = Dev::new(UserId::new());
    let mut bob = Dev::new(UserId::new());
    alice.publish_key_packages(&mut relay, 2);
    bob.publish_key_packages(&mut relay, 2);
    let ch = ChannelId::new();

    // Both devices think they are first and create the DM group locally.
    alice.client.create_group(ch).unwrap();
    bob.client.create_group(ch).unwrap();
    let a = alice
        .client
        .add_members(ch, &relay.claim(&[bob.user()], alice.device()))
        .unwrap();
    let b = bob
        .client
        .add_members(ch, &relay.claim(&[alice.user()], bob.device()))
        .unwrap();
    alice.commit(&mut relay, ch, a).unwrap();
    assert_eq!(bob.commit(&mut relay, ch, b).unwrap_err(), Conflict);

    let out = bob.sync(&relay, ch);
    assert!(
        matches!(
            out.as_slice(),
            [Processed::Skipped {
                reason: SkipReason::LostCreationRace,
                ..
            }]
        ),
        "{out:?}"
    );
    assert!(!bob.client.has_group(ch));
    bob.join(&mut relay, ch);
    assert_eq!(member_set(&alice, ch), member_set(&bob, ch));
    let p = bob
        .client
        .encrypt(ch, &body("we're in alice's group"))
        .unwrap();
    assert_eq!(
        alice.client.decrypt(&p).unwrap().body.content,
        "we're in alice's group"
    );

    // Variant: the loser handles the 409 before syncing.
    let ch2 = ChannelId::new();
    alice.publish_key_packages(&mut relay, 1);
    bob.publish_key_packages(&mut relay, 1);
    alice.client.create_group(ch2).unwrap();
    bob.client.create_group(ch2).unwrap();
    let a = alice
        .client
        .add_members(ch2, &relay.claim(&[bob.user()], alice.device()))
        .unwrap();
    let b = bob
        .client
        .add_members(ch2, &relay.claim(&[alice.user()], bob.device()))
        .unwrap();
    alice.commit(&mut relay, ch2, a).unwrap();
    assert_eq!(bob.commit(&mut relay, ch2, b).unwrap_err(), Conflict);
    assert_eq!(
        bob.client.on_commit_rejected(ch2).unwrap(),
        RejectOutcome::GroupDiscarded
    );
    assert!(!bob.client.has_group(ch2));
    bob.join(&mut relay, ch2);
    let p = alice.client.encrypt(ch2, &body("ok")).unwrap();
    assert_eq!(bob.client.decrypt(&p).unwrap().body.content, "ok");
}

#[test]
fn late_joiner_cannot_read_earlier_messages_but_reads_new_ones() {
    let (mut relay, ch, mut alice, mut bob) = dm();
    let before = alice.client.encrypt(ch, &body("before carol")).unwrap();
    assert_eq!(
        bob.client.decrypt(&before).unwrap().body.content,
        "before carol"
    );
    // Sent in epoch 1 but Bob only reads it after the next commit: still
    // decryptable thanks to the retained past-epoch window.
    let delayed = alice.client.encrypt(ch, &body("delayed")).unwrap();

    let mut carol = Dev::new(UserId::new());
    carol.publish_key_packages(&mut relay, 1);
    alice.add_users(&mut relay, ch, &[carol.user()]);
    carol.join(&mut relay, ch);
    bob.sync(&relay, ch);
    assert_eq!(carol.client.epoch(ch).unwrap(), 2);

    let err = carol.client.decrypt(&before).unwrap_err();
    assert!(
        matches!(err, CryptoError::EpochUnavailable { epoch: 1, .. }),
        "{err:?}"
    );
    assert_eq!(
        bob.client.decrypt(&delayed).unwrap().body.content,
        "delayed"
    );

    let after = alice.client.encrypt(ch, &body("welcome carol")).unwrap();
    assert_eq!(
        carol.client.decrypt(&after).unwrap().body.content,
        "welcome carol"
    );
    assert_eq!(
        bob.client.decrypt(&after).unwrap().body.content,
        "welcome carol"
    );
}

#[test]
fn message_from_future_epoch_asks_for_sync() {
    let (mut relay, ch, mut alice, mut bob) = dm();
    let req = alice.client.self_update(ch).unwrap();
    alice.commit(&mut relay, ch, req).unwrap();
    let p = alice.client.encrypt(ch, &body("new epoch")).unwrap();
    assert!(matches!(
        bob.client.decrypt(&p),
        Err(CryptoError::FutureEpoch {
            current: 1,
            message: 2,
            ..
        })
    ));
    bob.sync(&relay, ch);
    assert_eq!(bob.client.decrypt(&p).unwrap().body.content, "new epoch");
}

#[test]
fn snapshot_roundtrip_preserves_working_state() {
    let (mut relay, ch, mut alice, mut bob) = dm();
    let p = alice.client.encrypt(ch, &body("pre-snapshot")).unwrap();
    bob.client.decrypt(&p).unwrap();

    // A pending commit survives the snapshot too.
    let pending = alice.client.self_update(ch).unwrap();
    assert!(alice.client.needs_persist());
    let alice_snap = alice.client.export_snapshot().unwrap();
    alice.client.mark_persisted();
    assert!(!alice.client.needs_persist());
    let bob_snap = bob.client.export_snapshot().unwrap();
    let alice_ids = (
        alice.user(),
        alice.device(),
        alice.client.identity().public_key(),
    );

    alice.client = E2eeClient::import_snapshot(&alice_snap).unwrap();
    bob.client = E2eeClient::import_snapshot(&bob_snap).unwrap();
    assert!(!bob.client.needs_persist());
    assert_eq!(
        (
            alice.user(),
            alice.device(),
            alice.client.identity().public_key()
        ),
        alice_ids
    );
    assert!(alice.client.has_pending_commit(ch));
    assert_eq!(alice.client.channels(), vec![ch]);

    alice.commit(&mut relay, ch, pending).unwrap();
    bob.sync(&relay, ch);
    assert_eq!(bob.client.epoch(ch).unwrap(), 2);

    let p = alice.client.encrypt(ch, &body("post-restore")).unwrap();
    assert_eq!(bob.client.decrypt(&p).unwrap().body.content, "post-restore");
    let r = bob.client.encrypt(ch, &body("reply")).unwrap();
    assert_eq!(alice.client.decrypt(&r).unwrap().body.content, "reply");

    // Restored client can still join new groups with its stored key packages.
    let ch2 = ChannelId::new();
    let mut carol = Dev::new(UserId::new());
    carol.client.create_group(ch2).unwrap();
    let claimed = relay.claim(&[alice.user()], carol.device());
    assert_eq!(claimed.len(), 1);
    let req = carol.client.add_members(ch2, &claimed).unwrap();
    carol.commit(&mut relay, ch2, req).unwrap();
    alice.join(&mut relay, ch2);
    let p = carol
        .client
        .encrypt(ch2, &body("hello restored alice"))
        .unwrap();
    assert_eq!(
        alice.client.decrypt(&p).unwrap().body.content,
        "hello restored alice"
    );

    // Garbage is rejected.
    assert!(E2eeClient::import_snapshot(b"nope").is_err());
    let mut corrupt = alice.client.export_snapshot().unwrap().to_vec();
    corrupt.truncate(corrupt.len() / 2);
    assert!(E2eeClient::import_snapshot(&corrupt).is_err());
}

#[test]
fn key_package_with_mismatched_identity_is_rejected() {
    let mut relay = FakeRelay::new();
    let mut alice = Dev::new(UserId::new());
    let mut bob = Dev::new(UserId::new());
    let carol = Dev::new(UserId::new());
    bob.publish_key_packages(&mut relay, 1);
    let ch = ChannelId::new();
    alice.client.create_group(ch).unwrap();
    let bob_kp = relay.claim(&[bob.user()], alice.device()).remove(0);

    // Server claims Bob's key package belongs to Carol's device.
    let forged = ClaimedKeyPackage {
        user_id: carol.user(),
        device_id: carol.device(),
        key_package: bob_kp.key_package.clone(),
    };
    assert!(matches!(
        alice.client.add_members(ch, &[forged]),
        Err(CryptoError::IdentityMismatch { .. })
    ));
    // Right user, wrong device.
    let forged = ClaimedKeyPackage {
        device_id: DeviceId::new(),
        ..bob_kp.clone()
    };
    assert!(matches!(
        alice.client.add_members(ch, &[forged]),
        Err(CryptoError::IdentityMismatch { .. })
    ));
    // Garbage.
    let garbage = ClaimedKeyPackage {
        key_package: Bytes(vec![0, 1, 0, 5, 1, 2, 3]),
        ..bob_kp.clone()
    };
    assert!(alice.client.add_members(ch, &[garbage]).is_err());
    // Duplicate entries.
    assert!(matches!(
        alice
            .client
            .add_members(ch, &[bob_kp.clone(), bob_kp.clone()]),
        Err(CryptoError::AlreadyMember(_))
    ));

    // Pinned to registered identity keys.
    let info = alice
        .client
        .inspect_key_package(bob_kp.key_package.as_slice())
        .unwrap();
    assert_eq!(info.identity_key, bob.client.identity().public_key());
    let record = |identity_key: [u8; 32]| Device {
        id: bob.device(),
        user_id: bob.user(),
        name: "bob's laptop".into(),
        identity_key: Bytes(identity_key.to_vec()),
        cross_signature: None,
        created_at: chrono::Utc::now(),
        last_seen_at: None,
    };
    assert!(matches!(
        alice
            .client
            .add_members_pinned(ch, std::slice::from_ref(&bob_kp), &[record([9u8; 32])]),
        Err(CryptoError::IdentityKeyMismatch(_))
    ));
    assert!(matches!(
        alice
            .client
            .add_members_pinned(ch, std::slice::from_ref(&bob_kp), &[]),
        Err(CryptoError::UnknownDevice(_))
    ));
    // Nothing was staged by the failed attempts.
    assert!(!alice.client.has_pending_commit(ch));
    let req = alice
        .client
        .add_members_pinned(
            ch,
            std::slice::from_ref(&bob_kp),
            &[record(bob.client.identity().public_key())],
        )
        .unwrap();
    alice.commit(&mut relay, ch, req).unwrap();
    bob.join(&mut relay, ch);

    // Already a member now.
    bob.publish_key_packages(&mut relay, 1);
    let again = relay.claim(&[bob.user()], alice.device());
    assert!(matches!(
        alice.client.add_members(ch, &again),
        Err(CryptoError::AlreadyMember(_))
    ));
}

#[test]
fn reprocessing_is_idempotent_and_ordering_is_enforced() {
    let (mut relay, ch, mut alice, mut bob) = dm();
    let r1 = alice.client.self_update(ch).unwrap();
    alice.commit(&mut relay, ch, r1).unwrap();
    let r2 = alice.client.self_update(ch).unwrap();
    alice.commit(&mut relay, ch, r2).unwrap();
    let log = relay.fetch(ch, &MlsQuery::default());
    let (first, second) = (&log[1], &log[2]);

    // Out of order → FutureEpoch, then in order works.
    assert!(matches!(
        bob.client.process_envelope(second),
        Err(CryptoError::FutureEpoch { .. })
    ));
    assert!(matches!(
        bob.client.process_envelope(first).unwrap(),
        Processed::Commit(_)
    ));
    assert!(matches!(
        bob.client.process_envelope(second).unwrap(),
        Processed::Commit(_)
    ));
    // Replays are no-ops.
    for env in &log {
        assert!(matches!(
            bob.client.process_envelope(env).unwrap(),
            Processed::Skipped {
                reason: SkipReason::AlreadyApplied,
                ..
            }
        ));
    }
    assert_eq!(bob.client.epoch(ch).unwrap(), 3);
    assert_eq!(bob.client.last_seq(ch), Some(second.seq));

    // Handshakes for a group we don't have are skipped, not errors.
    let mut stranger = Dev::new(UserId::new());
    assert!(matches!(
        stranger.client.process_envelope(first).unwrap(),
        Processed::Skipped {
            reason: SkipReason::UnknownGroup,
            ..
        }
    ));

    // Re-delivered welcome: key package already consumed.
    let mut carol = Dev::new(UserId::new());
    carol.publish_key_packages(&mut relay, 1);
    let claimed = relay.claim(&[carol.user()], alice.device());
    let req = alice.client.add_members(ch, &claimed).unwrap();
    let resp = relay.post(ch, alice.device(), req).unwrap();
    let applied = alice.client.on_commit_accepted(ch, resp.seq).unwrap();
    let welcome = applied.welcome.unwrap();
    assert_eq!(welcome.recipients, vec![carol.device()]);
    relay.post(ch, alice.device(), welcome).unwrap();
    let envs = relay.take_welcomes(carol.device());
    let Processed::Joined(j) = carol.client.process_envelope(&envs[0]).unwrap() else {
        panic!("expected join");
    };
    assert_eq!(j.resume_after_seq, resp.seq);
    assert_eq!(j.inviter.device_id, alice.device());
    assert_eq!(j.members.len(), 3);
    // Re-delivered while we are in the group: refused before it is opened.
    assert!(matches!(
        carol.client.process_envelope(&envs[0]).unwrap(),
        Processed::Skipped {
            reason: SkipReason::AlreadyMember,
            ..
        }
    ));
    // Carol's first sync has nothing to do (resume point is the adding commit).
    assert!(carol.sync(&relay, ch).is_empty());
    // A welcome for someone else is not for us.
    let mut dave = Dev::new(UserId::new());
    assert!(matches!(
        dave.client.process_envelope(&envs[0]).unwrap(),
        Processed::Skipped {
            reason: SkipReason::NoMatchingKeyPackage,
            ..
        }
    ));
}

#[test]
fn lost_post_response_is_recovered_from_the_log() {
    let mut relay = FakeRelay::new();
    let mut alice = Dev::new(UserId::new());
    let mut bob = Dev::new(UserId::new());
    bob.publish_key_packages(&mut relay, 1);
    let ch = ChannelId::new();
    alice.client.create_group(ch).unwrap();
    let req = alice
        .client
        .add_members(ch, &relay.claim(&[bob.user()], alice.device()))
        .unwrap();
    // The server accepted it but the response never arrived.
    relay.post(ch, alice.device(), req).unwrap();

    let out = alice.sync(&relay, ch);
    let [Processed::Commit(c)] = out.as_slice() else {
        panic!("expected own commit, got {out:?}");
    };
    assert!(c.own);
    let welcome = c.welcome.clone().expect("welcome to post");
    relay.post(ch, alice.device(), welcome).unwrap();
    bob.join(&mut relay, ch);
    let p = alice.client.encrypt(ch, &body("recovered")).unwrap();
    assert_eq!(bob.client.decrypt(&p).unwrap().body.content, "recovered");
    assert_eq!(
        alice.client.on_commit_rejected(ch).unwrap(),
        RejectOutcome::NothingPending
    );
}

#[test]
fn api_misuse_errors() {
    let (_relay, ch, mut alice, _bob) = dm();
    assert!(matches!(
        alice.client.create_group(ch),
        Err(CryptoError::GroupExists(_))
    ));
    assert!(matches!(
        alice.client.on_commit_accepted(ch, 99),
        Err(CryptoError::NoPendingCommit(_))
    ));
    let other = ChannelId::new();
    assert!(matches!(
        alice.client.encrypt(other, &body("x")),
        Err(CryptoError::UnknownGroup(_))
    ));
    assert!(matches!(
        alice.client.epoch(other),
        Err(CryptoError::UnknownGroup(_))
    ));
    assert!(alice.client.add_members(ch, &[]).is_err());
    let req = alice.client.self_update(ch).unwrap();
    assert!(matches!(
        alice.client.self_update(ch),
        Err(CryptoError::PendingCommit(_))
    ));
    drop(req);
    assert_eq!(
        alice.client.on_commit_rejected(ch).unwrap(),
        RejectOutcome::RetryAfterSync
    );
    assert!(alice.client.encrypt(ch, &body("unblocked")).is_ok());
}

/// Audit 2026-12 (E2EE-03): a malicious server holds everyone's key packages,
/// so it can build its own group under a channel's id and send a member a
/// welcome for it. That welcome must not replace a group the member is in.
#[test]
fn forged_welcome_cannot_replace_an_active_group() {
    let (mut relay, ch, mut alice, mut bob) = dm();
    let before = member_set(&bob, ch);
    let epoch = bob.client.epoch(ch).unwrap();

    // "Mallory" is a device the server made up, even claiming Alice's user id.
    let mut mallory = Dev::new(alice.user());
    mallory.client.create_group(ch).unwrap();
    let claimed = relay.claim(&[bob.user()], mallory.device());
    assert_eq!(claimed.len(), 1, "bob has spare key packages");
    mallory.client.add_members(ch, &claimed).unwrap();
    let welcome = mallory
        .client
        .on_commit_accepted(ch, 1_000)
        .unwrap()
        .welcome
        .expect("welcome for bob");
    let env = miackalvin_proto::models::MlsEnvelope {
        seq: 1_001,
        group_id: Bytes(ch.0.as_bytes().to_vec()),
        sender_device: mallory.device(),
        kind: welcome.kind,
        payload: welcome.payload.clone(),
        created_at: chrono::Utc::now(),
    };
    match bob.client.process_envelope(&env).unwrap() {
        Processed::Skipped {
            reason: SkipReason::AlreadyMember,
            ..
        } => {}
        other => panic!("forged welcome accepted: {other:?}"),
    }
    assert_eq!(member_set(&bob, ch), before);
    assert_eq!(bob.client.epoch(ch).unwrap(), epoch);
    // The real conversation still works in both directions.
    let p = alice.client.encrypt(ch, &body("still us")).unwrap();
    assert_eq!(bob.client.decrypt(&p).unwrap().body.content, "still us");
    let p = bob.client.encrypt(ch, &body("yes")).unwrap();
    assert_eq!(alice.client.decrypt(&p).unwrap().body.content, "yes");

    // Once Bob has actually been removed, a welcome (re-add) is accepted again.
    let removed = alice.client.remove_user(ch, bob.user()).unwrap();
    alice
        .commit(&mut relay, ch, removed)
        .expect("remove accepted");
    bob.sync(&relay, ch);
    assert!(!bob.client.is_member(ch));
    match bob.client.process_envelope(&env).unwrap() {
        Processed::Joined(j) => assert_eq!(j.channel_id, ch),
        other => panic!("welcome after removal not accepted: {other:?}"),
    }
}
