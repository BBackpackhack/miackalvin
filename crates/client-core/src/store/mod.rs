//! Normalised client state.
//!
//! [`Store`] holds everything the UI renders. It is mutated only through
//! [`Store::apply`] (gateway events) and a handful of local operations
//! (history pages, optimistic sends, acks). Every mutation returns a
//! [`Changes`] set and bumps a monotonically increasing version per
//! [`Slices`] bit (plus one per channel's message list), so any UI framework
//! can cheaply decide what to re-render. [`SharedStore`] wraps a store in a
//! lock and fans out change notifications to subscribers.

mod e2ee;
mod messages;
mod rail_layout;
mod shared;
mod views;

#[cfg(test)]
mod tests;

pub use messages::{ChannelMessages, PageKind, PendingMessage, PendingState};
pub use rail_layout::{RailDrag, RailDrop, rail_move};
pub use shared::{SharedStore, Subscription};
pub use views::*;

use crate::gateway::ConnectionState;
use miackalvin_proto::gateway::{Event, Ready};
use miackalvin_proto::models::*;
use miackalvin_proto::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

bitflags::bitflags! {
    /// Independently versioned parts of the store.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Slices: u32 {
        const ME            = 1 << 0;
        const USERS         = 1 << 1;
        const GUILDS        = 1 << 2;
        const CHANNELS      = 1 << 3;
        const ROLES         = 1 << 4;
        const MEMBERS       = 1 << 5;
        const MESSAGES      = 1 << 6;
        const READ_STATES   = 1 << 7;
        const PRESENCES     = 1 << 8;
        const VOICE         = 1 << 9;
        const RELATIONSHIPS = 1 << 10;
        const SETTINGS      = 1 << 11;
        const TYPING        = 1 << 12;
        const EXPRESSIONS   = 1 << 13;
        const EVENTS        = 1 << 14;
        const CONNECTION    = 1 << 15;
        const NOTICES       = 1 << 16;
        const INVITES       = 1 << 17;
        const INSTANCE      = 1 << 18;
        /// E2EE manager state ([`Store::e2ee`]).
        const E2EE          = 1 << 19;
    }
}

impl Slices {
    pub const COUNT: usize = 20;

    /// Index of a single-bit slice (for version arrays).
    pub fn index(self) -> Option<usize> {
        (self.bits().count_ones() == 1).then(|| self.bits().trailing_zeros() as usize)
    }
}

/// What a mutation touched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub slices: Slices,
    /// Channels whose message list (or pending sends) changed.
    pub channels: BTreeSet<ChannelId>,
    /// Guilds whose member list changed.
    pub guilds: BTreeSet<GuildId>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.slices.is_empty() && self.channels.is_empty() && self.guilds.is_empty()
    }
    pub fn contains(&self, s: Slices) -> bool {
        self.slices.intersects(s)
    }
    fn add(&mut self, s: Slices) {
        self.slices |= s;
    }
    fn channel(&mut self, c: ChannelId) {
        self.slices |= Slices::MESSAGES;
        self.channels.insert(c);
    }
    fn members(&mut self, g: GuildId) {
        self.slices |= Slices::MEMBERS;
        self.guilds.insert(g);
    }
    pub fn merge(&mut self, other: Changes) {
        self.slices |= other.slices;
        self.channels.extend(other.channels);
        self.guilds.extend(other.guilds);
    }
}

/// Decryption result for an E2EE message.
#[derive(Clone, Debug, PartialEq)]
pub enum Decrypted {
    Ok(E2eeMessageBody),
    Failed(String),
}

/// A mention of the current user found in a decrypted E2EE message.
///
/// The server can't see mentions inside ciphertext, so they are detected
/// and counted locally (never reported back to the server). See
/// [`Store::store_decrypted`] and [`Store::local_mention_count`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalMention {
    pub channel: ChannelId,
    pub message: MessageId,
    pub guild: Option<GuildId>,
    /// The server already counted this message as a mention (every message
    /// in a DM / group DM, reply pings), so it must not be added again.
    pub server_counted: bool,
}

/// Everything known about a guild the user is in.
#[derive(Clone, Debug, PartialEq)]
pub struct GuildState {
    pub guild: Guild,
    /// Sorted by position, highest first.
    pub roles: Vec<Role>,
    /// The current user's member object.
    pub me: Member,
    /// Lazily populated member cache (MEMBERS_CHUNK / MEMBER_* / messages).
    pub members: HashMap<UserId, Member>,
    pub emojis: Vec<Emoji>,
    pub stickers: Vec<Sticker>,
    pub sounds: Vec<Sound>,
    pub events: Vec<ScheduledEvent>,
    pub onboarding: Option<Onboarding>,
}

impl GuildState {
    fn from_full(g: GuildFull) -> Self {
        let mut roles = g.roles;
        sort_roles(&mut roles);
        let mut members = HashMap::new();
        members.insert(g.me.user.id, g.me.clone());
        Self {
            guild: g.guild,
            roles,
            me: g.me,
            members,
            emojis: g.emojis,
            stickers: g.stickers,
            sounds: g.sounds,
            events: g.scheduled_events,
            onboarding: None,
        }
    }

