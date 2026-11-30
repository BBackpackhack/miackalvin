//! Cross-signing, safety numbers, key backup and attachment encryption.
// Test helpers outside `#[test]` fns (incl. `common`) unwrap freely too.
#![allow(clippy::unwrap_used)]

mod common;

use common::{Dev, FakeRelay, body};
use miackalvin_crypto::CryptoError;
use miackalvin_crypto::attachments::{
    decrypt_attachment, encrypt_attachment, verify_attachment_hash,
};
use miackalvin_crypto::backup::{
    Argon2Params, BackupKind, BackupSecret, DeviceSnapshot, HistoryEntry, RecoveryKey,
    SecretBundle, backup_kind, decrypt_backup, decrypt_backup_parts, encrypt_backup,
    encrypt_backup_with_params,
};
use miackalvin_crypto::identity::{DeviceKey, MasterKey, verify_device, verify_device_signature};
use miackalvin_crypto::session::E2eeClient;
use miackalvin_crypto::verify::{QR_PAYLOAD_LEN, SafetyNumber};
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::ids::{ChannelId, DeviceId, MessageId, UserId};
use miackalvin_proto::models::{CrossSigningKey, Device, KeyBackup};

fn device_record(id: DeviceId, user: UserId, key: &DeviceKey, sig: Option<Bytes>) -> Device {
    Device {
        id,
        user_id: user,
        name: "laptop".into(),
        identity_key: Bytes(key.public_key().to_vec()),
        cross_signature: sig,
        created_at: chrono::Utc::now(),
        last_seen_at: None,
    }
}

// ─── cross-signing ─────────────────────────────────────────────────────────

#[test]
fn cross_signed_device_verifies_and_tampering_fails() {
    let user = UserId::new();
    let master = MasterKey::generate().unwrap();
    let device = DeviceKey::generate().unwrap();

    let req = device.register_request("laptop", user, Some(&master));
    assert_eq!(req.identity_key.as_slice(), device.public_key());
    let sig = req.cross_signature.clone().unwrap();
    master
        .verify_device(user, &device.public_key(), sig.as_slice())
        .unwrap();
    verify_device_signature(
        &master.public_key(),
        user,
        &device.public_key(),
        sig.as_slice(),
    )
    .unwrap();

    let cross = CrossSigningKey {
        user_id: user,
        master_key: Bytes(master.public_key().to_vec()),
        updated_at: chrono::Utc::now(),
    };
    let record = device_record(DeviceId::new(), user, &device, Some(sig.clone()));
    verify_device(&record, &cross).unwrap();

    // Flipped bit in the signature.
    let mut bad = sig.clone();
    bad.0[10] ^= 1;
    assert!(matches!(
        master.verify_device(user, &device.public_key(), bad.as_slice()),
        Err(CryptoError::BadSignature)
    ));
    assert!(verify_device(&device_record(record.id, user, &device, Some(bad)), &cross).is_err());
    // Signature replayed for another user.
    assert!(
        master
            .verify_device(UserId::new(), &device.public_key(), sig.as_slice())
            .is_err()
    );
    // Signature over a different device key.
    let other = DeviceKey::generate().unwrap();
    assert!(
        master
            .verify_device(user, &other.public_key(), sig.as_slice())
            .is_err()
    );
    // A different master key.
    let impostor = MasterKey::generate().unwrap();
    assert!(
        impostor
            .verify_device(user, &device.public_key(), sig.as_slice())
            .is_err()
    );
    // Unsigned device / wrong owner.
    assert!(verify_device(&device_record(record.id, user, &device, None), &cross).is_err());
    let other_owner = CrossSigningKey {
        user_id: UserId::new(),
        ..cross.clone()
    };
    assert!(verify_device(&record, &other_owner).is_err());
    // Truncated signature / bad key lengths.
    assert!(
        master
            .verify_device(user, &device.public_key(), &sig.as_slice()[..63])
            .is_err()
    );
    assert!(master.sign_device(user, &[1, 2, 3]).is_err());

    // Unsigned registration.
    assert!(
        device
            .register_request("x", user, None)
            .cross_signature
            .is_none()
    );
}

