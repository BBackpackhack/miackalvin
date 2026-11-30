//! Read-side helpers: permission gating, unread/mention badges, sidebar
//! trees, member list grouping, guild rail ordering and display names.

use super::{ChannelMessages, Decrypted, GuildState, Store};
use crate::gateway::ConnectionState;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::{PermissionContext, RolePerms, compute_channel_permissions};
use miackalvin_proto::*;
use std::collections::HashSet;

/// Placeholder shown for E2EE messages this device can't decrypt.
pub const E2EE_PLACEHOLDER: &str = "🔒 Encrypted message (E2EE not yet enabled on this device)";
/// Placeholder while a message is being decrypted.
pub const E2EE_DECRYPTING: &str = "🔒 Decrypting…";

/// A category with its visible channels (or the uncategorised top group).
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelGroup {
    pub category: Option<Channel>,
    pub channels: Vec<Channel>,
}

/// One section of the member list.
#[derive(Clone, Debug, PartialEq)]
pub struct MemberGroup {
    /// Stable key: role id, `"online"` or `"offline"`.
    pub key: String,
    pub title: String,
    pub role: Option<RoleId>,
    pub members: Vec<UserId>,
}

/// Item in the guild rail.
#[derive(Clone, Debug, PartialEq)]
pub enum RailItem {
    Guild(GuildId),
    Folder {
        /// Index into `UserSettings::guild_folders`.
        index: usize,
        name: String,
        color: Option<Color>,
        guilds: Vec<GuildId>,
    },
}

/// Unread summary for a guild / folder / DM list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Badge {
    pub unread: bool,
    pub mentions: u32,
}

impl Badge {
    fn add(&mut self, o: Badge) {
        self.unread |= o.unread;
        self.mentions = self.mentions.saturating_add(o.mentions);
    }
}

