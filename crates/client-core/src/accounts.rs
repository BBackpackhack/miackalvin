//! Multi-instance account manager.
//!
//! Holds the list of signed-in accounts (one per instance + user), which one
//! is active, and recently used instances for the instance picker. Records
//! are non-secret and go to a [`KeyValueStore`]; bearer tokens go to a
//! [`SecretStore`] (desktop keychain). Browser accounts on the serving
//! origin use the session cookie and store no token at all.

use crate::error::{ClientError, Result};
use crate::http::Credentials;
use crate::storage::{KeyValueStore, SecretStore};
use miackalvin_proto::UserId;
use miackalvin_proto::models::{Asset, Timestamp, User};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

const KEY: &str = "accounts.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    /// HttpOnly cookie (web client on the instance's own origin).
    Cookie,
    /// Bearer token kept in the secret store.
    Token,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountRecord {
    /// `"<instance origin>#<user id>"`.
    pub id: String,
    /// Origin, e.g. `https://chat.example.com` (`""` = same origin).
    pub instance_url: String,
    #[serde(default)]
    pub instance_name: String,
    pub user_id: UserId,
    pub username: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub avatar: Option<Asset>,
    pub auth: AuthKind,
    pub last_used: Timestamp,
}

impl AccountRecord {
    pub fn make_id(instance_url: &str, user: UserId) -> String {
        format!("{instance_url}#{user}")
    }

    pub fn shown_name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.username)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KnownInstance {
    pub url: String,
    #[serde(default)]
    pub name: String,
    pub last_used: Timestamp,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    accounts: Vec<AccountRecord>,
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    instances: Vec<KnownInstance>,
}

pub struct Accounts {
    kv: Arc<dyn KeyValueStore>,
    secrets: Arc<dyn SecretStore>,
    state: Mutex<State>,
}

fn secret_key(id: &str) -> String {
    format!("token:{id}")
}

const MAX_INSTANCES: usize = 12;

impl Accounts {
    pub fn load(kv: Arc<dyn KeyValueStore>, secrets: Arc<dyn SecretStore>) -> Self {
        let state = kv
            .get(KEY)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            kv,
            secrets,
            state: Mutex::new(state),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut g = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let r = f(&mut g);
        if let Ok(s) = serde_json::to_string(&*g) {
            self.kv.set(KEY, &s);
        }
        r
    }