#[test]
fn master_key_rotation_resigns_devices() {
    let user = UserId::new();
    let old = MasterKey::generate().unwrap();
    let new = MasterKey::generate().unwrap();
    let k1 = DeviceKey::generate().unwrap();
    let k2 = DeviceKey::generate().unwrap();
    let devices = vec![
        device_record(DeviceId::new(), user, &k1, None),
        device_record(DeviceId::new(), user, &k2, None),
    ];
    let req = new.cross_signing_request(user, &devices).unwrap();
    assert_eq!(req.master_key.as_slice(), new.public_key());
    assert_eq!(req.device_signatures.len(), 2);
    for ((id, sig), d) in req.device_signatures.iter().zip(&devices) {
        assert_eq!(*id, d.id);
        new.verify_device(user, d.identity_key.as_slice(), sig.as_slice())
            .unwrap();
        assert!(
            old.verify_device(user, d.identity_key.as_slice(), sig.as_slice())
                .is_err()
        );
    }
    // Refuses to sign another user's device.
    let foreign = device_record(DeviceId::new(), UserId::new(), &k1, None);
    assert!(new.cross_signing_request(user, &[foreign]).is_err());
    // Seed round trip.
    let restored = MasterKey::from_bytes(new.to_bytes().as_ref()).unwrap();
    assert_eq!(restored.public_key(), new.public_key());
}

// ─── safety numbers ────────────────────────────────────────────────────────

#[test]
fn safety_numbers_are_symmetric_and_change_with_keys() {
    let (alice, bob) = (UserId::new(), UserId::new());
    let (ma, mb) = (
        MasterKey::generate().unwrap(),
        MasterKey::generate().unwrap(),
    );
    let from_alice = SafetyNumber::compute(alice, &ma.public_key(), bob, &mb.public_key()).unwrap();
    let from_bob = SafetyNumber::compute(bob, &mb.public_key(), alice, &ma.public_key()).unwrap();
    assert_eq!(from_alice, from_bob);
    assert_eq!(from_alice.digits().len(), 60);
    assert!(from_alice.digits().chars().all(|c| c.is_ascii_digit()));
    let groups = from_alice.groups();
    assert_eq!(groups.len(), 12);
    assert!(groups.iter().all(|g| g.len() == 5));
    assert_eq!(from_alice.to_string(), groups.join(" "));
    // Deterministic.
    assert_eq!(
        SafetyNumber::compute(alice, &ma.public_key(), bob, &mb.public_key()).unwrap(),
        from_alice
    );

    // Comparison helper tolerates formatting.
    assert!(from_bob.matches(&from_alice.to_string()));
    assert!(from_bob.matches(&groups.join("\n")));
    assert!(from_bob.matches(from_alice.digits()));
    let mut wrong: Vec<char> = from_alice.digits().chars().collect();
    wrong[17] = if wrong[17] == '0' { '1' } else { '0' };
    assert!(!from_bob.matches(&wrong.into_iter().collect::<String>()));
    assert!(!from_bob.matches(&from_alice.digits()[..55]));

    // Bob rotates his master key: number changes.
    let mb2 = MasterKey::generate().unwrap();
    let rotated = SafetyNumber::compute(alice, &ma.public_key(), bob, &mb2.public_key()).unwrap();
    assert_ne!(rotated, from_alice);
    assert!(!rotated.matches(from_alice.digits()));
    // Same key, different user id: also different.
    let other_user =
        SafetyNumber::compute(alice, &ma.public_key(), UserId::new(), &mb.public_key()).unwrap();
    assert_ne!(other_user, from_alice);

    // From cross-signing records.
    let rec = |u, m: &MasterKey| CrossSigningKey {
        user_id: u,
        master_key: Bytes(m.public_key().to_vec()),
        updated_at: chrono::Utc::now(),
    };
    assert_eq!(
        SafetyNumber::from_keys(&rec(bob, &mb), &rec(alice, &ma)).unwrap(),
        from_alice
    );
    assert!(SafetyNumber::compute(alice, &[0u8; 31], bob, &mb.public_key()).is_err());
}

