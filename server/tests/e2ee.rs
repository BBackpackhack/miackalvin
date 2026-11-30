//! E2EE relay: devices, cross-signing, key packages, ordered MLS envelopes,
//! welcomes and key backup. Payloads are opaque to the server.
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{join, make_channel, make_role, uid};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

async fn login(srv: &TestServer, username: &str) -> Client {
    let r: LoginResponse = srv
        .client()
        .post(
            routes::AUTH_LOGIN,
            &[],
            &LoginRequest {
                username: username.into(),
                password: "correct horse battery".into(),
                device_name: "second".into(),
            },
        )
        .await
        .unwrap();
    let LoginResponse::Success(s) = r else {
        panic!("unexpected mfa")
    };
    let mut c = srv.client();
    c.token = Some(s.token);
    c
}

async fn register(c: &Client, name: &str, seed: u8) -> Device {
    c.post(
        routes::E2EE_DEVICES,
        &[],
        &RegisterDeviceRequest {
            name: name.into(),
            identity_key: Bytes(vec![seed; 32]),
            cross_signature: None,
        },
    )
    .await
    .unwrap()
}

async fn upload_kps(c: &Client, n: usize, tag: u8) -> Res<KeyPackageCount> {
    c.post(
        routes::E2EE_KEY_PACKAGES,
        &[],
        &UploadKeyPackagesRequest {
            key_packages: (0..n).map(|i| Bytes(vec![tag, i as u8, 0xAB])).collect(),
        },
    )
    .await
}