    fn read<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        match self.state.lock() {
            Ok(g) => f(&g),
            Err(p) => f(&p.into_inner()),
        }
    }

    pub fn secrets_persistent(&self) -> bool {
        self.secrets.persistent()
    }

    /// All accounts, most recently used first.
    pub fn list(&self) -> Vec<AccountRecord> {
        let mut v = self.read(|s| s.accounts.clone());
        v.sort_by_key(|a| std::cmp::Reverse(a.last_used));
        v
    }

    pub fn get(&self, id: &str) -> Option<AccountRecord> {
        self.read(|s| s.accounts.iter().find(|a| a.id == id).cloned())
    }

    pub fn active(&self) -> Option<AccountRecord> {
        self.read(|s| {
            s.active
                .as_ref()
                .and_then(|id| s.accounts.iter().find(|a| &a.id == id).cloned())
        })
    }

    pub fn set_active(&self, id: Option<&str>) {
        let now = crate::platform::now();
        self.with(|s| {
            s.active = id.map(str::to_string);
            if let Some(id) = id
                && let Some(a) = s.accounts.iter_mut().find(|a| a.id == id)
            {
                a.last_used = now;
            }
        });
    }

    /// Add (or replace) an account; stores the token if given.
    pub async fn add(&self, record: AccountRecord, token: Option<&str>) -> Result<()> {
        if let Some(t) = token {
            self.secrets.set(&secret_key(&record.id), t).await?;
        }
        let url = record.instance_url.clone();
        let name = record.instance_name.clone();
        self.with(|s| {
            s.accounts.retain(|a| a.id != record.id);
            s.active = Some(record.id.clone());
            s.accounts.push(record);
        });
        self.remember_instance(&url, &name);
        Ok(())
    }

    /// Forget an account and its token.
    pub async fn remove(&self, id: &str) -> Result<()> {
        let _ = self.secrets.delete(&secret_key(id)).await;
        self.with(|s| {
            s.accounts.retain(|a| a.id != id);
            if s.active.as_deref() == Some(id) {
                s.active = s.accounts.first().map(|a| a.id.clone());
            }
        });
        Ok(())
    }

    /// Credentials to build an [`crate::Http`] for this account.
    pub async fn credentials(&self, id: &str) -> Result<Credentials> {
        let rec = self
            .get(id)
            .ok_or_else(|| ClientError::State("unknown account".into()))?;
        match rec.auth {
            AuthKind::Cookie => Ok(Credentials::Cookie),
            AuthKind::Token => match self.secrets.get(&secret_key(id)).await? {
                Some(t) => Ok(Credentials::Bearer(t)),
                None => Err(ClientError::State("signed out (token missing)".into())),
            },
        }
    }

    /// Refresh the cached name/avatar after a profile change.
    pub fn update_profile(&self, id: &str, user: &User) {
        self.with(|s| {
            if let Some(a) = s.accounts.iter_mut().find(|a| a.id == id) {
                a.username = user.username.clone();
                a.display_name = user.display_name.clone();
                a.avatar = user.avatar.clone();
            }
        });
    }

    pub fn remember_instance(&self, url: &str, name: &str) {
        let now = crate::platform::now();
        self.with(|s| {
            s.instances.retain(|i| i.url != url);
            s.instances.insert(
                0,
                KnownInstance {
                    url: url.to_string(),
                    name: name.to_string(),
                    last_used: now,
                },
            );
            s.instances.truncate(MAX_INSTANCES);
        });
    }

    pub fn known_instances(&self) -> Vec<KnownInstance> {
        self.read(|s| s.instances.clone())
    }

    pub fn forget_instance(&self, url: &str) {
        self.with(|s| s.instances.retain(|i| i.url != url));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{MemoryKv, MemorySecrets};

    fn rec(url: &str, user: UserId, auth: AuthKind) -> AccountRecord {
        AccountRecord {
            id: AccountRecord::make_id(url, user),
            instance_url: url.into(),
            instance_name: "Test".into(),
            user_id: user,
            username: "alice".into(),
            display_name: None,
            avatar: None,
            auth,
            last_used: crate::platform::now(),
        }
    }

    #[tokio::test]
    async fn accounts_roundtrip_through_storage() {
        let kv: Arc<dyn KeyValueStore> = Arc::new(MemoryKv::new());
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::new());
        let a = Accounts::load(kv.clone(), secrets.clone());
        let u1 = UserId::new();
        let u2 = UserId::new();
        let r1 = rec("https://a.example", u1, AuthKind::Token);
        let r2 = rec("https://b.example", u2, AuthKind::Cookie);
        a.add(r1.clone(), Some("mk_tok")).await.unwrap();
        a.add(r2.clone(), None).await.unwrap();
        assert_eq!(a.active().unwrap().id, r2.id);
        assert_eq!(
            a.credentials(&r1.id).await.unwrap(),
            Credentials::Bearer("mk_tok".into())
        );
        assert_eq!(a.credentials(&r2.id).await.unwrap(), Credentials::Cookie);
        assert_eq!(a.known_instances().len(), 2);

        // reload from the same kv: records persist (tokens live in secrets)
        let b = Accounts::load(kv, secrets);
        assert_eq!(b.list().len(), 2);
        b.remove(&r2.id).await.unwrap();
        assert_eq!(b.active().unwrap().id, r1.id);
        // the kv store never contains the token
        assert!(!b.kv.get(KEY).unwrap().contains("mk_tok"));
    }
}
