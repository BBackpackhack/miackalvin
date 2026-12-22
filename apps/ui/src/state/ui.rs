//! View state: selection, open panels, modals, popouts.

use crate::components::ContextMenuState;
use leptos::prelude::*;
use miackalvin_proto::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq)]
pub enum ModalKind {
    CreateGuild,
    JoinGuild(Option<String>),
    Invite {
        guild: GuildId,
        channel: ChannelId,
    },
    Profile {
        user: UserId,
        guild: Option<GuildId>,
    },
    Shortcuts,
    LeaveGuild(GuildId),
    // ── admin workstream: server / channel settings, instance admin ──
    /// Full-screen server settings opened at a section id (`"overview"`, `"roles"`…).
    GuildSettings {
        guild: GuildId,
        section: &'static str,
    },
    /// Channel settings dialog (`section`: `"overview"` | `"permissions"` | `"webhooks"`).
    ChannelSettings {
        channel: ChannelId,
        section: &'static str,
    },
    /// Create a channel (or a category when `category`), optionally inside `parent`.
    CreateChannel {
        guild: GuildId,
        parent: Option<ChannelId>,
        category: bool,
    },
    /// Instance admin panel (instance admins only).
    InstanceAdmin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSection {
    Account,
    Profile,
    Privacy,
    Appearance,
    Accessibility,
    Voice,
    Notifications,
    Keybinds,
    Language,
    // ── admin workstream: bot developer portal ──
    Applications,
    // desktop auto-updates (desktop app only)
    Updates,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Popout {
    pub user: UserId,
    pub guild: Option<GuildId>,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy)]
pub struct UiState {
    /// `None` = home (friends & DMs).
    pub guild: RwSignal<Option<GuildId>>,
    pub channel: RwSignal<Option<ChannelId>>,
    pub home_tab: RwSignal<&'static str>,
    pub last_channel: RwSignal<HashMap<GuildId, ChannelId>>,
    pub members_open: RwSignal<bool>,
    pub pins_open: RwSignal<bool>,
    /// Mobile navigation drawer.
    pub nav_open: RwSignal<bool>,
    pub modal: RwSignal<Option<ModalKind>>,
    pub settings: RwSignal<Option<SettingsSection>>,
    pub palette: RwSignal<bool>,
    pub popout: RwSignal<Option<Popout>>,
    pub context_menu: RwSignal<Option<ContextMenuState>>,
    pub reply: RwSignal<Option<(ChannelId, MessageId)>>,
    pub editing: RwSignal<Option<MessageId>>,
    pub lightbox: RwSignal<Option<String>>,
    pub collapsed: RwSignal<HashSet<ChannelId>>,
    pub open_folders: RwSignal<HashSet<usize>>,
    /// Message to scroll to + highlight.
    pub highlight: RwSignal<Option<MessageId>>,
    /// Bumped to focus the composer.
    pub focus_composer: RwSignal<u64>,
}

impl UiState {
    pub fn new() -> Self {
        Self {
            guild: RwSignal::new(None),
            channel: RwSignal::new(None),
            home_tab: RwSignal::new("online"),
            last_channel: RwSignal::new(HashMap::new()),
            // Member list docks on wide screens and overlays on narrow ones.
            members_open: RwSignal::new(
                web_sys::window()
                    .and_then(|w| w.inner_width().ok())
                    .and_then(|v| v.as_f64())
                    .is_none_or(|w| w > 1180.0),
            ),
            pins_open: RwSignal::new(false),
            // Phones start on the drawer (servers, DMs); opening a
            // conversation (or the restored last view) closes it.
            nav_open: RwSignal::new(
                web_sys::window()
                    .and_then(|w| w.inner_width().ok())
                    .and_then(|v| v.as_f64())
                    .is_some_and(|w| w <= 760.0),
            ),
            modal: RwSignal::new(None),
            settings: RwSignal::new(None),
            palette: RwSignal::new(false),
            popout: RwSignal::new(None),
            context_menu: RwSignal::new(None),
            reply: RwSignal::new(None),
            editing: RwSignal::new(None),
            lightbox: RwSignal::new(None),
            collapsed: RwSignal::new(HashSet::new()),
            open_folders: RwSignal::new(HashSet::new()),
            highlight: RwSignal::new(None),
            focus_composer: RwSignal::new(0),
        }
    }

    pub fn reset(&self) {
        self.guild.set(None);
        self.channel.set(None);
        self.modal.set(None);
        self.settings.set(None);
        self.palette.set(false);
        self.popout.set(None);
        self.context_menu.set(None);
        self.reply.set(None);
        self.editing.set(None);
        self.lightbox.set(None);
    }

    /// Close the topmost overlay. Returns whether something was closed.
    pub fn close_top(&self) -> bool {
        if self.context_menu.get_untracked().is_some() {
            self.context_menu.set(None);
        } else if self.lightbox.get_untracked().is_some() {
            self.lightbox.set(None);
        } else if self.popout.get_untracked().is_some() {
            self.popout.set(None);
        } else if self.palette.get_untracked() {
            self.palette.set(false);
        } else if self.modal.get_untracked().is_some() {
            self.modal.set(None);
        } else if self.settings.get_untracked().is_some() {
            self.settings.set(None);
        } else if self.pins_open.get_untracked() {
            self.pins_open.set(false);
        } else if self.nav_open.get_untracked() {
            self.nav_open.set(false);
        } else if self.editing.get_untracked().is_some() {
            self.editing.set(None);
        } else if self.reply.get_untracked().is_some() {
            self.reply.set(None);
        } else {
            return false;
        }
        true
    }
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}