#[test]
fn qr_verification() {
    let (alice, bob) = (UserId::new(), UserId::new());
    let (ma, mb) = (
        MasterKey::generate().unwrap(),
        MasterKey::generate().unwrap(),
    );
    let shown_by_alice =
        SafetyNumber::compute(alice, &ma.public_key(), bob, &mb.public_key()).unwrap();
    let computed_by_bob =
        SafetyNumber::compute(bob, &mb.public_key(), alice, &ma.public_key()).unwrap();
    let qr = shown_by_alice.qr_payload();
    assert_eq!(qr.len(), QR_PAYLOAD_LEN);
    computed_by_bob.verify_qr(&qr).unwrap();

    // Bob sees a MITM'd key for Alice.
    let mitm = MasterKey::generate().unwrap();
    let fooled = SafetyNumber::compute(bob, &mb.public_key(), alice, &mitm.public_key()).unwrap();
    assert!(matches!(
        fooled.verify_qr(&qr),
        Err(CryptoError::BadSignature)
    ));

    let mut tampered = qr.clone();
    tampered[40] ^= 1;
    assert!(computed_by_bob.verify_qr(&tampered).is_err());
    assert!(computed_by_bob.verify_qr(&qr[..50]).is_err());
    let mut wrong_version = qr.clone();
    wrong_version[3] = 9;
    assert!(matches!(
        computed_by_bob.verify_qr(&wrong_version),
        Err(CryptoError::Unsupported(_))
    ));
}

// ─── backup ────────────────────────────────────────────────────────────────

fn sample_bundle() -> (SecretBundle, MasterKey) {
    let master = MasterKey::generate().unwrap();
    let mut bundle = SecretBundle::new();
    bundle.set_master_key(&master);
    bundle.history = vec![
        HistoryEntry {
            channel_id: ChannelId::new(),
            message_id: MessageId::new(),
            body: body("first"),
        },
        HistoryEntry {
            channel_id: ChannelId::new(),
            message_id: MessageId::new(),
            body: body("second 🔐"),
        },
    ];
    (bundle, master)
}

fn as_stored(req: &miackalvin_proto::rest::PutKeyBackupRequest) -> KeyBackup {
    // Simulate a JSONB round trip (key order / formatting may change).
    let json = serde_json::to_string(&req.kdf_params).unwrap();
    let kdf_params: serde_json::Value = serde_json::from_str(&json).unwrap();
    KeyBackup {
        version: req.version,
        kdf_params,
        ciphertext: req.ciphertext.clone(),
        updated_at: chrono::Utc::now(),
    }
}

#[test]
fn backup_roundtrip_with_recovery_key() {
    let (bundle, master) = sample_bundle();
    let rk = RecoveryKey::generate().unwrap();
    let req = encrypt_backup(&bundle, BackupSecret::RecoveryKey(&rk), 1).unwrap();
    assert_eq!(req.kdf_params["kdf"], "hkdf-sha256");
    assert_eq!(req.kdf_params["v"], 1);
    let stored = as_stored(&req);
    assert_eq!(
        backup_kind(&stored.kdf_params).unwrap(),
        BackupKind::RecoveryKey
    );

    // The user types the key back in (from its display form).
    let typed = RecoveryKey::parse(&rk.to_display_string()).unwrap();
    let restored = decrypt_backup(&stored, BackupSecret::RecoveryKey(&typed)).unwrap();
    assert_eq!(restored, bundle);
    assert_eq!(
        restored.master_key().unwrap().unwrap().public_key(),
        master.public_key()
    );
    assert_eq!(restored.history[1].body.content, "second 🔐");

    // Each encryption is randomised.
    let again = encrypt_backup(&bundle, BackupSecret::RecoveryKey(&rk), 1).unwrap();
    assert_ne!(again.ciphertext, req.ciphertext);
}

