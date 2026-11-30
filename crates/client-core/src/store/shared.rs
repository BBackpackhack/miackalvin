//! Thread-safe store wrapper with change subscriptions.

use super::{Changes, Decrypted, LocalMention, Store};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::{ChannelId, MessageId};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

type Callback = Arc<dyn Fn(&Changes) + Send + Sync>;
type MentionCallback = Arc<dyn Fn(&LocalMention) + Send + Sync>;

struct Inner {
    store: RwLock<Store>,
    subs: Mutex<Vec<(u64, Callback)>>,
    mention_subs: Mutex<Vec<(u64, MentionCallback)>>,
    next: AtomicU64,
}

/// Shared handle to a [`Store`]. Reads take a read lock; writes notify
/// subscribers *after* the lock is released, so callbacks may read freely.
#[derive(Clone)]
pub struct SharedStore {
    inner: Arc<Inner>,
}

/// Keeps a subscription alive; dropping it unsubscribes.
pub struct Subscription {
    id: u64,
    inner: Weak<Inner>,
}

impl Subscription {
    /// Keep the subscription for the lifetime of the store.
    pub fn forget(self) {
        std::mem::forget(self);
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            if let Ok(mut subs) = inner.subs.lock() {
                subs.retain(|(i, _)| *i != self.id);
            }
            if let Ok(mut subs) = inner.mention_subs.lock() {
                subs.retain(|(i, _)| *i != self.id);
            }
        }
    }
}

impl Default for SharedStore {
    fn default() -> Self {
        Self::new(Store::default())
    }
}

impl SharedStore {
    pub fn new(store: Store) -> Self {
        Self {
            inner: Arc::new(Inner {
                store: RwLock::new(store),
                subs: Mutex::new(Vec::new()),
                mention_subs: Mutex::new(Vec::new()),
                next: AtomicU64::new(1),
            }),
        }
    }

    /// Run `f` with shared access.
    pub fn read<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        match self.inner.store.read() {
            Ok(g) => f(&g),
            Err(poisoned) => f(&poisoned.into_inner()),
        }
    }

    /// Run a mutation that reports its own [`Changes`], then notify.
    pub fn update<R>(&self, f: impl FnOnce(&mut Store) -> (R, Changes)) -> R {
        let (r, changes) = {
            let mut g = match self.inner.store.write() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            f(&mut g)
        };
        self.notify(&changes);
        r
    }

    /// Run a mutation returning [`Changes`] and notify.
    pub fn mutate(&self, f: impl FnOnce(&mut Store) -> Changes) -> Changes {
        self.update(|s| {
            let c = f(s);
            (c.clone(), c)
        })
    }

    /// Apply a gateway event and notify.
    pub fn apply(&self, event: &Event) -> Changes {
        self.mutate(|s| s.apply(event))
    }

    pub fn notify(&self, changes: &Changes) {
        if changes.is_empty() {
            return;
        }
        let subs: Vec<Callback> = match self.inner.subs.lock() {
            Ok(g) => g.iter().map(|(_, c)| c.clone()).collect(),
            Err(_) => return,
        };
        for cb in subs {
            cb(changes);
        }
    }

    /// Store a decryption result ([`Store::store_decrypted`]). A fresh
    /// mention of the current user found in the plaintext is counted
    /// locally and reported to [`SharedStore::on_local_mention`] listeners.
    pub fn record_decrypted(
        &self,
        channel: ChannelId,
        message: MessageId,
        d: Decrypted,
    ) -> Option<LocalMention> {
        let found = self.update(|s| s.store_decrypted(channel, message, d));
        if let Some(lm) = &found {
            let subs: Vec<MentionCallback> = match self.inner.mention_subs.lock() {
                Ok(g) => g.iter().map(|(_, c)| c.clone()).collect(),
                Err(_) => return found,
            };
            for cb in subs {
                cb(lm);
            }
        }
        found
    }

    /// Be told about mentions found in decrypted E2EE messages (see
    /// [`SharedStore::record_decrypted`]). Keep the [`Subscription`] alive.
    pub fn on_local_mention(
        &self,
        f: impl Fn(&LocalMention) + Send + Sync + 'static,
    ) -> Subscription {
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut subs) = self.inner.mention_subs.lock() {
            subs.push((id, Arc::new(f)));
        }
        Subscription {
            id,
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Be told about every change. Keep the returned [`Subscription`] alive.
    pub fn subscribe(&self, f: impl Fn(&Changes) + Send + Sync + 'static) -> Subscription {
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut subs) = self.inner.subs.lock() {
            subs.push((id, Arc::new(f)));
        }
        Subscription {
            id,
            inner: Arc::downgrade(&self.inner),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Slices;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn subscriptions_fire_and_unsubscribe() {
        let s = SharedStore::default();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let sub = s.subscribe(move |c| {
            assert!(c.contains(Slices::NOTICES));
            h.fetch_add(1, Ordering::SeqCst);
        });
        s.apply(&Event::Notice {
            message: "hi".into(),
        });
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // callbacks may read the store
        let s2 = s.clone();
        let _sub2 = s.subscribe(move |_| {
            s2.read(|st| st.version(Slices::NOTICES));
        });
        drop(sub);
        s.apply(&Event::Notice {
            message: "again".into(),
        });
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(s.read(|st| st.version(Slices::NOTICES)) > 0);
    }
}