    pub fn role(&self, id: RoleId) -> Option<&Role> {
        self.roles.iter().find(|r| r.id == id)
    }
}

fn sort_roles(roles: &mut [Role]) {
    roles.sort_by(|a, b| b.position.cmp(&a.position).then(a.id.cmp(&b.id)));
}

/// Default number of messages kept per channel window.
pub const DEFAULT_WINDOW: usize = 250;
/// How long a TYPING_START is shown.
pub const TYPING_TTL: chrono::Duration = chrono::Duration::seconds(limits::TYPING_TTL_SECS as i64);

#[derive(Clone, Debug)]
pub struct Store {
    pub(crate) me: Option<CurrentUser>,
    pub(crate) session_id: Option<String>,
    pub(crate) instance: Option<InstanceInfo>,
    pub(crate) device_id: Option<DeviceId>,
    pub(crate) users: HashMap<UserId, User>,
    pub(crate) guilds: HashMap<GuildId, GuildState>,
    pub(crate) channels: HashMap<ChannelId, Channel>,
    pub(crate) messages: HashMap<ChannelId, ChannelMessages>,
    pub(crate) read_states: HashMap<ChannelId, ReadState>,
    pub(crate) presences: HashMap<UserId, Presence>,
    pub(crate) voice_states: HashMap<UserId, VoiceState>,
    pub(crate) relationships: HashMap<UserId, Relationship>,
    pub(crate) settings: UserSettings,
    pub(crate) typing: HashMap<ChannelId, Vec<(UserId, Timestamp)>>,
    pub(crate) last_pin_at: HashMap<ChannelId, Option<Timestamp>>,
    pub(crate) decrypted: HashMap<MessageId, Decrypted>,
    /// Unread E2EE messages mentioning us, per channel → `server_counted`.
    pub(crate) local_mentions: HashMap<ChannelId, BTreeMap<MessageId, bool>>,
    pub(crate) e2ee: crate::e2ee::E2eeView,
    pub(crate) notices: Vec<String>,
    pub(crate) voice_join: Option<VoiceJoinInfo>,
    pub(crate) connection: ConnectionState,
    pub(crate) ready: bool,
    versions: [u64; Slices::COUNT],
    channel_versions: HashMap<ChannelId, u64>,
    member_versions: HashMap<GuildId, u64>,
    clock: u64,
    window: usize,
}

impl Default for Store {
    fn default() -> Self {
        Self::new(DEFAULT_WINDOW)
    }
}

impl Store {
    pub fn new(window: usize) -> Self {
        Self {
            me: None,
            session_id: None,
            instance: None,
            device_id: None,
            users: HashMap::new(),
            guilds: HashMap::new(),
            channels: HashMap::new(),
            messages: HashMap::new(),
            read_states: HashMap::new(),
            presences: HashMap::new(),
            voice_states: HashMap::new(),
            relationships: HashMap::new(),
            settings: UserSettings::default(),
            typing: HashMap::new(),
            last_pin_at: HashMap::new(),
            decrypted: HashMap::new(),
            local_mentions: HashMap::new(),
            e2ee: Default::default(),
            notices: Vec::new(),
            voice_join: None,
            connection: ConnectionState::Idle,
            ready: false,
            versions: [0; Slices::COUNT],
            channel_versions: HashMap::new(),
            member_versions: HashMap::new(),
            clock: 0,
            window: window.max(10),
        }
    }

    // ── versions ──────────────────────────────────────────────────────────

    /// Version of a slice (single bit); increases on every change.
    pub fn version(&self, slice: Slices) -> u64 {
        slice.index().map_or(0, |i| self.versions[i])
    }

    /// Version of one channel's message list.
    pub fn channel_version(&self, channel: ChannelId) -> u64 {
        self.channel_versions.get(&channel).copied().unwrap_or(0)
    }

    /// Version of one guild's member cache.
    pub fn members_version(&self, guild: GuildId) -> u64 {
        self.member_versions.get(&guild).copied().unwrap_or(0)
    }

    fn commit(&mut self, changes: &Changes) {
        if changes.is_empty() {
            return;
        }
        self.clock += 1;
        let v = self.clock;
        for (i, slot) in self.versions.iter_mut().enumerate() {
            if changes.slices.bits() & (1 << i) != 0 {
                *slot = v;
            }
        }
        for c in &changes.channels {
            self.channel_versions.insert(*c, v);
        }
        for g in &changes.guilds {
            self.member_versions.insert(*g, v);
        }
    }

    pub fn window_size(&self) -> usize {
        self.window
    }

    // ── gateway events ────────────────────────────────────────────────────

    /// Apply one gateway event. Handles every [`Event`] variant; variants
    /// that carry no persistent state (voice signalling, MLS, interactions,
    /// soundboard) are no-ops here and are routed to hooks by the client.
    pub fn apply(&mut self, event: &Event) -> Changes {
        let mut ch = Changes::default();
        self.apply_inner(event, &mut ch);
        self.commit(&ch);
        ch
    }

    fn cache_user(&mut self, u: &User, ch: &mut Changes) {
        if self.users.get(&u.id) != Some(u) {
            self.users.insert(u.id, u.clone());
            ch.add(Slices::USERS);
        }
    }

