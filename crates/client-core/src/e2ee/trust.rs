//! Local trust state: which master keys the user verified, the device sets we
//! last saw per user (for key-change notices) and other per-account secrets
//! kept in the encrypted local store.
//!
//! Trust model:
//! * A device whose identity key carries a valid cross-signature from its
//!   owner's master key is **signed**. A present-but-invalid signature means
//!   tampering: such devices are never added to groups.
//! * Unsigned devices are accepted on first use **unless** we verified that
//!   user's master key: verifying someone means only devices they signed get
//!   our messages.
//! * Every change of a known user's device set or master key produces a
//!   notice shown in conversations with them. A verified user whose master
//!   key changes drops to [`Verification::Changed`].

use super::{DeviceSignature, KeyNotice, KeyNoticeKind, Verification};
use miackalvin_crypto::verify_device;
use miackalvin_proto::bytes::Bytes;
use miackalvin_proto::models::{CrossSigningKey, Device, Timestamp};
use miackalvin_proto::{DeviceId, UserId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use zeroize::Zeroize as _;

const MAX_NOTICES: usize = 200;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct KnownDevice {
    pub name: String,
    pub key: Bytes,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct KnownUser {
    #[serde(default)]
    pub master: Option<Bytes>,
    #[serde(default)]
    pub devices: BTreeMap<DeviceId, KnownDevice>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct StoredNotice {
    pub id: u64,
    pub user: UserId,
    pub kind: String,
    #[serde(default)]
    pub name: String,
    pub at: Timestamp,
    #[serde(default)]
    pub dismissed: bool,
}

impl StoredNotice {
    pub fn view(&self) -> KeyNotice {
        KeyNotice {
            id: self.id,
            user: self.user,
            kind: match self.kind.as_str() {
                "device_added" => KeyNoticeKind::DeviceAdded {
                    name: self.name.clone(),
                },
                "device_removed" => KeyNoticeKind::DeviceRemoved {
                    name: self.name.clone(),
                },
                _ => KeyNoticeKind::MasterKeyChanged,
            },
            at: self.at,
            dismissed: self.dismissed,
        }
    }
}

/// Everything per-account we persist besides the MLS snapshot and the
/// plaintext cache. Secrets inside are wiped on drop.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct LocalData {
    /// Cross-signing master key seed, if this device holds it.
    #[serde(default)]
    pub master_seed: Option<Bytes>,
    /// Recovery key (raw 32 bytes) so this device can refresh the backup.
    #[serde(default)]
    pub recovery_key: Option<Bytes>,
    /// `"recovery_key"` / `"passphrase"` for the backup this device made or restored.
    #[serde(default)]
    pub backup_kind: Option<String>,
    #[serde(default)]
    pub backup_version: u32,
    #[serde(default)]
    pub last_backup_at: Option<Timestamp>,
    #[serde(default)]
    pub last_backup_entries: usize,
    /// user → the master key we verified for them.
    #[serde(default)]
    pub verified: HashMap<UserId, Bytes>,
    #[serde(default)]
    pub known: HashMap<UserId, KnownUser>,
    #[serde(default)]
    pub notices: Vec<StoredNotice>,
    #[serde(default)]
    pub next_notice: u64,
}

impl Drop for LocalData {
    fn drop(&mut self) {
        if let Some(k) = self.master_seed.as_mut() {
            k.0.zeroize();
        }
        if let Some(k) = self.recovery_key.as_mut() {
            k.0.zeroize();
        }
    }
}

impl LocalData {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    pub fn to_bytes(&self) -> zeroize::Zeroizing<Vec<u8>> {
        zeroize::Zeroizing::new(serde_json::to_vec(self).unwrap_or_default())
    }

    fn push_notice(&mut self, user: UserId, kind: &str, name: &str, at: Timestamp) {
        self.next_notice += 1;
        self.notices.push(StoredNotice {
            id: self.next_notice,
            user,
            kind: kind.into(),
            name: name.into(),
            at,
            dismissed: false,
        });
        if self.notices.len() > MAX_NOTICES {
            let extra = self.notices.len() - MAX_NOTICES;
            self.notices.drain(..extra);
        }
    }

    /// Record the device list + master key the server returned for `user`,
    /// emitting notices for changes since we last looked. The first sight of
    /// a user is recorded silently (trust on first use). Returns whether
    /// anything changed.
    pub fn observe(
        &mut self,
        user: UserId,
        devices: &[Device],
        master: Option<&CrossSigningKey>,
        now: Timestamp,
    ) -> bool {
        let master_bytes = master.map(|m| m.master_key.clone());
        let new_devices: BTreeMap<DeviceId, KnownDevice> = devices
            .iter()
            .map(|d| {
                (
                    d.id,
                    KnownDevice {
                        name: d.name.clone(),
                        key: d.identity_key.clone(),
                    },
                )
            })
            .collect();
        let Some(old) = self.known.get(&user).cloned() else {
            self.known.insert(
                user,
                KnownUser {
                    master: master_bytes,
                    devices: new_devices,
                },
            );
            return true;
        };
        let mut changed = false;
        if old.master != master_bytes && master_bytes.is_some() {
            // A first-ever master key for a user we knew without one is not
            // alarming; replacing an existing one is.
            if old.master.is_some() {
                self.push_notice(user, "master_changed", "", now);
            }
            changed = true;
        }
        for (id, d) in &new_devices {
            match old.devices.get(id) {
                None => {
                    self.push_notice(user, "device_added", &d.name, now);
                    changed = true;
                }
                Some(o) if o.key != d.key => {
                    // Identity keys never change for a device id: treat as a new device.
                    self.push_notice(user, "device_added", &d.name, now);
                    changed = true;
                }
                Some(o) if o.name != d.name => changed = true,
                _ => {}
            }
        }
        for (id, d) in &old.devices {
            if !new_devices.contains_key(id) {
                self.push_notice(user, "device_removed", &d.name, now);
                changed = true;
            }
        }
        if changed {
            self.known.insert(
                user,
                KnownUser {
                    master: master_bytes.or(old.master),
                    devices: new_devices,
                },
            );
        }
        changed
    }

    pub fn verification(&self, user: UserId, master: Option<&CrossSigningKey>) -> Verification {
        match (self.verified.get(&user), master) {
            (None, _) => Verification::Unverified,
            (Some(v), Some(m)) if *v == m.master_key => Verification::Verified,
            (Some(_), _) => Verification::Changed,
        }
    }

    pub fn dismiss(&mut self, id: u64) -> bool {
        let mut hit = false;
        for n in &mut self.notices {
            if n.id == id && !n.dismissed {
                n.dismissed = true;
                hit = true;
            }
        }
        hit
    }

    pub fn dismiss_user(&mut self, user: UserId) -> bool {
        let mut hit = false;
        for n in &mut self.notices {
            if n.user == user && !n.dismissed {
                n.dismissed = true;
                hit = true;
            }
        }
        hit
    }
}

pub(crate) fn signature_state(
    device: &Device,
    master: Option<&CrossSigningKey>,
) -> DeviceSignature {
    match (master, &device.cross_signature) {
        (_, None) => DeviceSignature::Unsigned,
        (Some(m), Some(_)) if verify_device(device, m).is_ok() => DeviceSignature::Signed,
        (None, Some(_)) => DeviceSignature::Unsigned,
        _ => DeviceSignature::Invalid,
    }
}

/// May `device` of a user receive our messages?
pub(crate) fn eligible(
    device: &Device,
    master: Option<&CrossSigningKey>,
    verification: Verification,
) -> bool {
    match signature_state(device, master) {
        DeviceSignature::Signed => verification != Verification::Changed,
        DeviceSignature::Unsigned => verification == Verification::Unverified,
        DeviceSignature::Invalid => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_crypto::{DeviceKey, MasterKey};

    fn device(user: UserId, name: &str, master: Option<&MasterKey>) -> Device {
        let key = DeviceKey::generate().unwrap();
        let req = key.register_request(name, user, master);
        Device {
            id: DeviceId::new(),
            user_id: user,
            name: name.into(),
            identity_key: req.identity_key,
            cross_signature: req.cross_signature,
            created_at: chrono::Utc::now(),
            last_seen_at: None,
        }
    }

    #[test]
    fn notices_and_eligibility() {
        let user = UserId::new();
        let master = MasterKey::generate().unwrap();
        let xs = CrossSigningKey {
            user_id: user,
            master_key: Bytes(master.public_key().to_vec()),
            updated_at: chrono::Utc::now(),
        };
        let signed = device(user, "laptop", Some(&master));
        let unsigned = device(user, "phone", None);
        let mut bad = device(user, "evil", Some(&MasterKey::generate().unwrap()));
        bad.user_id = user;

        let mut l = LocalData::default();
        let now = chrono::Utc::now();
        assert!(l.observe(user, std::slice::from_ref(&signed), Some(&xs), now));
        assert!(l.notices.is_empty(), "first sight is silent");
        assert!(l.observe(user, &[signed.clone(), unsigned.clone()], Some(&xs), now));
        assert_eq!(l.notices.len(), 1);
        assert!(!l.observe(user, &[signed.clone(), unsigned.clone()], Some(&xs), now));
        assert!(l.observe(user, std::slice::from_ref(&signed), Some(&xs), now));
        assert!(matches!(
            l.notices.last().unwrap().view().kind,
            KeyNoticeKind::DeviceRemoved { .. }
        ));

        assert_eq!(signature_state(&signed, Some(&xs)), DeviceSignature::Signed);
        assert_eq!(
            signature_state(&unsigned, Some(&xs)),
            DeviceSignature::Unsigned
        );
        assert_eq!(signature_state(&bad, Some(&xs)), DeviceSignature::Invalid);

        let v = l.verification(user, Some(&xs));
        assert_eq!(v, Verification::Unverified);
        assert!(eligible(&unsigned, Some(&xs), v));
        assert!(!eligible(&bad, Some(&xs), v));
        l.verified.insert(user, xs.master_key.clone());
        let v = l.verification(user, Some(&xs));
        assert_eq!(v, Verification::Verified);
        assert!(eligible(&signed, Some(&xs), v));
        assert!(
            !eligible(&unsigned, Some(&xs), v),
            "verified users: signed devices only"
        );

        // master key replaced → Changed + notice
        let other = CrossSigningKey {
            master_key: Bytes(MasterKey::generate().unwrap().public_key().to_vec()),
            ..xs.clone()
        };
        assert!(l.observe(user, std::slice::from_ref(&signed), Some(&other), now));
        assert_eq!(l.verification(user, Some(&other)), Verification::Changed);
        assert!(matches!(
            l.notices.last().unwrap().view().kind,
            KeyNoticeKind::MasterKeyChanged
        ));
        let id = l.notices[0].id;
        assert!(l.dismiss(id));
        assert!(!l.dismiss(id));
    }
}
