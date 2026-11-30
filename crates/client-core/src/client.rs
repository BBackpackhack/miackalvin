//! [`Client`]: one signed-in session on one instance.
//!
//! Ties together the REST client, the gateway connection, the store and the
//! E2EE hook, and implements the higher-level flows the UI needs: optimistic
//! sends with nonce reconciliation, history paging, acks, typing throttling,
//! guild subscriptions and voice state.

use crate::e2ee::{E2ee, E2eeContext, E2eeStatus, NoE2ee};
use crate::error::{ClientError, Result};
use crate::gateway::{self, ConnectionState, GatewayHandle, GatewayOptions, GatewayOutput};
use crate::http::{Credentials, Http, ProgressFn, UploadFile};
use crate::platform;
use crate::store::{Decrypted, PageKind, SharedStore, Store};
use miackalvin_proto::gateway::{Event, Subscribe, UpdatePresence, UpdateVoiceState};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// Messages fetched per history page.
pub const PAGE_SIZE: u32 = limits::MESSAGE_PAGE_DEFAULT;
/// Minimum interval between typing notifications per channel.
const TYPING_THROTTLE_MS: f64 = 8_000.0;

pub struct ClientConfig {
    /// Instance origin, or `""` for same-origin (served web client).
    pub base_url: String,
    pub credentials: Credentials,
    pub e2ee: Arc<dyn E2ee>,
    /// Messages kept per channel window.
    pub window: usize,
    /// Presence sent with Identify.
    pub presence: Option<UpdatePresence>,
}

impl ClientConfig {
    pub fn new(base_url: impl Into<String>, credentials: Credentials) -> Self {
        Self {
            base_url: base_url.into(),
            credentials,
            e2ee: Arc::new(NoE2ee),
            window: crate::store::DEFAULT_WINDOW,
            presence: None,
        }
    }
}

/// A message to send.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub content: String,
    pub reply_to: Option<MessageId>,
    /// Ping the replied-to author (default true).
    pub mention_reply: Option<bool>,
    pub attachments: Vec<AttachmentRef>,
    pub sticker_ids: Vec<StickerId>,
    pub poll: Option<NewPoll>,
    /// `@silent`: no push notifications.
    pub silent: bool,
}

impl Draft {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            ..Default::default()
        }
    }
}

type EventHook = Arc<dyn Fn(&Event) + Send + Sync>;

struct Inner {
    http: Http,
    store: SharedStore,
    e2ee: Arc<dyn E2ee>,
    presence: Option<UpdatePresence>,
    gateway: Mutex<Option<GatewayHandle>>,
    hooks: Mutex<Vec<(u64, EventHook)>>,
    next_hook: AtomicU64,
    typing_sent: Mutex<HashMap<ChannelId, f64>>,
}

/// Session handle (cheap to clone, `Send + Sync`).
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

/// Dropping it removes the event hook.
pub struct HookGuard {
    id: u64,
    inner: Weak<Inner>,
}

impl HookGuard {
    pub fn forget(self) {
        std::mem::forget(self);
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        if let Some(i) = self.inner.upgrade()
            && let Ok(mut h) = i.hooks.lock()
        {
            h.retain(|(id, _)| *id != self.id);
        }
    }
}

/// A fresh client-chosen dedupe token.
pub fn new_nonce() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

impl Client {
    pub fn new(cfg: ClientConfig) -> Self {
        let http = Http::new(cfg.base_url, cfg.credentials);
        let store = SharedStore::new(Store::new(cfg.window));
        cfg.e2ee.attach(E2eeContext {
            http: http.clone(),
            store: store.clone(),
        });
        let client = Self {
            inner: Arc::new(Inner {
                http,
                store,
                e2ee: cfg.e2ee,
                presence: cfg.presence,
                gateway: Mutex::new(None),
                hooks: Mutex::new(Vec::new()),
                next_hook: AtomicU64::new(1),
                typing_sent: Mutex::new(HashMap::new()),
            }),
        };
        // A mention found in a decrypted E2EE message that the server could
        // not count: raise the same notification as a server MENTION_CREATE
        // (event hooks only — the store already counted it locally and
        // nothing about it is sent to the server).
        let weak = Arc::downgrade(&client.inner);
        client
            .inner
            .store
            .on_local_mention(move |lm| {
                if lm.server_counted {
                    return;
                }
                if let Some(inner) = weak.upgrade() {
                    Client { inner }.run_hooks(&Event::MentionCreate {
                        channel_id: lm.channel,
                        message_id: lm.message,
                        guild_id: lm.guild,
                    });
                }
            })
            .forget();
        client
    }