    /// A user's public profile changed: update every copy the store holds.
    fn apply_user(&mut self, u: &User, ch: &mut Changes) {
        self.cache_user(u, ch);
        for g in self.guilds.values_mut() {
            if let Some(m) = g.members.get_mut(&u.id) {
                m.user = u.clone();
                ch.guilds.insert(g.guild.id);
                ch.slices |= Slices::MEMBERS;
            }
        }
        if let Some(r) = self.relationships.get_mut(&u.id) {
            r.user = u.clone();
            ch.add(Slices::RELATIONSHIPS);
        }
        for c in self.channels.values_mut() {
            if let Some(x) = c.recipients.iter_mut().find(|x| x.id == u.id) {
                *x = u.clone();
                ch.slices |= Slices::CHANNELS;
            }
        }
    }

    fn my_id(&self) -> Option<UserId> {
        self.me.as_ref().map(|m| m.profile.user.id)
    }

    fn load_ready(&mut self, r: &Ready, ch: &mut Changes) {
        // Full resync: anything we had may be stale.
        let pending: HashMap<ChannelId, Vec<PendingMessage>> = self
            .messages
            .drain()
            .filter(|(_, w)| !w.pending.is_empty())
            .map(|(c, w)| (c, w.pending))
            .collect();
        let connection = std::mem::take(&mut self.connection);
        let versions = self.versions;
        let channel_versions = std::mem::take(&mut self.channel_versions);
        let member_versions = std::mem::take(&mut self.member_versions);
        let clock = self.clock;
        let decrypted = std::mem::take(&mut self.decrypted);
        // Local (E2EE) mentions survive a resync: the server can't restore them.
        let local_mentions = std::mem::take(&mut self.local_mentions);
        let e2ee = std::mem::take(&mut self.e2ee);
        *self = Store::new(self.window);
        self.e2ee = e2ee;
        self.connection = connection;
        self.versions = versions;
        self.channel_versions = channel_versions;
        self.member_versions = member_versions;
        self.clock = clock;
        self.decrypted = decrypted;
        self.local_mentions = local_mentions;

        self.session_id = Some(r.session_id.clone());
        self.me = Some(r.user.clone());
        self.instance = Some(r.instance.clone());
        self.device_id = r.device_id;
        self.settings = r.settings.clone();
        self.users
            .insert(r.user.profile.user.id, r.user.profile.user.clone());
        for g in &r.guilds {
            self.insert_guild(g.clone(), ch);
        }
        for c in &r.private_channels {
            for u in &c.recipients {
                self.users.insert(u.id, u.clone());
            }
            self.channels.insert(c.id, c.clone());
        }
        for rs in &r.read_states {
            self.read_states.insert(rs.channel_id, rs.clone());
        }
        for rel in &r.relationships {
            self.users.insert(rel.user.id, rel.user.clone());
            self.relationships.insert(rel.user.id, rel.clone());
        }
        for p in &r.presences {
            self.presences.insert(p.user_id, p.clone());
        }
        for (c, p) in pending {
            let w = self.messages.entry(c).or_default();
            w.pending = p;
            ch.channel(c);
        }
        self.ready = true;
        ch.add(Slices::all() - Slices::CONNECTION);
    }

    fn insert_guild(&mut self, g: GuildFull, ch: &mut Changes) {
        let gid = g.guild.id;
        // Drop channels of a previous incarnation of this guild.
        self.channels.retain(|_, c| c.guild_id != Some(gid));
        for c in &g.channels {
            self.channels.insert(c.id, c.clone());
        }
        for v in &g.voice_states {
            if v.channel_id.is_some() {
                self.voice_states.insert(v.user_id, v.clone());
            }
        }
        self.users.insert(g.me.user.id, g.me.user.clone());
        self.guilds.insert(gid, GuildState::from_full(g));
        ch.add(
            Slices::GUILDS
                | Slices::CHANNELS
                | Slices::ROLES
                | Slices::VOICE
                | Slices::EXPRESSIONS
                | Slices::EVENTS
                | Slices::USERS,
        );
        ch.members(gid);
    }

    fn remove_guild(&mut self, gid: GuildId, ch: &mut Changes) {
        self.guilds.remove(&gid);
        let gone: Vec<ChannelId> = self
            .channels
            .values()
            .filter(|c| c.guild_id == Some(gid))
            .map(|c| c.id)
            .collect();
        for c in gone {
            self.remove_channel(c, ch);
        }
        self.voice_states.retain(|_, v| v.guild_id != Some(gid));
        ch.add(Slices::GUILDS | Slices::CHANNELS | Slices::VOICE | Slices::READ_STATES);
        ch.members(gid);
    }

    fn remove_channel(&mut self, cid: ChannelId, ch: &mut Changes) {
        self.channels.remove(&cid);
        if self.messages.remove(&cid).is_some() {
            ch.channel(cid);
        }
        self.read_states.remove(&cid);
        self.typing.remove(&cid);
        self.last_pin_at.remove(&cid);
        ch.add(Slices::CHANNELS | Slices::READ_STATES);
    }