#[tokio::test]
async fn devices_cross_signing_and_key_packages() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Shared").await;
    join(&alice, &g, &bob).await;
    let (alice_id, bob_id) = (uid(&alice).await, uid(&bob).await);
    let mut bgw = bob.gateway().await;

    // no device yet
    assert_eq!(status(upload_kps(&alice, 1, 1).await), 400);
    assert_eq!(
        status(
            alice
                .get::<KeyPackageCount>(routes::E2EE_KEY_PACKAGES, &[])
                .await
        ),
        400
    );
    let bad = RegisterDeviceRequest {
        name: "laptop".into(),
        identity_key: Bytes(vec![1; 31]),
        cross_signature: None,
    };
    assert_eq!(
        status(
            alice
                .post::<Device, _>(routes::E2EE_DEVICES, &[], &bad)
                .await
        ),
        400
    );

    let d1 = register(&alice, "laptop", 1).await;
    bgw.expect(|e| {
        matches!(e, Event::DeviceListUpdate { user_id } if *user_id == alice_id).then_some(())
    })
    .await;
    // one device per session
    assert_eq!(
        status(
            alice
                .post::<Device, _>(
                    routes::E2EE_DEVICES,
                    &[],
                    &RegisterDeviceRequest {
                        name: "again".into(),
                        identity_key: Bytes(vec![9; 32]),
                        cross_signature: None,
                    }
                )
                .await
        ),
        409
    );
    let sessions: Vec<SessionInfo> = alice.get(routes::AUTH_SESSIONS, &[]).await.unwrap();
    assert_eq!(
        sessions.iter().find(|s| s.current).unwrap().device_id,
        Some(d1.id)
    );

    // rename: own devices only, validated
    let renamed: Device = alice
        .patch(
            routes::E2EE_DEVICE,
            &[&d1.id],
            &UpdateDeviceRequest {
                name: "work laptop".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.name, "work laptop");
    assert_eq!(renamed.identity_key, d1.identity_key);
    bgw.expect(|e| {
        matches!(e, Event::DeviceListUpdate { user_id } if *user_id == alice_id).then_some(())
    })
    .await;
    assert_eq!(
        status(
            bob.patch::<Device, _>(
                routes::E2EE_DEVICE,
                &[&d1.id],
                &UpdateDeviceRequest {
                    name: "pwned".into()
                }
            )
            .await
        ),
        404,
        "someone else's device"
    );
    assert_eq!(
        status(
            alice
                .patch::<Device, _>(
                    routes::E2EE_DEVICE,
                    &[&d1.id],
                    &UpdateDeviceRequest { name: " ".into() }
                )
                .await
        ),
        400
    );

    // visibility of device lists
    let seen: Vec<Device> = bob.get(routes::USER_DEVICES, &[&alice_id]).await.unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].identity_key, Bytes(vec![1; 32]));
    assert_eq!(
        status(
            carol
                .get::<Vec<Device>>(routes::USER_DEVICES, &[&alice_id])
                .await
        ),
        404
    );

    // key packages
    assert_eq!(upload_kps(&alice, 3, 1).await.unwrap().count, 3);
    assert_eq!(
        alice
            .get::<KeyPackageCount>(routes::E2EE_KEY_PACKAGES, &[])
            .await
            .unwrap()
            .count,
        3
    );
    let huge = UploadKeyPackagesRequest {
        key_packages: vec![Bytes(vec![0; 16 * 1024 + 1])],
    };
    assert_eq!(
        status(
            alice
                .post::<KeyPackageCount, _>(routes::E2EE_KEY_PACKAGES, &[], &huge)
                .await
        ),
        400
    );
    assert_eq!(
        status(upload_kps(&alice, 98, 2).await),
        400,
        "100 per device cap"
    );

    // a second device for alice (new session)
    let alice2 = login(&srv, "alice").await;
    let d2 = register(&alice2, "phone", 2).await;
    upload_kps(&alice2, 2, 7).await.unwrap();

    // claim: one package per live device, deleted on claim
    let claimed: Vec<ClaimedKeyPackage> = bob
        .post(
            routes::E2EE_KEY_PACKAGES_CLAIM,
            &[],
            &ClaimKeyPackagesRequest {
                users: vec![alice_id],
            },
        )
        .await
        .unwrap();
    assert_eq!(claimed.len(), 2);
    let mut devs: Vec<DeviceId> = claimed.iter().map(|c| c.device_id).collect();
    devs.sort();
    let mut want = vec![d1.id, d2.id];
    want.sort();
    assert_eq!(devs, want);
    let from_d1 = claimed.iter().find(|c| c.device_id == d1.id).unwrap();
    assert_eq!(
        from_d1.key_package,
        Bytes(vec![1, 0, 0xAB]),
        "oldest first, bytes untouched"
    );
    assert_eq!(
        alice
            .get::<KeyPackageCount>(routes::E2EE_KEY_PACKAGES, &[])
            .await
            .unwrap()
            .count,
        2
    );
    assert_eq!(
        status(
            carol
                .post::<Vec<ClaimedKeyPackage>, _>(
                    routes::E2EE_KEY_PACKAGES_CLAIM,
                    &[],
                    &ClaimKeyPackagesRequest {
                        users: vec![alice_id]
                    }
                )
                .await
        ),
        404
    );
    // claiming your own other devices never returns the requesting device
    let own: Vec<ClaimedKeyPackage> = alice
        .post(
            routes::E2EE_KEY_PACKAGES_CLAIM,
            &[],
            &ClaimKeyPackagesRequest {
                users: vec![alice_id],
            },
        )
        .await
        .unwrap();
    assert_eq!(
        own.iter().map(|c| c.device_id).collect::<Vec<_>>(),
        vec![d2.id]
    );

    // cross-signing
    let xs = SetCrossSigningRequest {
        master_key: Bytes(vec![5; 32]),
        device_signatures: vec![(d1.id, Bytes(vec![6; 64]))],
    };
    alice
        .put::<(), _>(routes::E2EE_CROSS_SIGNING, &[], &xs)
        .await
        .unwrap();
    let k: CrossSigningKey = bob
        .get(routes::USER_CROSS_SIGNING, &[&alice_id])
        .await
        .unwrap();
    assert_eq!(k.master_key, Bytes(vec![5; 32]));
    let seen: Vec<Device> = bob.get(routes::USER_DEVICES, &[&alice_id]).await.unwrap();
    assert_eq!(
        seen.iter().find(|d| d.id == d1.id).unwrap().cross_signature,
        Some(Bytes(vec![6; 64]))
    );
    assert_eq!(
        status(
            carol
                .get::<CrossSigningKey>(routes::USER_CROSS_SIGNING, &[&alice_id])
                .await
        ),
        404
    );
    assert_eq!(
        status(
            bob.get::<CrossSigningKey>(routes::USER_CROSS_SIGNING, &[&bob_id])
                .await
        ),
        404
    );
    let foreign = SetCrossSigningRequest {
        master_key: Bytes(vec![5; 32]),
        device_signatures: vec![(DeviceId::new(), Bytes(vec![6; 64]))],
    };
    assert_eq!(
        status(
            alice
                .put::<(), _>(routes::E2EE_CROSS_SIGNING, &[], &foreign)
                .await
        ),
        400
    );

    // revoking a device
    assert_eq!(
        status(bob.delete(routes::E2EE_DEVICE, &[&d2.id]).await),
        404
    );
    alice.delete(routes::E2EE_DEVICE, &[&d2.id]).await.unwrap();
    assert_eq!(
        bob.get::<Vec<Device>>(routes::USER_DEVICES, &[&alice_id])
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        status(
            alice2
                .get::<KeyPackageCount>(routes::E2EE_KEY_PACKAGES, &[])
                .await
        ),
        400,
        "session unbound"
    );
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mls_key_packages WHERE device_id = $1")
            .bind(d2.id.0)
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
    assert_eq!(left, 0);
    let after: Vec<ClaimedKeyPackage> = bob
        .post(
            routes::E2EE_KEY_PACKAGES_CLAIM,
            &[],
            &ClaimKeyPackagesRequest {
                users: vec![alice_id],
            },
        )
        .await
        .unwrap();
    assert!(after.iter().all(|c| c.device_id == d1.id));
}