    pub fn http(&self) -> &Http {
        &self.inner.http
    }

    pub fn store(&self) -> &SharedStore {
        &self.inner.store
    }

    pub fn e2ee(&self) -> &Arc<dyn E2ee> {
        &self.inner.e2ee
    }

    pub fn gateway(&self) -> Option<GatewayHandle> {
        self.inner.gateway.lock().ok().and_then(|g| g.clone())
    }

    pub fn connection_state(&self) -> ConnectionState {
        self.gateway().map(|g| g.state()).unwrap_or_default()
    }

    /// Run `f` for every gateway event, after it was applied to the store.
    /// Used by the voice engine (VOICE_*, SOUNDBOARD_PLAY) and notifications.
    pub fn on_event(&self, f: impl Fn(&Event) + Send + Sync + 'static) -> HookGuard {
        let id = self.inner.next_hook.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut h) = self.inner.hooks.lock() {
            h.push((id, Arc::new(f)));
        }
        HookGuard {
            id,
            inner: Arc::downgrade(&self.inner),
        }
    }

    // ── gateway ───────────────────────────────────────────────────────────

    /// Open the gateway connection (idempotent).
    pub fn connect(&self) {
        let Ok(mut slot) = self.inner.gateway.lock() else {
            return;
        };
        if slot.is_some() {
            return;
        }
        let mut opts = GatewayOptions::new(
            self.inner.http.gateway_url(),
            self.inner.http.credentials().gateway_token(),
        );
        opts.presence = self.inner.presence.clone();
        let weak = Arc::downgrade(&self.inner);
        let handle = gateway::spawn(opts, move |out| {
            if let Some(inner) = weak.upgrade() {
                Client { inner }.handle_output(out);
            }
        });
        *slot = Some(handle);
    }

    /// Close the gateway connection.
    pub fn disconnect(&self) {
        if let Some(g) = self.inner.gateway.lock().ok().and_then(|mut g| g.take()) {
            g.shutdown();
        }
    }

    fn handle_output(&self, out: GatewayOutput) {
        match out {
            GatewayOutput::State(st) => {
                self.inner.store.mutate(|s| s.set_connection(st));
            }
            GatewayOutput::Dispatch { event, .. } => self.handle_event(*event),
        }
    }

    fn handle_event(&self, event: Event) {
        self.inner.store.apply(&event);
        if let Event::MessageCreate(m) | Event::MessageUpdate(m) = &event
            && m.encrypted.is_some()
        {
            self.decrypt_messages(vec![(**m).clone()]);
        }
        // MLS envelopes, device lists, membership changes, READY.
        self.inner.e2ee.on_event(&event);
        self.run_hooks(&event);
    }

    fn run_hooks(&self, event: &Event) {
        let hooks: Vec<EventHook> = self
            .inner
            .hooks
            .lock()
            .map(|h| h.iter().map(|(_, f)| f.clone()).collect())
            .unwrap_or_default();
        for h in hooks {
            h(event);
        }
    }

    fn decrypt_messages(&self, msgs: Vec<Message>) {
        if self.inner.e2ee.status() != E2eeStatus::Ready {
            return;
        }
        let mut msgs: Vec<Message> = msgs
            .into_iter()
            .filter(|m| m.encrypted.is_some())
            .filter(|m| self.inner.store.read(|s| s.decrypted(m.id).is_none()))
            .collect();
        // MLS ratchets forward: decrypt in send order.
        msgs.sort_by_key(|m| m.id);
        if msgs.is_empty() {
            return;
        }
        let this = self.clone();
        platform::spawn(async move {
            for m in msgs {
                let Some(channel) = this.inner.store.read(|s| s.channel(m.channel_id).cloned())
                else {
                    continue;
                };
                let d = match this.inner.e2ee.decrypt(&channel, &m).await {
                    Ok(body) => Decrypted::Ok(body),
                    Err(e) => Decrypted::Failed(crate::e2ee::manager::e2ee_message(&e)),
                };
                // Mentions inside the plaintext are counted locally and
                // reported through `on_local_mention` (see `Client::new`).
                this.inner.store.record_decrypted(m.channel_id, m.id, d);
            }
        });
    }

    /// Ask for the member list + typing events of the guild being viewed.
    pub fn subscribe_guild(&self, guild: GuildId, channels: Vec<ChannelId>) {
        if let Some(g) = self.gateway() {
            g.subscribe(Subscribe {
                guild_id: guild,
                channels,
                members: true,
            });
        }
    }

    /// Request members we don't know yet (e.g. mentioned users).
    pub fn request_members(&self, guild: GuildId, users: Vec<UserId>) {
        if let Some(g) = self.gateway() {
            g.request_members(guild, users);
        }
    }

    /// Request unknown authors/mentions of a channel's loaded messages.
    pub fn request_unknown_members(&self, guild: GuildId, channel: ChannelId) {
        let ids = self.inner.store.read(|s| s.unknown_members(guild, channel));
        self.request_members(guild, ids);
    }

    pub fn set_presence(&self, status: Status, custom_status: Option<CustomStatus>) {
        let p = UpdatePresence {
            status,
            custom_status,
            activities: vec![],
            afk: false,
        };
        if let Some(me) = self.inner.store.read(|s| s.my_user_id()) {
            // Reflect our own presence immediately.
            let local = Presence {
                user_id: me,
                status: p.status,
                custom_status: p.custom_status.clone(),
                activities: vec![],
            };
            self.inner.store.apply(&Event::PresenceUpdate(local));
        }
        if let Some(g) = self.gateway() {
            g.update_presence(p);
        }
    }

    /// Join (or move to) a voice channel.
    pub fn join_voice(&self, guild: Option<GuildId>, channel: ChannelId, mute: bool, deaf: bool) {
        if let Some(g) = self.gateway() {
            g.update_voice_state(UpdateVoiceState {
                guild_id: guild,
                channel_id: Some(channel),
                self_mute: mute,
                self_deaf: deaf,
                self_video: false,
                self_stream: false,
            });
        }
    }

    /// Update self mute/deaf while staying in the current channel.
    pub fn set_voice_flags(&self, mute: bool, deaf: bool) {
        let current = self.inner.store.read(|s| s.my_voice_state().cloned());
        if let (Some(g), Some(v)) = (self.gateway(), current) {
            g.update_voice_state(UpdateVoiceState {
                guild_id: v.guild_id,
                channel_id: v.channel_id,
                self_mute: mute,
                self_deaf: deaf,
                self_video: v.video,
                self_stream: v.streaming,
            });
        }
    }

    pub fn leave_voice(&self) {
        let guild = self
            .inner
            .store
            .read(|s| s.my_voice_state().and_then(|v| v.guild_id));
        if let Some(g) = self.gateway() {
            g.update_voice_state(UpdateVoiceState {
                guild_id: guild,
                channel_id: None,
                self_mute: false,
                self_deaf: false,
                self_video: false,
                self_stream: false,
            });
        }
    }

    // ── history ───────────────────────────────────────────────────────────

    async fn fetch_page(&self, channel: ChannelId, q: MessagesQuery, kind: PageKind) -> Result<()> {
        let limit = q.limit.unwrap_or(PAGE_SIZE) as usize;
        let page = self.inner.http.messages(channel, &q).await?;
        let encrypted: Vec<Message> = page
            .iter()
            .filter(|m| m.encrypted.is_some())
            .cloned()
            .collect();
        self.inner
            .store
            .mutate(|s| s.merge_page(channel, page, kind, limit));
        self.decrypt_messages(encrypted);
        Ok(())
    }

    /// Load (or refresh) the newest page of a channel.
    pub async fn load_latest(&self, channel: ChannelId) -> Result<()> {
        self.fetch_page(
            channel,
            MessagesQuery {
                limit: Some(PAGE_SIZE),
                ..Default::default()
            },
            PageKind::Latest,
        )
        .await
    }

    /// Load the latest page unless the window is already loaded & attached.
    pub async fn ensure_loaded(&self, channel: ChannelId) -> Result<()> {
        self.prepare_e2ee(channel);
        let fresh = self.inner.store.read(|s| {
            s.messages(channel)
                .is_some_and(|w| w.loaded && w.is_attached())
        });
        if fresh {
            Ok(())
        } else {
            self.load_latest(channel).await
        }
    }

    /// Load older history. Returns whether even older messages exist.
    pub async fn load_older(&self, channel: ChannelId) -> Result<bool> {
        let oldest = self.inner.store.read(|s| {
            s.messages(channel)
                .filter(|w| w.loaded)
                .and_then(|w| w.oldest())
        });
        match oldest {
            None => self.load_latest(channel).await?,
            Some(before) => {
                self.fetch_page(
                    channel,
                    MessagesQuery {
                        before: Some(before),
                        limit: Some(PAGE_SIZE),
                        ..Default::default()
                    },
                    PageKind::Before(before),
                )
                .await?
            }
        }
        Ok(self
            .inner
            .store
            .read(|s| s.messages(channel).is_some_and(|w| w.has_more_before)))
    }

    /// Load newer history in a detached window. Returns whether still detached.
    pub async fn load_newer(&self, channel: ChannelId) -> Result<bool> {
        let newest = self
            .inner
            .store
            .read(|s| s.messages(channel).and_then(|w| w.newest()));
        let Some(after) = newest else {
            self.load_latest(channel).await?;
            return Ok(false);
        };
        self.fetch_page(
            channel,
            MessagesQuery {
                after: Some(after),
                limit: Some(PAGE_SIZE),
                ..Default::default()
            },
            PageKind::After(after),
        )
        .await?;
        Ok(self
            .inner
            .store
            .read(|s| s.messages(channel).is_some_and(|w| w.has_more_after)))
    }

    /// Jump to a specific message (search results, reply previews).
    pub async fn jump_to(&self, channel: ChannelId, message: MessageId) -> Result<()> {
        let present = self.inner.store.read(|s| {
            s.messages(channel)
                .is_some_and(|w| w.get(message).is_some())
        });
        if present {
            return Ok(());
        }
        self.fetch_page(
            channel,
            MessagesQuery {
                around: Some(message),
                limit: Some(PAGE_SIZE),
                ..Default::default()
            },
            PageKind::Around(message),
        )
        .await
    }

    // ── sending ───────────────────────────────────────────────────────────

    /// Send a message optimistically: it appears immediately as pending and
    /// is reconciled with the server copy by `nonce` (MESSAGE_CREATE or the
    /// HTTP response, whichever comes first). On failure it stays in the
    /// list as failed; use [`Client::retry_message`] / [`Client::discard_message`].
    pub async fn send_message(&self, channel: ChannelId, draft: Draft) -> Result<Message> {
        let nonce = new_nonce();
        let req = CreateMessageRequest {
            content: draft.content,
            nonce: Some(nonce.clone()),
            reply_to: draft.reply_to,
            mention_reply: draft.mention_reply,
            attachments: draft.attachments,
            sticker_ids: draft.sticker_ids,
            poll: draft.poll,
            flags: if draft.silent {
                MessageFlags::SILENT
            } else {
                MessageFlags::empty()
            },
            ..Default::default()
        };
        self.inner.store.update(|s| {
            let (_, ch) = s.add_pending(channel, nonce.clone(), req.clone());
            ((), ch)
        });
        self.deliver(channel, nonce, req).await
    }

    /// Retry a failed optimistic message.
    pub async fn retry_message(&self, channel: ChannelId, nonce: &str) -> Result<Message> {
        let req = self
            .inner
            .store
            .update(|s| match s.retry_pending(channel, nonce) {
                Some((req, ch)) => (Some(req), ch),
                None => (None, Default::default()),
            });
        let req = req.ok_or_else(|| ClientError::State("message is no longer pending".into()))?;
        self.deliver(channel, nonce.to_string(), req).await
    }

    /// Drop a failed optimistic message.
    pub fn discard_message(&self, channel: ChannelId, nonce: &str) {
        self.inner
            .store
            .mutate(|s| s.discard_pending(channel, nonce));
    }

    async fn deliver(
        &self,
        channel: ChannelId,
        nonce: String,
        mut req: CreateMessageRequest,
    ) -> Result<Message> {
        let ch = self.inner.store.read(|s| s.channel(channel).cloned());
        let mut plaintext = None;
        if let Some(c) = ch.as_ref().filter(|c| c.e2ee) {
            let content = std::mem::take(&mut req.content);
            let body = E2eeMessageBody {
                // Mentions travel inside the ciphertext only; recipients
                // detect them locally after decrypting.
                mentions: crate::mentions::user_mentions(&content),
                content,
                // Keys of files uploaded with `upload_attachment`.
                attachments: self.inner.e2ee.take_attachments(&req.attachments),
                reply_to: req.reply_to,
                sticker: req.sticker_ids.first().copied(),
                edit_of: None,
            };
            // The sticker reference travels inside the ciphertext only.
            req.sticker_ids.clear();
            match self.inner.e2ee.encrypt(c, &body).await {
                Ok(payload) => {
                    req.encrypted = Some(payload);
                    plaintext = Some(body);
                }
                Err(e) => {
                    self.inner
                        .store
                        .mutate(|s| s.fail_pending(channel, &nonce, e.to_string()));
                    return Err(e);
                }
            }
        }
        match self.inner.http.create_message(channel, &req).await {
            Ok(m) => {
                if let Some(body) = plaintext {
                    // We know our own plaintext; no need to decrypt it.
                    self.inner.e2ee.remember_sent(&m, &body);
                    self.inner
                        .store
                        .mutate(|s| s.set_decrypted(channel, m.id, Decrypted::Ok(body)));
                }
                self.inner
                    .store
                    .mutate(|s| s.confirm_pending(channel, &nonce, m.clone()));
                if let Ok(mut t) = self.inner.typing_sent.lock() {
                    t.remove(&channel);
                }
                Ok(m)
            }
            Err(e) => {
                self.inner
                    .store
                    .mutate(|s| s.fail_pending(channel, &nonce, e.user_message()));
                Err(e)
            }
        }
    }

    pub async fn edit_message(
        &self,
        channel: ChannelId,
        message: MessageId,
        content: String,
    ) -> Result<Message> {
        let ch = self.inner.store.read(|s| s.channel(channel).cloned());
        if let Some(c) = ch.filter(|c| c.e2ee) {
            return self.edit_encrypted(&c, message, content).await;
        }
        let m = self
            .inner
            .http
            .edit_message(
                channel,
                message,
                &EditMessageRequest {
                    content: Some(content),
                    ..Default::default()
                },
            )
            .await?;
        self.inner
            .store
            .apply(&Event::MessageUpdate(Box::new(m.clone())));
        Ok(m)
    }

    /// E2EE edit: a fresh ciphertext whose body names the edited message.
    async fn edit_encrypted(
        &self,
        channel: &Channel,
        message: MessageId,
        content: String,
    ) -> Result<Message> {
        let previous = self.inner.store.read(|s| match s.decrypted(message) {
            Some(Decrypted::Ok(b)) => Some(b.clone()),
            _ => None,
        });
        let previous = previous.ok_or_else(|| {
            ClientError::E2ee("this message hasn't been decrypted on this device".into())
        })?;
        let body = E2eeMessageBody {
            mentions: crate::mentions::user_mentions(&content),
            content,
            edit_of: Some(message),
            ..previous
        };
        let payload = self.inner.e2ee.encrypt(channel, &body).await?;
        let m = self
            .inner
            .http
            .edit_message(
                channel.id,
                message,
                &EditMessageRequest {
                    encrypted: Some(payload),
                    ..Default::default()
                },
            )
            .await?;
        self.inner.e2ee.remember_sent(&m, &body);
        self.inner
            .store
            .apply(&Event::MessageUpdate(Box::new(m.clone())));
        self.inner
            .store
            .mutate(|s| s.set_decrypted(channel.id, message, Decrypted::Ok(body)));
        Ok(m)
    }

    /// Upload a file for a message in `channel`: E2EE channels get it
    /// encrypted client-side (the key travels inside the message), others a
    /// normal attachment upload.
    pub async fn upload_attachment(
        &self,
        channel: ChannelId,
        file: UploadFile,
        progress: Option<ProgressFn>,
    ) -> Result<AttachmentRef> {
        let e2ee = self
            .inner
            .store
            .read(|s| s.channel(channel).map(|c| c.e2ee))
            .unwrap_or(false);
        if e2ee {
            return self.inner.e2ee.upload_attachment(file, progress).await;
        }
        let filename = file.filename.clone();
        let r = self
            .inner
            .http
            .upload_with_progress(UploadKind::Attachment, file, progress)
            .await?;
        Ok(AttachmentRef {
            upload_id: r.upload_id,
            filename: Some(filename),
            spoiler: false,
            description: None,
            waveform: None,
        })
    }

    /// Opening an E2EE channel: join or create its MLS group in the background.
    fn prepare_e2ee(&self, channel: ChannelId) {
        let e2ee = self
            .inner
            .store
            .read(|s| s.channel(channel).map(|c| c.e2ee))
            .unwrap_or(false);
        if e2ee && self.inner.e2ee.status() == E2eeStatus::Ready {
            let e = self.inner.e2ee.clone();
            platform::spawn(async move { e.prepare_channel(channel).await });
        }
    }

    pub async fn delete_message(&self, channel: ChannelId, message: MessageId) -> Result<()> {
        self.inner.http.delete_message(channel, message).await?;
        self.inner.store.apply(&Event::MessageDelete {
            channel_id: channel,
            message_id: message,
        });
        Ok(())
    }

    /// Add our reaction, or remove it if already present.
    pub async fn toggle_reaction(
        &self,
        channel: ChannelId,
        message: MessageId,
        emoji: ReactionEmoji,
    ) -> Result<()> {
        let mine = self.inner.store.read(|s| {
            s.messages(channel)
                .and_then(|w| w.get(message))
                .and_then(|m| m.reactions.iter().find(|r| r.emoji == emoji))
                .is_some_and(|r| r.me)
        });
        if mine {
            self.inner
                .http
                .remove_own_reaction(channel, message, &emoji)
                .await
        } else {
            self.inner
                .http
                .add_reaction(channel, message, &emoji, false)
                .await
        }
    }

    /// Mark a channel read up to its newest message (local first, then ack).
    pub async fn ack(&self, channel: ChannelId) -> Result<()> {
        let Some(last) = self
            .inner
            .store
            .read(|s| s.channel(channel).and_then(|c| c.last_message_id))
        else {
            return Ok(());
        };
        let changed = self.inner.store.mutate(|s| s.mark_read(channel, last));
        if changed.is_empty() {
            return Ok(());
        }
        self.inner
            .http
            .ack(channel, &AckRequest { message_id: last })
            .await
    }

    /// Send a typing notification (throttled).
    pub async fn trigger_typing(&self, channel: ChannelId) -> Result<()> {
        let now = platform::now_ms();
        let due = self
            .inner
            .typing_sent
            .lock()
            .map(|mut t| {
                let due = t
                    .get(&channel)
                    .is_none_or(|last| now - last > TYPING_THROTTLE_MS);
                if due {
                    t.insert(channel, now);
                }
                due
            })
            .unwrap_or(false);
        if due {
            self.inner.http.typing(channel).await
        } else {
            Ok(())
        }
    }

    /// Optimistically edit and persist the synced settings blob.
    pub async fn update_settings(&self, f: impl FnOnce(&mut UserSettings)) -> Result<UserSettings> {
        let mut s = self.inner.store.read(|s| s.settings().clone());
        f(&mut s);
        let previous = self.inner.store.read(|st| st.settings().clone());
        self.inner.store.mutate(|st| st.set_settings(s.clone()));
        match self.inner.http.put_settings(&s).await {
            Ok(saved) => {
                self.inner.store.mutate(|st| st.set_settings(saved.clone()));
                Ok(saved)
            }
            Err(e) => {
                self.inner.store.mutate(|st| st.set_settings(previous));
                Err(e)
            }
        }
    }

    /// Create a guild and insert it into the store immediately.
    pub async fn create_guild(&self, req: &CreateGuildRequest) -> Result<GuildFull> {
        let g = self.inner.http.create_guild(req).await?;
        self.inner.store.mutate(|s| s.insert_guild_full(g.clone()));
        Ok(g)
    }

    /// Join through an invite and insert the guild into the store immediately.
    pub async fn join_invite(&self, code: &str) -> Result<GuildFull> {
        let g = self.inner.http.join_invite(code).await?;
        self.inner.store.mutate(|s| s.insert_guild_full(g.clone()));
        Ok(g)
    }

    /// Open (or create) a DM with a user.
    pub async fn open_dm(&self, user: UserId) -> Result<ChannelId> {
        if let Some(c) = self.inner.store.read(|s| s.dm_with(user)) {
            return Ok(c);
        }
        let c = self
            .inner
            .http
            .create_dm(&CreateDmRequest {
                recipients: vec![user],
                name: None,
                // Encrypted whenever this client can do E2EE at all (even
                // while it is still starting): never silently downgrade.
                e2ee: self.inner.e2ee.status() != E2eeStatus::Unavailable,
            })
            .await?;
        let id = c.id;
        self.inner.store.mutate(|s| s.insert_channel(&c));
        // We created it: set up its MLS group now.
        self.prepare_e2ee(id);
        Ok(id)
    }

    /// Revoke the session and close the gateway.
    pub async fn logout(&self) -> Result<()> {
        let r = self.inner.http.logout().await;
        self.disconnect();
        self.inner.e2ee.shutdown();
        r
    }
}