    fn upsert_channel(&mut self, c: &Channel, ch: &mut Changes) {
        for u in &c.recipients {
            self.cache_user(u, ch);
        }
        // Keep the newest last_message_id we know of (events can race).
        let mut c = c.clone();
        if let Some(old) = self.channels.get(&c.id)
            && old.last_message_id > c.last_message_id
        {
            c.last_message_id = old.last_message_id;
        }
        self.channels.insert(c.id, c);
        ch.add(Slices::CHANNELS);
    }

    fn upsert_member(&mut self, m: &Member, ch: &mut Changes) {
        self.cache_user(&m.user, ch);
        let me = self.my_id();
        if let Some(g) = self.guilds.get_mut(&m.guild_id) {
            if Some(m.user.id) == me {
                g.me = m.clone();
                // our roles changed → permissions/visibility may have changed
                ch.add(Slices::GUILDS | Slices::CHANNELS | Slices::ROLES);
            }
            g.members.insert(m.user.id, m.clone());
            ch.members(m.guild_id);
        }
    }

    fn with_message(
        &mut self,
        channel: ChannelId,
        id: MessageId,
        ch: &mut Changes,
        f: impl FnOnce(&mut Message, Option<UserId>),
    ) {
        let me = self.my_id();
        if let Some(m) = self.messages.get_mut(&channel).and_then(|w| w.get_mut(id)) {
            f(m, me);
            ch.channel(channel);
        }
    }