/// What the message body should show.
#[derive(Clone, Debug, PartialEq)]
pub enum MessageText<'a> {
    Plain(&'a str),
    Decrypted(&'a E2eeMessageBody),
    /// Encrypted and not (yet) decryptable; the string is the placeholder.
    Encrypted(String),
}

fn kind_rank(k: ChannelKind) -> u8 {
    match k {
        ChannelKind::Voice | ChannelKind::Stage => 1,
        _ => 0,
    }
}

impl Store {
    // ── basics ────────────────────────────────────────────────────────────

    pub fn me(&self) -> Option<&CurrentUser> {
        self.me.as_ref()
    }
    pub fn my_user_id(&self) -> Option<UserId> {
        self.me.as_ref().map(|m| m.profile.user.id)
    }
    pub fn is_ready(&self) -> bool {
        self.ready
    }
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }
    pub fn instance(&self) -> Option<&InstanceInfo> {
        self.instance.as_ref()
    }
    pub fn device_id(&self) -> Option<DeviceId> {
        self.device_id
    }
    pub fn connection(&self) -> &ConnectionState {
        &self.connection
    }
    pub fn settings(&self) -> &UserSettings {
        &self.settings
    }
    pub fn user(&self, id: UserId) -> Option<&User> {
        self.users.get(&id)
    }
    pub fn guild(&self, id: GuildId) -> Option<&GuildState> {
        self.guilds.get(&id)
    }
    pub fn guilds(&self) -> impl Iterator<Item = &GuildState> {
        self.guilds.values()
    }
    pub fn channel(&self, id: ChannelId) -> Option<&Channel> {
        self.channels.get(&id)
    }
    pub fn channels(&self) -> impl Iterator<Item = &Channel> {
        self.channels.values()
    }
    pub fn messages(&self, channel: ChannelId) -> Option<&ChannelMessages> {
        self.messages.get(&channel)
    }
    pub fn read_state(&self, channel: ChannelId) -> Option<&ReadState> {
        self.read_states.get(&channel)
    }
    pub fn relationships(&self) -> impl Iterator<Item = &Relationship> {
        self.relationships.values()
    }
    pub fn relationship(&self, user: UserId) -> Option<&Relationship> {
        self.relationships.get(&user)
    }
    pub fn voice_state(&self, user: UserId) -> Option<&VoiceState> {
        self.voice_states.get(&user)
    }
    pub fn my_voice_state(&self) -> Option<&VoiceState> {
        self.my_user_id().and_then(|u| self.voice_states.get(&u))
    }
    pub fn voice_join_info(&self) -> Option<&VoiceJoinInfo> {
        self.voice_join.as_ref()
    }
    pub fn last_pin_at(&self, channel: ChannelId) -> Option<Timestamp> {
        self.last_pin_at.get(&channel).copied().flatten()
    }
    pub fn member(&self, guild: GuildId, user: UserId) -> Option<&Member> {
        self.guilds.get(&guild).and_then(|g| g.members.get(&user))
    }

    pub fn presence(&self, user: UserId) -> Option<&Presence> {
        self.presences.get(&user)
    }

    /// Effective status (invisible users appear offline to others).
    pub fn status(&self, user: UserId) -> Status {
        if Some(user) == self.my_user_id() {
            // The server doesn't echo our own presence unless we share a
            // guild/DM/friendship; a connected session is online.
            return self
                .presences
                .get(&user)
                .map(|p| p.status)
                .unwrap_or(Status::Online);
        }
        match self.presences.get(&user).map(|p| p.status) {
            Some(Status::Invisible) | None => Status::Offline,
            Some(s) => s,
        }
    }

    // ── permissions ───────────────────────────────────────────────────────

    fn role_perms(g: &GuildState) -> Vec<RolePerms> {
        g.roles
            .iter()
            .map(|r| RolePerms {
                id: r.id,
                position: r.position,
                permissions: r.permissions,
            })
            .collect()
    }

    /// Guild-level permissions of the current user.
    pub fn guild_permissions(&self, guild: GuildId) -> Permissions {
        let (Some(g), Some(me)) = (self.guilds.get(&guild), self.my_user_id()) else {
            return Permissions::empty();
        };
        let roles = Self::role_perms(g);
        PermissionContext {
            guild_id: guild,
            owner_id: g.guild.owner_id,
            user_id: me,
            guild_roles: &roles,
            member_roles: &g.me.roles,
            timed_out: g.me.is_timed_out(crate::platform::now()),
        }
        .base_permissions()
    }

    /// Effective permissions of the current user in a channel (threads use
    /// their parent's overwrites; DMs get [`Permissions::DM`]).
    pub fn channel_permissions(&self, channel: ChannelId) -> Permissions {
        let Some(c) = self.channels.get(&channel) else {
            return Permissions::empty();
        };
        let Some(gid) = c.guild_id else {
            return Permissions::DM;
        };
        let (Some(g), Some(me)) = (self.guilds.get(&gid), self.my_user_id()) else {
            return Permissions::empty();
        };
        let overwrites = if c.kind.is_thread() {
            c.parent_id
                .and_then(|p| self.channels.get(&p))
                .map(|p| p.overwrites.as_slice())
                .unwrap_or(&[])
        } else {
            c.overwrites.as_slice()
        };
        let roles = Self::role_perms(g);
        let ctx = PermissionContext {
            guild_id: gid,
            owner_id: g.guild.owner_id,
            user_id: me,
            guild_roles: &roles,
            member_roles: &g.me.roles,
            timed_out: g.me.is_timed_out(crate::platform::now()),
        };
        let mut p = compute_channel_permissions(&ctx, overwrites);
        if c.kind.is_thread() && p.contains(Permissions::SEND_MESSAGES_IN_THREADS) {
            p |= Permissions::SEND_MESSAGES;
        }
        // Members who haven't completed onboarding are read-only (mirrors the server).
        if g.me.pending && !p.contains(Permissions::ADMINISTRATOR) {
            p &= Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY;
        }
        p
    }

    pub fn can(&self, channel: ChannelId, perm: Permissions) -> bool {
        self.channel_permissions(channel).contains(perm)
    }

    pub fn can_view(&self, channel: ChannelId) -> bool {
        self.can(channel, Permissions::VIEW_CHANNEL)
    }

    /// Whether the composer should be enabled in this channel.
    pub fn can_send(&self, channel: ChannelId) -> bool {
        let Some(c) = self.channels.get(&channel) else {
            return false;
        };
        if c.thread.as_ref().is_some_and(|t| t.locked || t.archived) {
            return self.can(channel, Permissions::MANAGE_THREADS);
        }
        self.can(channel, Permissions::SEND_MESSAGES)
    }

    // ── sidebar ───────────────────────────────────────────────────────────

    /// Visible channels of a guild grouped by category, in display order.
    /// Categories without visible children are hidden unless the user can
    /// manage channels.
    pub fn channel_tree(&self, guild: GuildId) -> Vec<ChannelGroup> {
        let manage = self
            .guild_permissions(guild)
            .contains(Permissions::MANAGE_CHANNELS);
        let mut visible: Vec<&Channel> = self
            .channels
            .values()
            .filter(|c| c.guild_id == Some(guild) && !c.kind.is_thread())
            .filter(|c| c.kind == ChannelKind::Category || self.can_view(c.id))
            .collect();
        visible.sort_by(|a, b| {
            kind_rank(a.kind)
                .cmp(&kind_rank(b.kind))
                .then(a.position.cmp(&b.position))
                .then(a.id.cmp(&b.id))
        });
        let mut categories: Vec<&Channel> = visible
            .iter()
            .copied()
            .filter(|c| c.kind == ChannelKind::Category)
            .collect();
        categories.sort_by(|a, b| a.position.cmp(&b.position).then(a.id.cmp(&b.id)));
        let cat_ids: HashSet<ChannelId> = categories.iter().map(|c| c.id).collect();

        let mut out = Vec::new();
        let top: Vec<Channel> = visible
            .iter()
            .filter(|c| {
                c.kind != ChannelKind::Category && c.parent_id.is_none_or(|p| !cat_ids.contains(&p))
            })
            .map(|c| (*c).clone())
            .collect();
        if !top.is_empty() {
            out.push(ChannelGroup {
                category: None,
                channels: top,
            });
        }
        for cat in categories {
            let children: Vec<Channel> = visible
                .iter()
                .filter(|c| c.kind != ChannelKind::Category && c.parent_id == Some(cat.id))
                .map(|c| (*c).clone())
                .collect();
            if children.is_empty() && !manage {
                continue;
            }
            out.push(ChannelGroup {
                category: Some(cat.clone()),
                channels: children,
            });
        }
        out
    }

    /// Flat list of navigable channels (for Alt+↑/↓ and the quick switcher).
    pub fn navigable_channels(&self, guild: GuildId) -> Vec<ChannelId> {
        self.channel_tree(guild)
            .into_iter()
            .flat_map(|g| g.channels.into_iter().map(|c| c.id))
            .collect()
    }

    /// First text channel the user can read (default landing channel).
    pub fn default_channel(&self, guild: GuildId) -> Option<ChannelId> {
        let tree = self.channel_tree(guild);
        let sys = self
            .guilds
            .get(&guild)
            .and_then(|g| g.guild.system_channel_id);
        let all: Vec<&Channel> = tree.iter().flat_map(|g| g.channels.iter()).collect();
        if let Some(s) = sys
            && all.iter().any(|c| c.id == s)
        {
            return Some(s);
        }
        all.iter()
            .find(|c| {
                matches!(c.kind, ChannelKind::Text | ChannelKind::Announcement)
                    && self.can(c.id, Permissions::READ_MESSAGE_HISTORY)
            })
            .or_else(|| all.iter().find(|c| c.kind.is_text()))
            .map(|c| c.id)
    }

    /// Voice states of users connected to a channel, sorted by name.
    pub fn voice_participants(&self, channel: ChannelId) -> Vec<&VoiceState> {
        let mut v: Vec<&VoiceState> = self
            .voice_states
            .values()
            .filter(|v| v.channel_id == Some(channel))
            .collect();
        let guild = self.channels.get(&channel).and_then(|c| c.guild_id);
        v.sort_by_key(|s| self.display_name(guild, s.user_id).to_lowercase());
        v
    }

    // ── unread / mentions ─────────────────────────────────────────────────

    /// Unread = the channel has a message newer than our read marker.
    pub fn is_unread(&self, channel: ChannelId) -> bool {
        let Some(c) = self.channels.get(&channel) else {
            return false;
        };
        if !c.kind.is_text() {
            return false;
        }
        let Some(last) = c.last_message_id else {
            return false;
        };
        match self.read_states.get(&channel) {
            Some(rs) => rs.last_read_message_id.is_none_or(|r| last > r),
            None => true,
        }
    }

    /// Mentions badge: the server's count plus mentions found locally in
    /// encrypted messages that the server could not have counted.
    pub fn mention_count(&self, channel: ChannelId) -> u32 {
        let server = self
            .read_states
            .get(&channel)
            .map(|r| r.mention_count)
            .unwrap_or(0);
        server.saturating_add(self.unread_local_mentions(channel, false))
    }

    /// Unread mentions of us found in decrypted E2EE messages of `channel`
    /// (including ones the server also counted, e.g. in DMs).
    pub fn local_mention_count(&self, channel: ChannelId) -> u32 {
        self.unread_local_mentions(channel, true)
    }

    fn unread_local_mentions(&self, channel: ChannelId, include_server_counted: bool) -> u32 {
        let Some(l) = self.local_mentions.get(&channel) else {
            return 0;
        };
        let read = self.last_read(channel);
        l.iter()
            .filter(|(id, server)| {
                read.is_none_or(|r| **id > r) && (include_server_counted || !**server)
            })
            .count() as u32
    }

    /// Whether a message mentions the current user (highlighting). For
    /// encrypted messages this looks at the decrypted body: the mentioned
    /// ids it carries, `<@id>` tokens in its text, and `@everyone` / `@here`
    /// in group DMs.
    pub fn mentions_me(&self, m: &Message) -> bool {
        let Some(me) = self.me.as_ref().map(|u| u.profile.user.id) else {
            return false;
        };
        let my_roles = m
            .guild_id
            .and_then(|g| self.guilds.get(&g))
            .map(|g| g.me.roles.as_slice())
            .unwrap_or_default();
        if m.mentions.contains(&me)
            || m.mention_everyone
            || m.mention_roles.iter().any(|r| my_roles.contains(r))
        {
            return true;
        }
        match (self.decrypted.get(&m.id), self.channels.get(&m.channel_id)) {
            (Some(Decrypted::Ok(body)), Some(c)) if m.encrypted.is_some() => {
                self.body_mentions_me(c, body, me)
            }
            _ => false,
        }
    }

    pub(crate) fn body_mentions_me(&self, c: &Channel, body: &E2eeMessageBody, me: UserId) -> bool {
        body.mentions.contains(&me)
            || crate::mentions::user_mentions(&body.content).contains(&me)
            || (c.kind == ChannelKind::GroupDm && crate::mentions::mentions_everyone(&body.content))
    }

    pub fn channel_badge(&self, channel: ChannelId) -> Badge {
        Badge {
            unread: self.is_unread(channel),
            mentions: self.mention_count(channel),
        }
    }

    /// The read marker, for the "new messages" divider.
    pub fn last_read(&self, channel: ChannelId) -> Option<MessageId> {
        self.read_states
            .get(&channel)
            .and_then(|r| r.last_read_message_id)
    }

    /// Aggregated badge for a guild (visible channels only).
    pub fn guild_badge(&self, guild: GuildId) -> Badge {
        let mut b = Badge::default();
        for c in self.channels.values() {
            if c.guild_id == Some(guild)
                && c.kind.is_text()
                && !c.kind.is_thread()
                && self.can_view(c.id)
            {
                b.add(self.channel_badge(c.id));
            }
        }
        b
    }

    /// Aggregated badge over all DMs / group DMs.
    pub fn dm_badge(&self) -> Badge {
        let mut b = Badge::default();
        for c in self.channels.values().filter(|c| c.guild_id.is_none()) {
            let cb = self.channel_badge(c.id);
            // In DMs every unread message counts as a mention-style badge.
            b.unread |= cb.unread;
            b.mentions = b.mentions.saturating_add(cb.mentions);
        }
        b
    }

    /// Total mentions across everything (window title / tray).
    pub fn total_badge(&self) -> Badge {
        let mut b = self.dm_badge();
        for g in self.guilds.keys() {
            b.add(self.guild_badge(*g));
        }
        b
    }

    // ── DMs ───────────────────────────────────────────────────────────────

    /// DMs and group DMs, most recently active first.
    pub fn private_channels(&self) -> Vec<&Channel> {
        let mut v: Vec<&Channel> = self
            .channels
            .values()
            .filter(|c| c.kind.is_private())
            .collect();
        // UUIDv7 ids are time-ordered: a channel without messages sorts by creation.
        let activity = |c: &Channel| c.last_message_id.map_or(c.id.0, |m| m.0);
        v.sort_by(|a, b| activity(b).cmp(&activity(a)).then(b.id.cmp(&a.id)));
        v
    }

    /// The DM channel with a user, if one exists.
    pub fn dm_with(&self, user: UserId) -> Option<ChannelId> {
        self.channels
            .values()
            .find(|c| c.kind == ChannelKind::Dm && c.recipients.iter().any(|r| r.id == user))
            .map(|c| c.id)
    }

    /// Name shown for a channel (DMs: recipients' names).
    pub fn channel_name(&self, channel: ChannelId) -> String {
        let Some(c) = self.channels.get(&channel) else {
            return String::new();
        };
        if !c.kind.is_private() || !c.name.is_empty() {
            return c.name.clone();
        }
        let me = self.my_user_id();
        let names: Vec<&str> = c
            .recipients
            .iter()
            .filter(|u| Some(u.id) != me)
            .map(|u| u.shown_name())
            .collect();
        if names.is_empty() {
            "Note to self".into()
        } else {
            names.join(", ")
        }
    }

    // ── members & names ───────────────────────────────────────────────────

    /// Nickname > display name > username.
    pub fn display_name(&self, guild: Option<GuildId>, user: UserId) -> String {
        if let Some(g) = guild
            && let Some(m) = self.member(g, user)
        {
            return m.shown_name().to_string();
        }
        self.users
            .get(&user)
            .map(|u| u.shown_name().to_string())
            .unwrap_or_else(|| "Unknown user".into())
    }

    /// Colour of the member's highest coloured role.
    pub fn member_color(&self, guild: GuildId, user: UserId) -> Option<ColorStyle> {
        let g = self.guilds.get(&guild)?;
        let m = g.members.get(&user)?;
        g.roles
            .iter()
            .filter(|r| m.roles.contains(&r.id))
            .find_map(|r| r.color)
    }

    /// Roles of a member, highest first (excluding `@everyone`).
    pub fn member_roles(&self, guild: GuildId, user: UserId) -> Vec<&Role> {
        let Some(g) = self.guilds.get(&guild) else {
            return vec![];
        };
        let Some(m) = g.members.get(&user) else {
            return vec![];
        };
        g.roles
            .iter()
            .filter(|r| m.roles.contains(&r.id) && !r.id.is_everyone_of(guild))
            .collect()
    }

    /// Member list sections: hoisted roles (online members only), then
    /// "Online", then "Offline". Members sorted by shown name.
    pub fn member_groups(&self, guild: GuildId) -> Vec<MemberGroup> {
        let Some(g) = self.guilds.get(&guild) else {
            return vec![];
        };
        let hoisted: Vec<&Role> = g
            .roles
            .iter()
            .filter(|r| r.hoist && !r.id.is_everyone_of(guild))
            .collect();
        let mut groups: Vec<MemberGroup> = hoisted
            .iter()
            .map(|r| MemberGroup {
                key: r.id.to_string(),
                title: r.name.clone(),
                role: Some(r.id),
                members: vec![],
            })
            .collect();
        let mut online = MemberGroup {
            key: "online".into(),
            title: "Online".into(),
            role: None,
            members: vec![],
        };
        let mut offline = MemberGroup {
            key: "offline".into(),
            title: "Offline".into(),
            role: None,
            members: vec![],
        };
        let mut members: Vec<&Member> = g.members.values().collect();
        members.sort_by_cached_key(|m| (m.shown_name().to_lowercase(), m.user.id));
        for m in members {
            if self.status(m.user.id) == Status::Offline {
                offline.members.push(m.user.id);
                continue;
            }
            match hoisted.iter().position(|r| m.roles.contains(&r.id)) {
                Some(i) => groups[i].members.push(m.user.id),
                None => online.members.push(m.user.id),
            }
        }
        groups.push(online);
        groups.push(offline);
        groups.retain(|g| !g.members.is_empty());
        groups
    }

    /// User ids mentioned in loaded messages that aren't in the member cache
    /// (to request via `RequestMembers`).
    pub fn unknown_members(&self, guild: GuildId, channel: ChannelId) -> Vec<UserId> {
        let Some(g) = self.guilds.get(&guild) else {
            return vec![];
        };
        let Some(w) = self.messages.get(&channel) else {
            return vec![];
        };
        let mut out: Vec<UserId> = w
            .messages
            .iter()
            .flat_map(|m| {
                m.mentions
                    .iter()
                    .copied()
                    .chain(std::iter::once(m.author.id))
            })
            .filter(|u| !g.members.contains_key(u))
            .collect();
        out.sort();
        out.dedup();
        out.truncate(100);
        out
    }

    // ── guild rail ────────────────────────────────────────────────────────

    /// Rail order from `UserSettings::guild_order` / `guild_folders`; guilds
    /// not mentioned there are appended in join order.
    pub fn rail_items(&self) -> Vec<RailItem> {
        let present = |g: &GuildId| self.guilds.contains_key(g);
        let mut seen: HashSet<GuildId> = HashSet::new();
        let mut emitted_folders: HashSet<usize> = HashSet::new();
        let mut out = Vec::new();
        let folder_of = |g: GuildId| {
            self.settings
                .guild_folders
                .iter()
                .position(|f| f.guilds.contains(&g))
        };
        let emit_folder = |i: usize, out: &mut Vec<RailItem>, seen: &mut HashSet<GuildId>| {
            let f = &self.settings.guild_folders[i];
            let guilds: Vec<GuildId> = f
                .guilds
                .iter()
                .copied()
                .filter(|g| present(g) && !seen.contains(g))
                .collect();
            seen.extend(guilds.iter().copied());
            match guilds.len() {
                0 => {}
                1 if f.name.is_empty() => out.push(RailItem::Guild(guilds[0])),
                _ => out.push(RailItem::Folder {
                    index: i,
                    name: f.name.clone(),
                    color: f.color,
                    guilds,
                }),
            }
        };
        for g in &self.settings.guild_order {
            if !present(g) || seen.contains(g) {
                continue;
            }
            match folder_of(*g) {
                Some(i) if emitted_folders.insert(i) => emit_folder(i, &mut out, &mut seen),
                Some(_) => {}
                None => {
                    seen.insert(*g);
                    out.push(RailItem::Guild(*g));
                }
            }
        }
        for i in 0..self.settings.guild_folders.len() {
            if emitted_folders.insert(i) {
                emit_folder(i, &mut out, &mut seen);
            }
        }
        let mut rest: Vec<&GuildState> = self
            .guilds
            .values()
            .filter(|g| !seen.contains(&g.guild.id))
            .collect();
        rest.sort_by_key(|g| (g.me.joined_at, g.guild.id));
        out.extend(rest.into_iter().map(|g| RailItem::Guild(g.guild.id)));
        out
    }

    /// Badge for a rail item.
    pub fn rail_badge(&self, item: &RailItem) -> Badge {
        match item {
            RailItem::Guild(g) => self.guild_badge(*g),
            RailItem::Folder { guilds, .. } => {
                let mut b = Badge::default();
                for g in guilds {
                    b.add(self.guild_badge(*g));
                }
                b
            }
        }
    }

    // ── typing ────────────────────────────────────────────────────────────

    /// Users currently typing in a channel (excluding us).
    pub fn typing_users(&self, channel: ChannelId, now: Timestamp) -> Vec<UserId> {
        self.typing
            .get(&channel)
            .map(|l| {
                l.iter()
                    .filter(|(_, until)| *until > now)
                    .map(|(u, _)| *u)
                    .collect()
            })
            .unwrap_or_default()
    }

    // ── e2ee ──────────────────────────────────────────────────────────────

    pub fn decrypted(&self, message: MessageId) -> Option<&Decrypted> {
        self.decrypted.get(&message)
    }

    /// Content to render for a message, honouring E2EE.
    pub fn message_text<'a>(&'a self, m: &'a Message) -> MessageText<'a> {
        if m.encrypted.is_none() {
            return MessageText::Plain(&m.content);
        }
        match self.decrypted.get(&m.id) {
            Some(Decrypted::Ok(body)) => MessageText::Decrypted(body),
            // The E2EE manager phrases failures as full sentences.
            Some(Decrypted::Failed(reason)) => MessageText::Encrypted(format!("🔒 {reason}")),
            None if self.e2ee.status == crate::e2ee::E2eeStatus::Ready => {
                MessageText::Encrypted(E2EE_DECRYPTING.into())
            }
            None => MessageText::Encrypted(E2EE_PLACEHOLDER.into()),
        }
    }

    // ── expressions ───────────────────────────────────────────────────────

    /// Custom emoji usable by the current user (all guilds).
    pub fn usable_emojis(&self) -> Vec<&Emoji> {
        let mut out = Vec::new();
        for g in self.guilds.values() {
            for e in &g.emojis {
                if e.roles.is_empty() || e.roles.iter().any(|r| g.me.roles.contains(r)) {
                    out.push(e);
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn find_emoji(&self, id: EmojiId) -> Option<&Emoji> {
        self.guilds
            .values()
            .flat_map(|g| g.emojis.iter())
            .find(|e| e.id == id)
    }
}
