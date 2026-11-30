//! Session-token storage in the OS credential store.
//!
//! * macOS: Keychain · Windows: Credential Manager · Linux/BSD: the Secret
//!   Service (GNOME Keyring, KWallet, KeePassXC, …).
//! * Linux without a Secret Service provider (minimal window managers,
//!   headless sessions): tokens go to the kernel keyring (keyutils) instead —
//!   the session keyring plus the per-user persistent keyring. They survive
//!   app restarts and re-logins but not a reboot, so [`KeychainStatus`]
//!   carries a warning the UI shows once.
//!
//! The backend is chosen once per process (on first use) so that a token is
//! always read back from where it was written.

use serde::Serialize;
use std::sync::OnceLock;

pub const SERVICE: &str = "app.miackalvin.desktop";
const MAX_KEY_LEN: usize = 256;
const MAX_VALUE_LEN: usize = 4096;

/// Where tokens are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backend {
    /// The platform credential store (Keychain / Credential Manager / Secret Service).
    Native,
    /// Linux kernel keyring (no Secret Service available). Lost on reboot.
    KernelKeyring,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KeychainStatus {
    pub backend: Backend,
    /// Tokens survive a reboot.
    pub persistent: bool,
    /// Shown to the user once (e.g. as a toast) when set.
    pub warning: Option<String>,
}

pub const FALLBACK_WARNING: &str = "No Secret Service (such as GNOME Keyring or KWallet) is \
running, so sign-in tokens are kept in the kernel keyring: you stay signed in until the \
computer restarts. Install or enable a Secret Service provider to stay signed in across reboots.";

pub struct Keychain {
    backend: OnceLock<Backend>,
    /// Self-test only: keep kernel-keyring entries in the (throwaway) session
    /// keyring and never link them into the per-user persistent keyring.
    isolated: bool,
}

/// Keys are namespaced per instance + account by the UI, e.g.
/// `token:https://chat.example.com:<user_id>`.
pub fn validate_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > MAX_KEY_LEN || key.chars().any(char::is_control) {
        return Err("invalid key".into());
    }
    Ok(())
}

pub fn validate_value(value: &str) -> Result<(), String> {
    if value.is_empty() {
        // keyutils (and some Secret Service providers) cannot store empty secrets.
        return Err("empty value".into());
    }
    if value.len() > MAX_VALUE_LEN {
        return Err("value too large".into());
    }
    Ok(())
}

impl Keychain {
    pub fn new(isolated: bool) -> Self {
        Self {
            backend: OnceLock::new(),
            isolated,
        }
    }

    /// The active backend, probing the platform on first use.
    pub fn backend(&self) -> Backend {
        *self.backend.get_or_init(probe)
    }

    pub fn status(&self) -> KeychainStatus {
        let backend = self.backend();
        KeychainStatus {
            backend,
            persistent: backend == Backend::Native,
            warning: (backend == Backend::KernelKeyring).then(|| FALLBACK_WARNING.to_string()),
        }
    }

    fn entry(&self, key: &str) -> keyring::Result<keyring::Entry> {
        match self.backend() {
            Backend::Native => keyring::Entry::new(SERVICE, key),
            Backend::KernelKeyring => self.kernel_entry(key),
        }
    }

    #[cfg(target_os = "linux")]
    fn kernel_entry(&self, key: &str) -> keyring::Result<keyring::Entry> {
        use keyring::keyutils::KeyutilsCredential;
        let cred = if self.isolated {
            use linux_keyutils::{KeyRing, KeyRingIdentifier};
            let session = KeyRing::from_special_id(KeyRingIdentifier::Session, false)
                .map_err(keyring::keyutils::decode_error)?;
            // Same description format as `KeyutilsCredential::new_with_target`.
            KeyutilsCredential {
                session,
                persistent: None,
                description: format!("keyring-rs:{key}@{SERVICE}"),
            }
        } else {
            KeyutilsCredential::new_with_target(None, SERVICE, key)?
        };
        Ok(keyring::Entry::new_with_credential(Box::new(cred)))
    }