    fn apply_inner(&mut self, event: &Event, ch: &mut Changes) {
        match event {
            Event::Ready(r) => self.load_ready(r, ch),
            Event::Resumed => {}

            // ── guilds ──
            Event::GuildCreate(g) => self.insert_guild((**g).clone(), ch),
            Event::GuildUpdate(g) => {
                if let Some(s) = self.guilds.get_mut(&g.id) {
                    s.guild = g.clone();
                    ch.add(Slices::GUILDS);
                }
            }
            Event::GuildDelete { guild_id, .. } => self.remove_guild(*guild_id, ch),
            Event::GuildOnboardingUpdate {
                guild_id,
                onboarding,
            } => {
                if let Some(s) = self.guilds.get_mut(guild_id) {
                    s.onboarding = Some(onboarding.clone());
                    ch.add(Slices::GUILDS);
                }
            }

            // ── channels ──
            Event::ChannelCreate(c)
            | Event::ChannelUpdate(c)
            | Event::ThreadCreate(c)
            | Event::ThreadUpdate(c) => self.upsert_channel(c, ch),
            Event::ChannelDelete { channel_id, .. } => self.remove_channel(*channel_id, ch),
            Event::ThreadDelete { channel_id, .. } => self.remove_channel(*channel_id, ch),
            Event::ChannelPinsUpdate {
                channel_id,
                last_pin_at,
            } => {
                self.last_pin_at.insert(*channel_id, *last_pin_at);
                ch.add(Slices::CHANNELS);
            }

            // ── roles ──
            Event::RoleCreate(r) | Event::RoleUpdate(r) => {
                if let Some(g) = self.guilds.get_mut(&r.guild_id) {
                    match g.roles.iter_mut().find(|x| x.id == r.id) {
                        Some(x) => *x = r.clone(),
                        None => g.roles.push(r.clone()),
                    }
                    sort_roles(&mut g.roles);
                    ch.add(Slices::ROLES | Slices::CHANNELS);
                    ch.members(r.guild_id);
                }
            }
            Event::RoleDelete { guild_id, role_id } => {
                if let Some(g) = self.guilds.get_mut(guild_id) {
                    g.roles.retain(|r| r.id != *role_id);
                    g.me.roles.retain(|r| r != role_id);
                    for m in g.members.values_mut() {
                        m.roles.retain(|r| r != role_id);
                    }
                    ch.add(Slices::ROLES | Slices::CHANNELS);
                    ch.members(*guild_id);
                }
            }

            // ── members ──
            Event::MemberAdd(m) => {
                if let Some(g) = self.guilds.get_mut(&m.guild_id) {
                    g.guild.member_count = g.guild.member_count.saturating_add(1);
                    ch.add(Slices::GUILDS);
                }
                self.upsert_member(m, ch);
            }
            Event::MemberUpdate(m) => self.upsert_member(m, ch),
            Event::MemberRemove { guild_id, user_id } => {
                if let Some(g) = self.guilds.get_mut(guild_id) {
                    g.members.remove(user_id);
                    g.guild.member_count = g.guild.member_count.saturating_sub(1);
                    ch.add(Slices::GUILDS);
                    ch.members(*guild_id);
                }
            }
            Event::MembersChunk {
                guild_id,
                members,
                presences,
            } => {
                for m in members {
                    self.upsert_member(m, ch);
                }
                for p in presences {
                    self.presences.insert(p.user_id, p.clone());
                }
                if !presences.is_empty() {
                    ch.add(Slices::PRESENCES);
                }
                ch.members(*guild_id);
            }
            Event::BanAdd { guild_id, user_id } => {
                if let Some(g) = self.guilds.get_mut(guild_id)
                    && g.members.remove(user_id).is_some()
                {
                    ch.members(*guild_id);
                }
            }
            Event::BanRemove { .. } => {}

            // ── users & presence ──
            Event::UserUpdate(u) => self.apply_user(u, ch),
            Event::CurrentUserUpdate(me) => {
                self.me = Some((**me).clone());
                ch.add(Slices::ME | Slices::USERS);
                // Your own copies in member lists / DMs carry the profile too.
                self.apply_user(&me.profile.user, ch);
            }
            Event::PresenceUpdate(p) => {
                self.presences.insert(p.user_id, p.clone());
                ch.add(Slices::PRESENCES);
                for g in self.guilds.values() {
                    if g.members.contains_key(&p.user_id) {
                        ch.guilds.insert(g.guild.id);
                    }
                }
                if !ch.guilds.is_empty() {
                    ch.slices |= Slices::MEMBERS;
                }
            }
            Event::RelationshipAdd(r) => {
                self.cache_user(&r.user, ch);
                self.relationships.insert(r.user.id, r.clone());
                ch.add(Slices::RELATIONSHIPS);
            }
            Event::RelationshipRemove { user_id } => {
                self.relationships.remove(user_id);
                ch.add(Slices::RELATIONSHIPS);
            }
            Event::UserSettingsUpdate(s) => {
                self.settings = (**s).clone();
                ch.add(Slices::SETTINGS);
            }

            // ── messages ──
            Event::MessageCreate(m) => self.on_message_create(m, ch),
            Event::MessageUpdate(m) => {
                self.cache_user(&m.author, ch);
                // e2ee: only a new ciphertext invalidates the plaintext.
                let same_ciphertext = self
                    .messages
                    .get(&m.channel_id)
                    .and_then(|w| w.get(m.id))
                    .is_some_and(|old| old.encrypted == m.encrypted);
                if !same_ciphertext {
                    self.decrypted.remove(&m.id);
                }
                if let Some(w) = self.messages.get_mut(&m.channel_id)
                    && w.update((**m).clone())
                {
                    ch.channel(m.channel_id);
                }
            }
            Event::MessageDelete {
                channel_id,
                message_id,
            } => {
                if let Some(w) = self.messages.get_mut(channel_id)
                    && w.remove(*message_id)
                {
                    ch.channel(*channel_id);
                }
                self.decrypted.remove(message_id);
                if self
                    .local_mentions
                    .get_mut(channel_id)
                    .is_some_and(|l| l.remove(message_id).is_some())
                {
                    ch.add(Slices::READ_STATES);
                }
            }
            Event::MessageDeleteBulk {
                channel_id,
                message_ids,
            } => {
                if let Some(w) = self.messages.get_mut(channel_id) {
                    let mut any = false;
                    for id in message_ids {
                        any |= w.remove(*id);
                    }
                    if any {
                        ch.channel(*channel_id);
                    }
                }
            }
            Event::ReactionAdd {
                channel_id,
                message_id,
                user_id,
                emoji,
                burst,
            } => self.with_message(*channel_id, *message_id, ch, |m, me| {
                let mine = Some(*user_id) == me;
                match m.reactions.iter_mut().find(|r| &r.emoji == emoji) {
                    Some(r) => {
                        if *burst {
                            if !(mine && r.me_burst) {
                                r.burst_count += 1;
                            }
                            r.me_burst |= mine;
                        } else {
                            if !(mine && r.me) {
                                r.count += 1;
                            }
                            r.me |= mine;
                        }
                    }
                    None => m.reactions.push(ReactionSummary {
                        emoji: emoji.clone(),
                        count: u32::from(!*burst),
                        me: mine && !*burst,
                        burst_count: u32::from(*burst),
                        me_burst: mine && *burst,
                    }),
                }
            }),
            Event::ReactionRemove {
                channel_id,
                message_id,
                user_id,
                emoji,
                burst,
            } => self.with_message(*channel_id, *message_id, ch, |m, me| {
                let mine = Some(*user_id) == me;
                if let Some(r) = m.reactions.iter_mut().find(|r| &r.emoji == emoji) {
                    if *burst {
                        r.burst_count = r.burst_count.saturating_sub(1);
                        if mine {
                            r.me_burst = false;
                        }
                    } else {
                        r.count = r.count.saturating_sub(1);
                        if mine {
                            r.me = false;
                        }
                    }
                }
                m.reactions.retain(|r| r.count > 0 || r.burst_count > 0);
            }),
            Event::ReactionRemoveAll {
                channel_id,
                message_id,
            } => self.with_message(*channel_id, *message_id, ch, |m, _| m.reactions.clear()),
            Event::PollVote {
                channel_id,
                message_id,
                user_id,
                answer_id,
                added,
            } => self.with_message(*channel_id, *message_id, ch, |m, me| {
                if let Some(p) = m.poll.as_mut() {
                    if let Some(a) = p.answers.iter_mut().find(|a| a.id == *answer_id) {
                        if *added {
                            a.votes += 1;
                        } else {
                            a.votes = a.votes.saturating_sub(1);
                        }
                        if Some(*user_id) == me {
                            a.me_voted = *added;
                        }
                    }
                    p.total_votes = p.answers.iter().map(|a| a.votes).sum();
                }
            }),
            Event::TypingStart {
                channel_id,
                user_id,
                at,
            } => {
                if Some(*user_id) != self.my_id() {
                    let until = *at + TYPING_TTL;
                    let list = self.typing.entry(*channel_id).or_default();
                    match list.iter_mut().find(|(u, _)| u == user_id) {
                        Some(e) => e.1 = until,
                        None => list.push((*user_id, until)),
                    }
                    ch.add(Slices::TYPING);
                }
            }
            Event::ReadStateUpdate(rs) => {
                self.read_states.insert(rs.channel_id, rs.clone());
                if let Some(last) = rs.last_read_message_id {
                    self.prune_local_mentions(rs.channel_id, last);
                }
                ch.add(Slices::READ_STATES);
            }
            Event::MentionCreate { channel_id, .. } => {
                let rs = self
                    .read_states
                    .entry(*channel_id)
                    .or_insert_with(|| ReadState {
                        channel_id: *channel_id,
                        last_read_message_id: None,
                        mention_count: 0,
                    });
                rs.mention_count = rs.mention_count.saturating_add(1);
                ch.add(Slices::READ_STATES);
            }

            // ── expressions ──
            Event::EmojisUpdate { guild_id, emojis } => {
                if let Some(g) = self.guilds.get_mut(guild_id) {
                    g.emojis = emojis.clone();
                    ch.add(Slices::EXPRESSIONS);
                }
            }
            Event::StickersUpdate { guild_id, stickers } => {
                if let Some(g) = self.guilds.get_mut(guild_id) {
                    g.stickers = stickers.clone();
                    ch.add(Slices::EXPRESSIONS);
                }
            }
            Event::SoundsUpdate { guild_id, sounds } => {
                if let Some(g) = self.guilds.get_mut(guild_id) {
                    g.sounds = sounds.clone();
                    ch.add(Slices::EXPRESSIONS);
                }
            }
            Event::SoundboardPlay { .. } => {}

            // ── voice ──
            Event::VoiceStateUpdate(v) => {
                if v.channel_id.is_some() {
                    self.voice_states.insert(v.user_id, v.clone());
                } else {
                    self.voice_states.remove(&v.user_id);
                    if Some(v.user_id) == self.my_id() {
                        self.voice_join = None;
                    }
                }
                ch.add(Slices::VOICE);
            }
            Event::VoiceReady(info) => {
                self.voice_join = Some(info.clone());
                ch.add(Slices::VOICE);
            }
            Event::VoiceSignal(_) => {}

            // ── scheduled events ──
            Event::EventCreate(e) | Event::EventUpdate(e) => {
                if let Some(g) = self.guilds.get_mut(&e.guild_id) {
                    match g.events.iter_mut().find(|x| x.id == e.id) {
                        Some(x) => *x = e.clone(),
                        None => g.events.push(e.clone()),
                    }
                    g.events.sort_by_key(|e| e.start_at);
                    ch.add(Slices::EVENTS);
                }
            }
            Event::EventDelete { guild_id, event_id } => {
                if let Some(g) = self.guilds.get_mut(guild_id) {
                    g.events.retain(|e| e.id != *event_id);
                    ch.add(Slices::EVENTS);
                }
            }

            // ── invites ──
            Event::InviteCreate(_) | Event::InviteDelete { .. } => ch.add(Slices::INVITES),

            // ── e2ee / bots: handled by hooks ──
            Event::MlsMessage(_) | Event::DeviceListUpdate { .. } | Event::InteractionCreate(_) => {
            }

            Event::Notice { message } => {
                self.notices.push(message.clone());
                ch.add(Slices::NOTICES);
            }
        }
    }

