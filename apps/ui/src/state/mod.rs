//! Reactive application state.
//!
//! [`AppCtx`] is provided at the root and is `Copy`, so any component can
//! `use_app()` and capture it in closures. The client-core store stays the
//! single source of truth; [`StoreSignals`] mirrors its per-slice version
//! counters into Leptos signals, so reading the store through
//! [`AppCtx::store`] subscribes the current view to exactly the slices it
//! uses.

mod nav;
mod ui;

pub use ui::*;

use crate::components::Toaster;
use crate::theme::Appearance;
use crate::voice::VoiceCtl;
use leptos::prelude::*;
use miackalvin_client_core::accounts::{AccountRecord, Accounts};
use miackalvin_client_core::store::{Changes, Slices, Store, Subscription};
use miackalvin_client_core::{Client, HookGuard};
use std::sync::Arc;

/// Mirror of the store's version counters.
#[derive(Clone, Copy)]
pub struct StoreSignals {
    slots: [RwSignal<u64>; Slices::COUNT],
}

impl StoreSignals {
    fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| RwSignal::new(0)),
        }
    }

    /// Subscribe the running effect/view to these slices.
    pub fn track(&self, slices: Slices) {
        for (i, s) in self.slots.iter().enumerate() {
            if slices.bits() & (1 << i) != 0 {
                s.track();
            }
        }
    }

    fn notify(&self, changes: &Changes) {
        for (i, s) in self.slots.iter().enumerate() {
            if changes.slices.bits() & (1 << i) != 0 {
                s.update(|v| *v = v.wrapping_add(1));
            }
        }
    }

    fn bump_all(&self) {
        for s in &self.slots {
            s.update(|v| *v = v.wrapping_add(1));
        }
    }
}

/// Top-level phase of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Boot,
    Auth,
    App,
}

#[derive(Clone, Copy)]
pub struct AppCtx {
    pub phase: RwSignal<Phase>,
    pub client: RwSignal<Option<Client>>,
    pub account: RwSignal<Option<AccountRecord>>,
    pub accounts: StoredValue<Arc<Accounts>>,
    pub sig: StoreSignals,
    pub ui: UiState,
    pub appearance: RwSignal<Appearance>,
    pub toaster: Toaster,
    pub voice: VoiceCtl,
    /// Ticks every few seconds (typing expiry, relative times).
    pub clock: RwSignal<u64>,
    subscription: StoredValue<Option<Subscription>>,
    hook: StoredValue<Option<HookGuard>>,
}

pub fn use_app() -> AppCtx {
    expect_context::<AppCtx>()
}

impl AppCtx {
    pub fn new(accounts: Arc<Accounts>, appearance: Appearance) -> Self {
        Self {
            phase: RwSignal::new(Phase::Boot),
            client: RwSignal::new(None),
            account: RwSignal::new(None),
            accounts: StoredValue::new(accounts),
            sig: StoreSignals::new(),
            ui: UiState::new(),
            appearance: RwSignal::new(appearance),
            toaster: Toaster::new(),
            voice: VoiceCtl::new(),
            clock: RwSignal::new(0),
            subscription: StoredValue::new(None),
            hook: StoredValue::new(None),
        }
    }

    /// Read the store, tracking `slices` (and the active client).
    pub fn store<R: Default>(&self, slices: Slices, f: impl FnOnce(&Store) -> R) -> R {
        self.sig.track(slices);
        self.client
            .with(|c| c.as_ref().map(|c| c.store().read(f)))
            .unwrap_or_default()
    }

    /// Read the store without tracking.
    pub fn peek<R: Default>(&self, f: impl FnOnce(&Store) -> R) -> R {
        self.client
            .with_untracked(|c| c.as_ref().map(|c| c.store().read(f)))
            .unwrap_or_default()
    }

    pub fn client(&self) -> Option<Client> {
        self.client.get_untracked()
    }

    /// Install a signed-in client: bridge its store, hook voice, connect.
    pub fn set_client(&self, client: Option<Client>, account: Option<AccountRecord>) {
        if let Some(old) = self.client.get_untracked() {
            old.disconnect();
        }
        self.subscription.set_value(None);
        self.hook.set_value(None);
        self.ui.reset();
        if let Some(c) = &client {
            let sig = self.sig;
            self.subscription
                .set_value(Some(c.store().subscribe(move |ch| sig.notify(ch))));
            let voice = self.voice;
            let toaster = self.toaster;
            let media_base = c.http().base_url().to_string();
            self.hook.set_value(Some(c.on_event(move |ev| {
                voice.handle_event(ev, &media_base);
                if let miackalvin_proto::gateway::Event::Notice { message } = ev {
                    toaster.warning("Instance notice", message.clone());
                }
            })));
            c.connect();
        }
        self.account.set(account);
        self.client.set(client);
        self.sig.bump_all();
    }

    pub fn me(&self) -> Option<miackalvin_proto::UserId> {
        self.store(Slices::ME, |s| s.my_user_id())
    }

    /// Run an async client call, toasting errors.
    pub fn spawn<F, Fut>(&self, what: &'static str, f: F)
    where
        F: FnOnce(Client) -> Fut + 'static,
        Fut: std::future::Future<Output = miackalvin_client_core::Result<()>> + 'static,
    {
        let Some(c) = self.client() else { return };
        let toaster = self.toaster;
        leptos::task::spawn_local(async move {
            if let Err(e) = f(c).await {
                toaster.error(what, e.user_message());
            }
        });
    }
}
