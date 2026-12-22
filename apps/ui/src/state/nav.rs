//! Navigation helpers (selecting guilds/channels, opening DMs, keyboard
//! channel navigation).

use super::AppCtx;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::*;

const LAST_VIEW_KEY: &str = "last_view";

impl AppCtx {
    /// Open a guild at its last (or default) channel.
    pub fn open_guild(&self, guild: GuildId) {
        let remembered = self
            .ui
            .last_channel
            .with_untracked(|m| m.get(&guild).copied())
            .filter(|c| self.peek(|s| s.can_view(*c)));
        let target = remembered.or_else(|| self.peek(|s| s.default_channel(guild)));
        self.ui.guild.set(Some(guild));
        // On phones, switching server keeps the drawer open so a channel can
        // be picked; picking a channel closes it.
        let keep_drawer = self.ui.nav_open.get_untracked() && crate::platform::is_narrow();
        match target {
            Some(c) => self.open_channel(c),
            None => self.ui.channel.set(None),
        }
        if keep_drawer {
            self.ui.nav_open.set(true);
        }
        if let Some(c) = self.client() {
            let channels = target.into_iter().collect();
            c.subscribe_guild(guild, channels);
        }
    }

    /// Show a channel (guild channel, DM or thread).
    pub fn open_channel(&self, channel: ChannelId) {
        let Some(ch) = self.peek(|s| s.channel(channel).cloned()) else {
            return;
        };
        if ch.kind.is_voice() && !ch.kind.is_text() {
            return;
        }
        let guild = ch.guild_id;
        let prev_guild = self.ui.guild.get_untracked();
        self.ui.guild.set(guild);
        self.ui.channel.set(Some(channel));
        self.ui.nav_open.set(false);
        self.ui.pins_open.set(false);
        self.ui.editing.set(None);
        if let Some(g) = guild {
            self.ui.last_channel.update(|m| {
                m.insert(g, channel);
            });
            if prev_guild != Some(g)
                && let Some(c) = self.client()
            {
                c.subscribe_guild(g, vec![channel]);
            }
        }
        self.remember_view(guild, Some(channel));
        if let Some(c) = self.client() {
            let toaster = self.toaster;
            leptos::task::spawn_local(async move {
                match c.ensure_loaded(channel).await {
                    Ok(()) => {
                        if let Some(g) = guild {
                            c.request_unknown_members(g, channel);
                        }
                    }
                    Err(e) if !e.is_not_found() => {
                        toaster.error(crate::t!("chat.load_failed"), e.user_message());
                    }
                    Err(_) => {}
                }
            });
        }
        // Focusing the composer on a phone pops the keyboard over the chat.
        if !crate::platform::is_touch() {
            self.ui.focus_composer.update(|n| *n += 1);
        }
    }

    pub fn open_home(&self) {
        self.ui.guild.set(None);
        self.ui.channel.set(None);
        self.ui.nav_open.set(false);
        self.remember_view(None, None);
    }

    /// The Home button in the server rail. On phones the drawer *is* the DM
    /// list, so it stays open for picking a conversation.
    pub fn open_home_from_rail(&self) {
        let keep_drawer = self.ui.nav_open.get_untracked() && crate::platform::is_narrow();
        self.open_home();
        self.ui.nav_open.set(keep_drawer);
    }

    /// Open (or create) a DM with a user.
    pub fn open_dm(&self, user: UserId) {
        let this = *self;
        self.spawn("Couldn't open conversation", move |c| async move {
            let id = c.open_dm(user).await?;
            this.ui.popout.set(None);
            this.ui.modal.set(None);
            this.open_channel(id);
            Ok(())
        });
    }

    /// Alt+↑/↓: previous / next channel in the sidebar.
    pub fn step_channel(&self, delta: i32, unread_only: bool) {
        let list: Vec<ChannelId> = match self.ui.guild.get_untracked() {
            Some(g) => self.peek(|s| {
                s.navigable_channels(g)
                    .into_iter()
                    .filter(|c| s.channel(*c).is_some_and(|ch| ch.kind.is_text()))
                    .collect()
            }),
            None => self.peek(|s| s.private_channels().iter().map(|c| c.id).collect()),
        };
        if list.is_empty() {
            return;
        }
        let cur = self.ui.channel.get_untracked();
        let n = list.len() as i32;
        let start = cur
            .and_then(|c| list.iter().position(|x| *x == c))
            .map(|i| i as i32)
            .unwrap_or(-1);
        for step in 1..=n {
            let i = (start + delta * step).rem_euclid(n) as usize;
            let c = list[i];
            if !unread_only || self.peek(|s| s.is_unread(c)) {
                self.open_channel(c);
                return;
            }
        }
    }

    /// Mark the open channel read when it has unread messages.
    pub fn ack_current(&self) {
        let Some(ch) = self.ui.channel.get_untracked() else {
            return;
        };
        if !self.peek(|s| s.is_unread(ch) || s.mention_count(ch) > 0) {
            return;
        }
        if let Some(c) = self.client() {
            leptos::task::spawn_local(async move {
                // The ack route may be unavailable on older servers; the
                // local read marker is already updated either way.
                let _ = c.ack(ch).await;
            });
        }
    }

    fn remember_view(&self, guild: Option<GuildId>, channel: Option<ChannelId>) {
        let v = serde_json::json!({ "guild": guild, "channel": channel });
        crate::platform::kv().set(LAST_VIEW_KEY, &v.to_string());
    }

    /// Restore the last open view after READY.
    pub fn restore_view(&self) {
        let Some(raw) = crate::platform::kv().get(LAST_VIEW_KEY) else {
            return;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return;
        };
        let channel: Option<ChannelId> = v
            .get("channel")
            .and_then(|c| serde_json::from_value(c.clone()).ok());
        let guild: Option<GuildId> = v
            .get("guild")
            .and_then(|g| serde_json::from_value(g.clone()).ok());
        if let Some(c) = channel.filter(|c| self.peek(|s| s.can_view(*c))) {
            self.open_channel(c);
        } else if let Some(g) = guild.filter(|g| self.peek(|s| s.guild(*g).is_some())) {
            self.open_guild(g);
        }
    }

    /// Title + desktop tray badge.
    pub fn badge_effect(&self) {
        let this = *self;
        Effect::new(move |_| {
            let b = this.store(Slices::READ_STATES | Slices::CHANNELS, |s| s.total_badge());
            let name = this.store(Slices::CHANNELS | Slices::GUILDS, |s| {
                this.ui
                    .channel
                    .get()
                    .map(|c| {
                        let n = s.channel_name(c);
                        match s.channel(c).map(|c| c.kind.is_private()) {
                            Some(true) => format!("@{n}"),
                            _ => format!("#{n}"),
                        }
                    })
                    .unwrap_or_default()
            });
            let prefix = if b.mentions > 0 {
                format!("({}) ", b.mentions)
            } else if b.unread {
                "• ".into()
            } else {
                String::new()
            };
            let title = if name.is_empty() {
                format!("{prefix}Miackalvin")
            } else {
                format!("{prefix}{name} · Miackalvin")
            };
            crate::platform::set_title(&title);
            crate::platform::set_tray_status(b.unread, b.mentions);
        });
    }
}