    fn on_message_create(&mut self, m: &Message, ch: &mut Changes) {
        self.cache_user(&m.author, ch);
        let me = self.my_id();
        if let Some(c) = self.channels.get_mut(&m.channel_id) {
            if c.last_message_id.is_none_or(|l| l < m.id) {
                c.last_message_id = Some(m.id);
            }
            ch.add(Slices::CHANNELS | Slices::READ_STATES);
        }
        let cap = self.window;
        let w = self.messages.entry(m.channel_id).or_default();
        if w.insert_live(m.clone(), cap) {
            ch.channel(m.channel_id);
        }
        if let Some(list) = self.typing.get_mut(&m.channel_id) {
            let before = list.len();
            list.retain(|(u, _)| *u != m.author.id);
            if list.len() != before {
                ch.add(Slices::TYPING);
            }
        }
        if Some(m.author.id) == me {
            // The server marks our own messages as read.
            let rs = self
                .read_states
                .entry(m.channel_id)
                .or_insert_with(|| ReadState {
                    channel_id: m.channel_id,
                    last_read_message_id: None,
                    mention_count: 0,
                });
            if rs.last_read_message_id.is_none_or(|l| l < m.id) {
                rs.last_read_message_id = Some(m.id);
            }
            rs.mention_count = 0;
            self.prune_local_mentions(m.channel_id, m.id);
            ch.add(Slices::READ_STATES);
        }
    }

    // ── local mutations ───────────────────────────────────────────────────