#[test]
fn backup_wrong_key_and_tampering_fail_cleanly() {
    let (bundle, _) = sample_bundle();
    let rk = RecoveryKey::generate().unwrap();
    let req = encrypt_backup(&bundle, BackupSecret::RecoveryKey(&rk), 3).unwrap();
    let stored = as_stored(&req);

    let wrong = RecoveryKey::generate().unwrap();
    assert!(matches!(
        decrypt_backup(&stored, BackupSecret::RecoveryKey(&wrong)),
        Err(CryptoError::WrongKey)
    ));
    assert!(matches!(
        decrypt_backup(&stored, BackupSecret::Passphrase("hunter2")),
        Err(CryptoError::WrongKey)
    ));

    let mut flipped = stored.clone();
    flipped.ciphertext.0[5] ^= 0x80;
    assert!(matches!(
        decrypt_backup(&flipped, BackupSecret::RecoveryKey(&rk)),
        Err(CryptoError::Integrity)
    ));
    let mut truncated = stored.clone();
    truncated.ciphertext.0.truncate(10);
    assert!(decrypt_backup(&truncated, BackupSecret::RecoveryKey(&rk)).is_err());

    // Version and params are authenticated.
    let mut other_version = stored.clone();
    other_version.version = 4;
    assert!(matches!(
        decrypt_backup(&other_version, BackupSecret::RecoveryKey(&rk)),
        Err(CryptoError::Integrity)
    ));
    let mut other_nonce = stored.clone();
    other_nonce.kdf_params["nonce"] = serde_json::Value::String("AAAAAAAAAAAAAAAA".into());
    assert!(matches!(
        decrypt_backup(&other_nonce, BackupSecret::RecoveryKey(&rk)),
        Err(CryptoError::Integrity)
    ));
    let mut other_salt = stored.clone();
    other_salt.kdf_params["salt"] = serde_json::Value::String("AAAAAAAAAAAAAAAAAAAAAA==".into());
    assert!(matches!(
        decrypt_backup(&other_salt, BackupSecret::RecoveryKey(&rk)),
        Err(CryptoError::WrongKey)
    ));
    let mut unknown = stored.clone();
    unknown.kdf_params["v"] = serde_json::json!(99);
    assert!(matches!(
        decrypt_backup(&unknown, BackupSecret::RecoveryKey(&rk)),
        Err(CryptoError::Unsupported(_))
    ));
    let mut garbage = stored.clone();
    garbage.kdf_params = serde_json::json!({"kdf": "rot13"});
    assert!(decrypt_backup(&garbage, BackupSecret::RecoveryKey(&rk)).is_err());
}

#[test]
fn backup_with_passphrase() {
    let (bundle, _) = sample_bundle();
    // Argon2 is slow in debug builds: use the minimum accepted parameters.
    let params = Argon2Params::MIN;
    let req = encrypt_backup_with_params(
        &bundle,
        BackupSecret::Passphrase("correct horse"),
        1,
        params,
    )
    .unwrap();
    assert_eq!(req.kdf_params["kdf"], "argon2id");
    assert_eq!(req.kdf_params["m_cost"], params.m_cost_kib);
    let stored = as_stored(&req);
    assert_eq!(
        backup_kind(&stored.kdf_params).unwrap(),
        BackupKind::Passphrase
    );

    let restored = decrypt_backup(&stored, BackupSecret::Passphrase("correct horse")).unwrap();
    assert_eq!(restored, bundle);
    assert!(matches!(
        decrypt_backup(&stored, BackupSecret::Passphrase("correct h0rse")),
        Err(CryptoError::WrongKey)
    ));
    let rk = RecoveryKey::generate().unwrap();
    assert!(matches!(
        decrypt_backup(&stored, BackupSecret::RecoveryKey(&rk)),
        Err(CryptoError::WrongKey)
    ));
    // Hostile cost parameters are refused before any work is done.
    let mut hostile = stored.clone();
    hostile.kdf_params["m_cost"] = serde_json::json!(u32::MAX);
    assert!(matches!(
        decrypt_backup(&hostile, BackupSecret::Passphrase("correct horse")),
        Err(CryptoError::Unsupported(_))
    ));
    // Weak parameters are refused when creating a backup.
    let weak = Argon2Params {
        m_cost_kib: 64,
        t_cost: 1,
        p_cost: 1,
    };
    assert!(encrypt_backup_with_params(&bundle, BackupSecret::Passphrase("x"), 1, weak).is_err());
    assert_eq!(Argon2Params::default(), Argon2Params::MODERATE);
}