fn post(
    kind: MlsEnvelopeKind,
    payload: &[u8],
    epoch: Option<u64>,
    recipients: Vec<DeviceId>,
) -> PostMlsRequest {
    PostMlsRequest {
        kind,
        payload: Bytes(payload.to_vec()),
        epoch,
        recipients,
    }
}

#[tokio::test]
async fn mls_relay_orders_commits_and_routes_welcomes() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let (alice_id, bob_id, carol_id) = (uid(&alice).await, uid(&bob).await, uid(&carol).await);
    let dm = make_dm(&srv, alice_id, bob_id, true).await;
    let plain = make_dm(&srv, alice_id, carol_id, false).await;
    let da = register(&alice, "a", 1).await;
    let db_ = register(&bob, "b", 2).await;
    let dc = register(&carol, "c", 3).await;
    let mut bgw = bob.gateway().await;

    // no device / not visible / not encrypted
    let anon_dev = srv.user("dave").await;
    assert_eq!(
        status(
            anon_dev
                .post::<PostMlsResponse, _>(
                    routes::E2EE_GROUP_MESSAGES,
                    &[&dm],
                    &post(MlsEnvelopeKind::Handshake, b"x", Some(0), vec![])
                )
                .await
        ),
        404
    );
    assert_eq!(
        status(
            carol
                .get::<Vec<MlsEnvelope>>(routes::E2EE_GROUP_MESSAGES, &[&dm])
                .await
        ),
        404
    );
    assert_eq!(
        status(
            alice
                .get::<Vec<MlsEnvelope>>(routes::E2EE_GROUP_MESSAGES, &[&plain])
                .await
        ),
        400
    );

    // commits: epoch must match; first wins
    let commit0: &[u8] = b"\x00\x01opaque-commit-epoch0\xff";
    let r: PostMlsResponse = alice
        .post(
            routes::E2EE_GROUP_MESSAGES,
            &[&dm],
            &post(MlsEnvelopeKind::Handshake, commit0, Some(0), vec![]),
        )
        .await
        .unwrap();
    assert_eq!(r.seq, 1);
    let env = bgw
        .expect(|e| match e {
            Event::MlsMessage(m) => Some(m.clone()),
            _ => None,
        })
        .await;
    assert_eq!((env.seq, env.payload.as_slice()), (1, commit0));
    assert_eq!(env.sender_device, da.id);
    assert_eq!(env.group_id.as_slice(), dm.0.as_bytes());
    let stale = bob
        .post::<PostMlsResponse, _>(
            routes::E2EE_GROUP_MESSAGES,
            &[&dm],
            &post(MlsEnvelopeKind::Handshake, b"late", Some(0), vec![]),
        )
        .await;
    assert_eq!(status(stale), 409);
    assert_eq!(
        status(
            bob.post::<PostMlsResponse, _>(
                routes::E2EE_GROUP_MESSAGES,
                &[&dm],
                &post(MlsEnvelopeKind::Handshake, b"x", None, vec![])
            )
            .await
        ),
        400
    );
    let r: PostMlsResponse = bob
        .post(
            routes::E2EE_GROUP_MESSAGES,
            &[&dm],
            &post(MlsEnvelopeKind::Handshake, b"commit1", Some(1), vec![]),
        )
        .await
        .unwrap();
    assert_eq!(r.seq, 2);

    // welcomes share the counter; only valid member devices may receive them
    let welcome = b"MKW1\0\0\0\0\0\0\0\x02welcome-bytes";
    let r: PostMlsResponse = alice
        .post(
            routes::E2EE_GROUP_MESSAGES,
            &[&dm],
            &post(MlsEnvelopeKind::Welcome, welcome, None, vec![db_.id]),
        )
        .await
        .unwrap();
    assert_eq!(r.seq, 3);
    assert_eq!(
        status(
            alice
                .post::<PostMlsResponse, _>(
                    routes::E2EE_GROUP_MESSAGES,
                    &[&dm],
                    &post(MlsEnvelopeKind::Welcome, welcome, None, vec![dc.id])
                )
                .await
        ),
        400,
        "carol isn't in the channel"
    );
    assert_eq!(
        status(
            alice
                .post::<PostMlsResponse, _>(
                    routes::E2EE_GROUP_MESSAGES,
                    &[&dm],
                    &post(MlsEnvelopeKind::Welcome, welcome, None, vec![])
                )
                .await
        ),
        400
    );
    let r: PostMlsResponse = alice
        .post(
            routes::E2EE_GROUP_MESSAGES,
            &[&dm],
            &post(MlsEnvelopeKind::GroupInfo, b"gi", None, vec![]),
        )
        .await
        .unwrap();
    assert_eq!(r.seq, 4);

    // history: welcomes only for their recipient devices
    let a: Vec<MlsEnvelope> = alice
        .get(routes::E2EE_GROUP_MESSAGES, &[&dm])
        .await
        .unwrap();
    assert_eq!(a.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2, 4]);
    let b: Vec<MlsEnvelope> = bob.get(routes::E2EE_GROUP_MESSAGES, &[&dm]).await.unwrap();
    assert_eq!(
        b.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    let b2: Vec<MlsEnvelope> = bob
        .get_q(
            routes::E2EE_GROUP_MESSAGES,
            &[&dm],
            &MlsQuery {
                after_seq: 2,
                limit: Some(1),
            },
        )
        .await
        .unwrap();
    assert_eq!(b2.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![3]);
    let w: Vec<MlsEnvelope> = bob.get(routes::E2EE_WELCOMES, &[]).await.unwrap();
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].payload.as_slice(), welcome);
    assert!(
        alice
            .get::<Vec<MlsEnvelope>>(routes::E2EE_WELCOMES, &[])
            .await
            .unwrap()
            .is_empty()
    );

    // the server stored the bytes verbatim
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT payload FROM mls_messages WHERE channel_id = $1 AND seq = 1")
            .bind(dm.0)
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
    assert_eq!(stored, commit0);

    // concurrent commits for the same epoch: exactly one wins
    let attempts = (0..6u8).map(|i| {
        let c = if i % 2 == 0 {
            alice.clone()
        } else {
            bob.clone()
        };
        async move {
            c.post::<PostMlsResponse, _>(
                routes::E2EE_GROUP_MESSAGES,
                &[&dm],
                &post(MlsEnvelopeKind::Handshake, &[i], Some(2), vec![]),
            )
            .await
        }
    });
    let results = futures::future::join_all(attempts).await;
    let mut ok = 0;
    let mut conflicts = 0;
    for res in results {
        match res {
            Ok(r) => {
                ok += 1;
                assert_eq!(r.seq, 5);
            }
            Err(f) if f.status == 409 => conflicts += 1,
            Err(f) => panic!("{f:?}"),
        }
    }
    assert_eq!((ok, conflicts), (1, 5));
    let (epoch, next): (i64, i64) =
        sqlx::query_as("SELECT epoch, next_seq FROM mls_groups WHERE channel_id = $1")
            .bind(dm.0)
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
    assert_eq!((epoch, next), (3, 6));
}