    /// Merge a fetched page of history (API order: newest first).
    pub fn merge_page(
        &mut self,
        channel: ChannelId,
        page: Vec<Message>,
        kind: PageKind,
        limit: usize,
    ) -> Changes {
        let mut ch = Changes::default();
        for m in &page {
            self.cache_user(&m.author, &mut ch);
        }
        let last = self.channels.get(&channel).and_then(|c| c.last_message_id);
        // A page may reveal a newer last message than we knew of.
        if let (Some(newest), Some(c)) = (
            page.iter().map(|m| m.id).max(),
            self.channels.get_mut(&channel),
        ) && c.last_message_id.is_none_or(|l| l < newest)
        {
            c.last_message_id = Some(newest);
            ch.add(Slices::CHANNELS);
        }
        let cap = self.window;
        self.messages
            .entry(channel)
            .or_default()
            .merge_page(page, kind, limit, cap, last);
        ch.channel(channel);
        self.commit(&ch);
        ch
    }

    /// Add an optimistic message. Returns the synthetic message.
    pub fn add_pending(
        &mut self,
        channel: ChannelId,
        nonce: String,
        request: miackalvin_proto::rest::CreateMessageRequest,
    ) -> (Message, Changes) {
        let mut ch = Changes::default();
        let author = self
            .me
            .as_ref()
            .map(|m| m.profile.user.clone())
            .unwrap_or_else(|| User {
                id: UserId::NIL,
                username: "you".into(),
                display_name: None,
                avatar: None,
                flags: UserFlags::empty(),
                avatar_decoration: None,
                name_style: NameStyle::default(),
            });
        let guild_id = self.channels.get(&channel).and_then(|c| c.guild_id);
        let referenced = request.reply_to.and_then(|r| {
            self.messages
                .get(&channel)
                .and_then(|w| w.get(r))
                .map(|m| Box::new(m.clone()))
        });
        let message = Message {
            id: MessageId::new(),
            channel_id: channel,
            guild_id,
            author,
            kind: if request.reply_to.is_some() {
                MessageKind::Reply
            } else {
                MessageKind::Default
            },
            content: request.content.clone(),
            encrypted: None,
            flags: request.flags,
            edited_at: None,
            reply_to: request.reply_to,
            referenced,
            mentions: vec![],
            mention_roles: vec![],
            mention_everyone: false,
            attachments: vec![],
            embeds: vec![],
            reactions: vec![],
            stickers: vec![],
            pinned: false,
            thread_id: None,
            poll: None,
            webhook_id: None,
            interaction: None,
            nonce: Some(nonce.clone()),
        };
        let w = self.messages.entry(channel).or_default();
        w.pending.push(PendingMessage {
            nonce,
            message: message.clone(),
            state: PendingState::Sending,
            request,
        });
        ch.channel(channel);
        self.commit(&ch);
        (message, ch)
    }

    /// Mark a pending message as sending again (retry). Returns its request.
    pub fn retry_pending(
        &mut self,
        channel: ChannelId,
        nonce: &str,
    ) -> Option<(miackalvin_proto::rest::CreateMessageRequest, Changes)> {
        let p = self.messages.get_mut(&channel)?.pending_mut(nonce)?;
        p.state = PendingState::Sending;
        let req = p.request.clone();
        let mut ch = Changes::default();
        ch.channel(channel);
        self.commit(&ch);
        Some((req, ch))
    }

    pub fn confirm_pending(&mut self, channel: ChannelId, nonce: &str, m: Message) -> Changes {
        let mut ch = Changes::default();
        self.cache_user(&m.author, &mut ch);
        if let Some(c) = self.channels.get_mut(&channel)
            && c.last_message_id.is_none_or(|l| l < m.id)
        {
            c.last_message_id = Some(m.id);
            ch.add(Slices::CHANNELS);
        }
        let mid = m.id;
        let cap = self.window;
        if self
            .messages
            .entry(channel)
            .or_default()
            .confirm(nonce, m, cap)
        {
            ch.channel(channel);
        }
        let rs = self
            .read_states
            .entry(channel)
            .or_insert_with(|| ReadState {
                channel_id: channel,
                last_read_message_id: None,
                mention_count: 0,
            });
        if rs.last_read_message_id.is_none_or(|l| l < mid) {
            rs.last_read_message_id = Some(mid);
            ch.add(Slices::READ_STATES);
        }
        self.prune_local_mentions(channel, mid);
        self.commit(&ch);
        ch
    }

    pub fn fail_pending(&mut self, channel: ChannelId, nonce: &str, reason: String) -> Changes {
        let mut ch = Changes::default();
        if let Some(p) = self
            .messages
            .get_mut(&channel)
            .and_then(|w| w.pending_mut(nonce))
        {
            p.state = PendingState::Failed(reason);
            ch.channel(channel);
        }
        self.commit(&ch);
        ch
    }

    pub fn discard_pending(&mut self, channel: ChannelId, nonce: &str) -> Changes {
        let mut ch = Changes::default();
        if let Some(w) = self.messages.get_mut(&channel) {
            let before = w.pending.len();
            w.pending.retain(|p| p.nonce != nonce);
            if w.pending.len() != before {
                ch.channel(channel);
            }
        }
        self.commit(&ch);
        ch
    }