#[test]
fn backup_restores_a_device_snapshot() {
    let mut relay = FakeRelay::new();
    let mut alice = Dev::new(UserId::new());
    let mut bob = Dev::new(UserId::new());
    bob.publish_key_packages(&mut relay, 1);
    let ch = ChannelId::new();
    alice.client.create_group(ch).unwrap();
    alice.add_users(&mut relay, ch, &[bob.user()]);
    bob.join(&mut relay, ch);

    let mut bundle = SecretBundle::new();
    bundle.device_snapshots.push(DeviceSnapshot {
        device_id: alice.device(),
        snapshot: Bytes(alice.client.export_snapshot().unwrap().to_vec()),
    });
    let rk = RecoveryKey::generate().unwrap();
    let req = encrypt_backup(&bundle, BackupSecret::RecoveryKey(&rk), 1).unwrap();
    drop(alice);

    let restored = decrypt_backup_parts(
        req.version,
        &req.kdf_params,
        req.ciphertext.as_slice(),
        BackupSecret::RecoveryKey(&rk),
    )
    .unwrap();
    let mut alice =
        E2eeClient::import_snapshot(restored.device_snapshots[0].snapshot.as_slice()).unwrap();
    let p = alice.encrypt(ch, &body("back from backup")).unwrap();
    assert_eq!(
        bob.client.decrypt(&p).unwrap().body.content,
        "back from backup"
    );
}

// ─── attachments ───────────────────────────────────────────────────────────

#[test]
fn attachment_roundtrip_and_tamper_detection() {
    let data: Vec<u8> = (0..10_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let enc = encrypt_attachment(&data).unwrap();
    assert_ne!(enc.ciphertext[..32], data[..32]);
    assert_eq!(enc.ciphertext.len(), data.len() + 16);
    let meta = enc.to_attachment("e2ee/abc", "photo.png", "image/png", Some(640), Some(480));
    assert_eq!(meta.size, data.len() as u64);
    assert_eq!(meta.aes_key.len(), 32);
    assert_eq!(meta.nonce.len(), 12);
    assert_eq!(meta.sha256.len(), 32);
    assert_eq!((meta.width, meta.height), (Some(640), Some(480)));

    verify_attachment_hash(&enc.ciphertext, &meta).unwrap();
    assert_eq!(
        decrypt_attachment(&enc.ciphertext, &meta)
            .unwrap()
            .as_slice(),
        data.as_slice()
    );

    // Flipped byte: caught by the hash.
    let mut flipped = enc.ciphertext.clone();
    flipped[100] ^= 1;
    assert!(matches!(
        decrypt_attachment(&flipped, &meta),
        Err(CryptoError::Integrity)
    ));
    // Attacker also fixes up the hash: caught by the GCM tag.
    let mut meta_fixed = meta.clone();
    meta_fixed.sha256 = Bytes(sha256(&flipped));
    assert!(matches!(
        decrypt_attachment(&flipped, &meta_fixed),
        Err(CryptoError::Integrity)
    ));
    // Wrong key.
    let mut wrong_key = meta.clone();
    wrong_key.aes_key.0[0] ^= 1;
    assert!(matches!(
        decrypt_attachment(&enc.ciphertext, &wrong_key),
        Err(CryptoError::Integrity)
    ));
    // Malformed key material.
    let mut short = meta.clone();
    short.nonce = Bytes(vec![0; 8]);
    assert!(decrypt_attachment(&enc.ciphertext, &short).is_err());

    // Fresh key and nonce per file; empty files work.
    let enc2 = encrypt_attachment(&data).unwrap();
    assert_ne!(enc2.aes_key.as_ref(), enc.aes_key.as_ref());
    let empty = encrypt_attachment(b"").unwrap();
    let m = empty.to_attachment("k", "empty.txt", "text/plain", None, None);
    assert!(
        decrypt_attachment(&empty.ciphertext, &m)
            .unwrap()
            .is_empty()
    );
}

fn sha256(data: &[u8]) -> Vec<u8> {
    use sha2::Digest as _;
    sha2::Sha256::digest(data).to_vec()
}