    #[cfg(not(target_os = "linux"))]
    fn kernel_entry(&self, _key: &str) -> keyring::Result<keyring::Entry> {
        let _ = self.isolated;
        Err(keyring::Error::NoStorageAccess(
            "kernel keyring is Linux-only".into(),
        ))
    }

    pub fn get(&self, key: &str) -> Result<Option<String>, String> {
        validate_key(key)?;
        match self.entry(key).and_then(|e| e.get_password()) {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn set(&self, key: &str, value: &str) -> Result<(), String> {
        validate_key(key)?;
        validate_value(value)?;
        self.entry(key)
            .and_then(|e| e.set_password(value))
            .map_err(|e| e.to_string())
    }

    pub fn delete(&self, key: &str) -> Result<(), String> {
        validate_key(key)?;
        match self.entry(key).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Linux: is a Secret Service provider reachable on the session bus? A lookup
/// of a key that never exists answers that without unlocking anything (so no
/// unlock prompt): "no entry" / "locked" mean the service is there, a D-Bus
/// failure ("service unknown", no session bus) means it is not.
#[cfg(target_os = "linux")]
fn probe() -> Backend {
    use keyring::credential::CredentialApi;
    use keyring::secret_service::SsCredential;
    let res = SsCredential::new_with_target(None, SERVICE, "__miackalvin_probe__")
        .and_then(|c| c.get_password());
    match classify_probe(&res) {
        Backend::Native => Backend::Native,
        Backend::KernelKeyring => {
            if let Err(e) = &res {
                eprintln!(
                    "miackalvin: Secret Service unavailable ({e}); storing tokens in the kernel keyring"
                );
            }
            Backend::KernelKeyring
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn probe() -> Backend {
    Backend::Native
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn classify_probe(res: &keyring::Result<String>) -> Backend {
    match res {
        Ok(_)
        | Err(
            keyring::Error::NoEntry
            | keyring::Error::Ambiguous(_)
            | keyring::Error::NoStorageAccess(_),
        ) => Backend::Native,
        Err(_) => Backend::KernelKeyring,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_validation() {
        assert!(validate_key("token:https://x:1").is_ok());
        assert!(validate_key("").is_err());
        assert!(validate_key("a\nb").is_err());
        assert!(validate_key(&"k".repeat(300)).is_err());
    }

    #[test]
    fn value_validation() {
        assert!(validate_value("t0ken").is_ok());
        assert!(validate_value("").is_err());
        assert!(validate_value(&"v".repeat(MAX_VALUE_LEN)).is_ok());
        assert!(validate_value(&"v".repeat(MAX_VALUE_LEN + 1)).is_err());
    }

    #[test]
    fn probe_classification() {
        assert_eq!(classify_probe(&Ok("x".into())), Backend::Native);
        assert_eq!(
            classify_probe(&Err(keyring::Error::NoEntry)),
            Backend::Native
        );
        assert_eq!(
            classify_probe(&Err(keyring::Error::NoStorageAccess("locked".into()))),
            Backend::Native
        );
        assert_eq!(
            classify_probe(&Err(keyring::Error::PlatformFailure(
                "org.freedesktop.DBus.Error.ServiceUnknown".into()
            ))),
            Backend::KernelKeyring
        );
    }

    #[test]
    fn status_reports_fallback() {
        let k = Keychain::new(true);
        k.backend.set(Backend::KernelKeyring).ok();
        let s = k.status();
        assert!(!s.persistent);
        assert_eq!(s.warning.as_deref(), Some(FALLBACK_WARNING));
        let k = Keychain::new(false);
        k.backend.set(Backend::Native).ok();
        assert_eq!(
            k.status(),
            KeychainStatus {
                backend: Backend::Native,
                persistent: true,
                warning: None
            }
        );
    }
}