    /// Locally mark a channel read up to `message` (before/without the ack round-trip).
    pub fn mark_read(&mut self, channel: ChannelId, message: MessageId) -> Changes {
        let mut ch = Changes::default();
        let rs = self
            .read_states
            .entry(channel)
            .or_insert_with(|| ReadState {
                channel_id: channel,
                last_read_message_id: None,
                mention_count: 0,
            });
        if rs.last_read_message_id.is_none_or(|l| l < message) || rs.mention_count != 0 {
            if rs.last_read_message_id.is_none_or(|l| l < message) {
                rs.last_read_message_id = Some(message);
            }
            rs.mention_count = 0;
            ch.add(Slices::READ_STATES);
        }
        if self.prune_local_mentions(channel, message) {
            ch.add(Slices::READ_STATES);
        }
        self.commit(&ch);
        ch
    }

    /// Forget local mentions at or before `read` (the channel was read up to
    /// there). Returns whether any were dropped.
    fn prune_local_mentions(&mut self, channel: ChannelId, read: MessageId) -> bool {
        let Some(l) = self.local_mentions.get_mut(&channel) else {
            return false;
        };
        let before = l.len();
        l.retain(|id, _| *id > read);
        let changed = l.len() != before;
        if l.is_empty() {
            self.local_mentions.remove(&channel);
        }
        changed
    }

    pub fn set_decrypted(
        &mut self,
        channel: ChannelId,
        message: MessageId,
        d: Decrypted,
    ) -> Changes {
        self.store_decrypted(channel, message, d).1
    }

    /// Store a decryption result. If the plaintext mentions the current user
    /// (and the message is new and unread), the mention is counted locally
    /// and returned so the caller can notify the user. Nothing about it is
    /// sent to the server.
    pub fn store_decrypted(
        &mut self,
        channel: ChannelId,
        message: MessageId,
        d: Decrypted,
    ) -> (Option<LocalMention>, Changes) {
        let mut ch = Changes::default();
        let found = match &d {
            Decrypted::Ok(body) => self.detect_local_mention(channel, message, body),
            Decrypted::Failed(_) => None,
        };
        self.decrypted.insert(message, d);
        ch.channel(channel);
        if let Some(lm) = found {
            self.local_mentions
                .entry(channel)
                .or_default()
                .insert(message, lm.server_counted);
            ch.add(Slices::READ_STATES);
        }
        self.commit(&ch);
        (found, ch)
    }

    /// A fresh mention of us in a just-decrypted message, if any. Our own
    /// messages, edits (like the server, edits never notify), `@silent`
    /// messages, already-read and already-counted messages don't count.
    fn detect_local_mention(
        &self,
        channel: ChannelId,
        message: MessageId,
        body: &E2eeMessageBody,
    ) -> Option<LocalMention> {
        let me = self.my_id()?;
        let c = self.channels.get(&channel)?;
        let m = self.messages.get(&channel)?.get(message)?;
        if m.author.id == me
            || m.edited_at.is_some()
            || body.edit_of.is_some()
            || m.flags.contains(MessageFlags::SILENT)
            || self.last_read(channel).is_some_and(|l| message <= l)
            || self
                .local_mentions
                .get(&channel)
                .is_some_and(|l| l.contains_key(&message))
            || !self.body_mentions_me(c, body, me)
        {
            return None;
        }
        Some(LocalMention {
            channel,
            message,
            guild: c.guild_id,
            server_counted: c.kind.is_private() || m.mentions.contains(&me),
        })
    }

    pub fn set_connection(&mut self, state: ConnectionState) -> Changes {
        let mut ch = Changes::default();
        if self.connection != state {
            self.connection = state;
            ch.add(Slices::CONNECTION);
        }
        self.commit(&ch);
        ch
    }

    /// Drop expired typing indicators.
    pub fn prune_typing(&mut self, now: Timestamp) -> Changes {
        let mut ch = Changes::default();
        let mut any = false;
        self.typing.retain(|_, list| {
            let before = list.len();
            list.retain(|(_, until)| *until > now);
            any |= list.len() != before;
            !list.is_empty()
        });
        if any {
            ch.add(Slices::TYPING);
        }
        self.commit(&ch);
        ch
    }

    /// Take queued instance notices (for toasts).
    pub fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }

    /// Replace the settings blob locally (optimistic settings edits).
    pub fn set_settings(&mut self, s: UserSettings) -> Changes {
        let mut ch = Changes::default();
        if self.settings != s {
            self.settings = s;
            ch.add(Slices::SETTINGS);
        }
        self.commit(&ch);
        ch
    }

    /// Cache users/members fetched over REST (profiles, member search).
    pub fn insert_members(&mut self, guild: GuildId, members: &[Member]) -> Changes {
        let mut ch = Changes::default();
        for m in members {
            if m.guild_id == guild {
                self.upsert_member(m, &mut ch);
            }
        }
        self.commit(&ch);
        ch
    }

    /// Insert a guild returned by REST (create / join) before GUILD_CREATE arrives.
    pub fn insert_guild_full(&mut self, g: GuildFull) -> Changes {
        let mut ch = Changes::default();
        if !self.guilds.contains_key(&g.guild.id) {
            self.insert_guild(g, &mut ch);
        }
        self.commit(&ch);
        ch
    }

    /// Insert or update a channel returned by REST (e.g. a newly created DM).
    pub fn insert_channel(&mut self, c: &Channel) -> Changes {
        let mut ch = Changes::default();
        self.upsert_channel(c, &mut ch);
        self.commit(&ch);
        ch
    }
}