#[tokio::test]
async fn key_backup() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    assert_eq!(
        status(alice.get::<KeyBackup>(routes::E2EE_BACKUP, &[]).await),
        404
    );
    let req = PutKeyBackupRequest {
        version: 2,
        kdf_params: serde_json::json!({"alg": "argon2id", "salt": "c2FsdA=="}),
        ciphertext: Bytes(vec![42; 900 * 1024]),
    };
    alice
        .put::<(), _>(routes::E2EE_BACKUP, &[], &req)
        .await
        .unwrap();
    let b: KeyBackup = alice.get(routes::E2EE_BACKUP, &[]).await.unwrap();
    assert_eq!((b.version, b.ciphertext.len()), (2, 900 * 1024));
    assert_eq!(
        status(bob.get::<KeyBackup>(routes::E2EE_BACKUP, &[]).await),
        404
    );
    let too_big = PutKeyBackupRequest {
        ciphertext: Bytes(vec![0; 1024 * 1024 + 1]),
        ..req.clone()
    };
    assert_eq!(
        status(alice.put::<(), _>(routes::E2EE_BACKUP, &[], &too_big).await),
        413
    );
    let bad_params = PutKeyBackupRequest {
        kdf_params: serde_json::json!("nope"),
        ..req.clone()
    };
    assert_eq!(
        status(
            alice
                .put::<(), _>(routes::E2EE_BACKUP, &[], &bad_params)
                .await
        ),
        400
    );
    alice.delete(routes::E2EE_BACKUP, &[]).await.unwrap();
    assert_eq!(
        status(alice.get::<KeyBackup>(routes::E2EE_BACKUP, &[]).await),
        404
    );
    assert_eq!(
        status(
            srv.client()
                .get::<KeyBackup>(routes::E2EE_BACKUP, &[])
                .await
        ),
        401
    );
}
