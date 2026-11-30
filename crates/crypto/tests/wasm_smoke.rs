//! wasm32 runtime smoke test (randomness via WebCrypto, clock via JS Date).
//!
//! Run with:
//! `CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
//!  cargo test -p miackalvin-crypto --target wasm32-unknown-unknown --test wasm_smoke`
#![cfg(target_arch = "wasm32")]
#![allow(clippy::unwrap_used)]

use miackalvin_crypto::attachments::{decrypt_attachment, encrypt_attachment};
use miackalvin_crypto::backup::{
    BackupSecret, RecoveryKey, SecretBundle, decrypt_backup_parts, encrypt_backup,
};
use miackalvin_crypto::session::Processed;
use miackalvin_crypto::{DeviceKey, E2eeClient, MasterKey, SafetyNumber};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::ids::{ChannelId, DeviceId, UserId};
use miackalvin_proto::models::{E2eeMessageBody, MlsEnvelope};
use miackalvin_proto::rest::{ClaimedKeyPackage, PostMlsRequest};
use wasm_bindgen_test::wasm_bindgen_test;

fn env(channel: ChannelId, seq: u64, sender: DeviceId, req: PostMlsRequest) -> MlsEnvelope {
    MlsEnvelope {
        seq,
        group_id: Bytes(channel.0.as_bytes().to_vec()),
        sender_device: sender,
        kind: req.kind,
        payload: req.payload,
        created_at: chrono::DateTime::from_timestamp(0, 0).unwrap(),
    }
}

fn body(s: &str) -> E2eeMessageBody {
    E2eeMessageBody {
        content: s.into(),
        attachments: vec![],
        reply_to: None,
        mentions: vec![],
        sticker: None,
        edit_of: None,
    }
}

#[wasm_bindgen_test]
fn dm_flow_on_wasm() {
    let (au, bu) = (UserId::new(), UserId::new());
    let mut alice = E2eeClient::new(DeviceKey::generate().unwrap().bind(au, DeviceId::new()));
    let mut bob = E2eeClient::new(DeviceKey::generate().unwrap().bind(bu, DeviceId::new()));
    let ch = ChannelId::new();
    let kp = bob.generate_key_packages(1).unwrap().remove(0);
    alice.create_group(ch).unwrap();
    let commit = alice
        .add_members(
            ch,
            &[ClaimedKeyPackage {
                user_id: bu,
                device_id: bob.device_id(),
                key_package: kp,
            }],
        )
        .unwrap();
    assert_eq!(commit.epoch, Some(0));
    let welcome = alice.on_commit_accepted(ch, 1).unwrap().welcome.unwrap();
    let joined = bob
        .process_envelope(&env(ch, 2, alice.device_id(), welcome))
        .unwrap();
    assert!(matches!(joined, Processed::Joined(_)));

    let p = alice.encrypt(ch, &body("hello from wasm")).unwrap();
    let d = bob.decrypt(&p).unwrap();
    assert_eq!(d.body.content, "hello from wasm");
    assert_eq!(d.sender_user, au);

    let mut bob = E2eeClient::import_snapshot(&bob.export_snapshot().unwrap()).unwrap();
    let r = bob.encrypt(ch, &body("reply")).unwrap();
    assert_eq!(alice.decrypt(&r).unwrap().body.content, "reply");
}

#[wasm_bindgen_test]
fn primitives_on_wasm() {
    let enc = encrypt_attachment(b"file bytes").unwrap();
    let meta = enc.to_attachment("k", "f.bin", "application/octet-stream", None, None);
    assert_eq!(
        decrypt_attachment(&enc.ciphertext, &meta)
            .unwrap()
            .as_slice(),
        b"file bytes"
    );

    let master = MasterKey::generate().unwrap();
    let mut bundle = SecretBundle::new();
    bundle.set_master_key(&master);
    let rk = RecoveryKey::generate().unwrap();
    let req = encrypt_backup(&bundle, BackupSecret::RecoveryKey(&rk), 1).unwrap();
    let back = decrypt_backup_parts(
        1,
        &req.kdf_params,
        req.ciphertext.as_slice(),
        BackupSecret::RecoveryKey(&rk),
    )
    .unwrap();
    assert_eq!(
        back.master_key().unwrap().unwrap().public_key(),
        master.public_key()
    );

    let other = MasterKey::generate().unwrap();
    let (a, b) = (UserId::new(), UserId::new());
    let s1 = SafetyNumber::compute(a, &master.public_key(), b, &other.public_key()).unwrap();
    let s2 = SafetyNumber::compute(b, &other.public_key(), a, &master.public_key()).unwrap();
    assert_eq!(s1, s2);
}
