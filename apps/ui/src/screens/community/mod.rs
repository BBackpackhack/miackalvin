//! Community & navigation features: search, inbox, pins, threads, forums,
//! announcement follow/publish, scheduled events, discovery, onboarding and
//! social extras (group DMs, blocking, reports, context menus, links).
//!
//! Everything lives in this module; shared screens only carry one-line,
//! commented hooks:
//! * `app.rs` — [`install`] (state, navigation effects, initial URL)
//! * `shell/mod.rs` — [`ChatArea`] (chat or forum + side panel),
//!   [`main_override`] / [`MainOverride`] (discovery page), [`CommunityOverlays`]
//! * `chat/mod.rs` — [`HeaderTools`] and [`pins::PinsPopout`] in the chat header
//! * `chat/message.rs` — [`message_menu_entries`] and [`MessageExtras`]
//! * `shell/sidebar.rs` — [`SidebarGuildExtras`], [`SidebarThreads`],
//!   [`social::open_channel_menu`], [`social::open_dm_menu`], [`open_new_dm`]
//! * `shell/rail.rs` — [`open_discovery`]; `shell/members.rs` — [`social::open_user_menu`]
//! * `modals/profile.rs` — [`social::ProfileExtraActions`]
//! * `render/mod.rs` — [`nav::open_internal_link`]
//!
//! State is a `Copy` bundle of signals created under the root `App` owner
//! (see [`install`]) and reachable anywhere through [`community`].

pub mod announce;
pub mod discovery;
pub mod events;
pub mod forum;
mod icons;
pub mod inbox;
pub mod nav;
pub mod onboarding;
pub mod pins;
pub mod search;
pub mod social;
pub mod threads;

pub use icons::{CI, CIcon, CIconButton};
pub use threads::{MessageExtras, SidebarThreads, message_menu_entries};

use crate::components::*;
use crate::screens::chat::ChatView;
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{ChannelKind, ReportTarget, ScheduledEvent};
use miackalvin_proto::{ChannelId, EventId, GuildId, MessageId, Permissions};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

/// What the right-hand panel beside the chat shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Search,
    Thread(ChannelId),
    /// Threads browser of a channel.
    Threads(ChannelId),
}

/// Community dialogs (rendered by [`CommunityOverlays`]).
#[derive(Clone, Debug, PartialEq)]
pub enum CModal {
    CreateThread {
        channel: ChannelId,
        message: Option<MessageId>,
        suggested: String,
    },
    CreatePost {
        forum: ChannelId,
    },
    Follow {
        channel: ChannelId,
    },
    Events {
        guild: GuildId,
    },
    EventEditor {
        guild: GuildId,
        event: Option<Box<ScheduledEvent>>,
    },
    Report {
        target: ReportTarget,
        what: String,
    },
    Bookmark {
        channel: ChannelId,
        message: MessageId,
        preview: String,
    },
    NewDm,
    GroupMembers {
        channel: ChannelId,
    },
    DiscoveryPreview {
        guild: Box<miackalvin_proto::models::GuildPreview>,
    },
}

#[derive(Clone, Copy)]
pub struct Community {
    pub panel: RwSignal<Option<Panel>>,
    pub modal: RwSignal<Option<CModal>>,
    /// The discovery page replaces the main area.
    pub discovery: RwSignal<bool>,
    /// Change-only view of `discovery` (the shell re-renders on it).
    discovery_shown: Memo<bool>,
    /// Inbox popover anchor (viewport coordinates of its top-right corner).
    pub inbox: RwSignal<Option<(f64, f64)>>,
    pub inbox_tab: RwSignal<&'static str>,
    pub search: search::SearchState,
    /// Threads we know we're a member of (joined/created/posted this session).
    pub joined: RwSignal<HashMap<ChannelId, bool>>,
    /// Bookmarked messages (`None` until fetched) with their notes.
    pub bookmarks: RwSignal<Option<HashMap<MessageId, Option<String>>>>,
    /// Our RSVPs, which gateway broadcasts don't carry reliably.
    pub rsvp: RwSignal<HashMap<EventId, bool>>,
    /// Guild whose onboarding flow is showing.
    pub onboarding: RwSignal<Option<GuildId>>,
    pub onboarding_skipped: RwSignal<HashSet<GuildId>>,
    /// Thread ids already fetched for indicators (dedupe).
    pub fetched: StoredValue<HashSet<ChannelId>>,
}

impl Community {
    fn new() -> Self {
        let discovery = RwSignal::new(false);
        Self {
            panel: RwSignal::new(None),
            modal: RwSignal::new(None),
            discovery,
            discovery_shown: Memo::new(move |_| discovery.get()),
            inbox: RwSignal::new(None),
            inbox_tab: RwSignal::new("mentions"),
            search: search::SearchState::new(),
            joined: RwSignal::new(HashMap::new()),
            bookmarks: RwSignal::new(None),
            rsvp: RwSignal::new(HashMap::new()),
            onboarding: RwSignal::new(None),
            onboarding_skipped: RwSignal::new(HashSet::new()),
            fetched: StoredValue::new(HashSet::new()),
        }
    }

    fn reset(&self) {
        self.panel.set(None);
        self.modal.set(None);
        self.close_discovery();
        self.inbox.set(None);
        self.search.reset();
        self.joined.set(HashMap::new());
        self.bookmarks.set(None);
        self.rsvp.set(HashMap::new());
        self.onboarding.set(None);
        self.onboarding_skipped.set(HashSet::new());
        self.fetched.set_value(HashSet::new());
    }

    /// Hide the discovery page (only writes when it's showing).
    pub fn close_discovery(&self) {
        if self.discovery.get_untracked() {
            self.discovery.set(false);
        }
    }

    pub fn open(&self, m: CModal) {
        self.inbox.set(None);
        self.modal.set(Some(m));
    }

    pub fn close(&self) {
        self.modal.set(None);
    }

    /// Toggle the side panel.
    pub fn toggle_panel(&self, p: Panel) {
        if self.panel.get_untracked() == Some(p) {
            self.panel.set(None);
        } else {
            self.panel.set(Some(p));
        }
    }
}

thread_local! {
    static STATE: Cell<Option<Community>> = const { Cell::new(None) };
}

/// The community state (created by [`install`]).
pub fn community() -> Community {
    STATE.with(|s| match s.get() {
        Some(c) => c,
        None => {
            let c = Community::new();
            s.set(Some(c));
            c
        }
    })
}

/// Create the state under the root owner and wire app-level effects.
pub fn install(ctx: AppCtx) {
    let cm = Community::new();
    STATE.with(|s| s.set(Some(cm)));

    // Signing in/out or switching accounts resets everything.
    Effect::new(move |prev: Option<()>| {
        ctx.client.track();
        if prev.is_some() {
            cm.reset();
        }
    });

    // Navigation closes the discovery page, the inbox and panels that no
    // longer belong to the open channel.
    Effect::new(move |prev: Option<(Option<GuildId>, Option<ChannelId>)>| {
        let g = ctx.ui.guild.get();
        let c = ctx.ui.channel.get();
        if let Some((pg, _)) = prev {
            // Write only on change: the shell's main area re-renders on these.
            cm.close_discovery();
            if cm.inbox.get_untracked().is_some() {
                cm.inbox.set(None);
            }
            let keep = match cm.panel.get_untracked() {
                None => true,
                Some(Panel::Search) => pg == g && g.is_some(),
                Some(Panel::Threads(p)) => Some(p) == c,
                Some(Panel::Thread(t)) => {
                    Some(t) != c && ctx.peek(|s| s.channel(t).and_then(|x| x.parent_id)) == c
                }
            };
            if !keep {
                cm.panel.set(None);
            }
        }
        (g, c)
    });

    // A side panel takes the member list's place while open (restored after).
    let members_before = StoredValue::new(None::<bool>);
    Effect::new(move |_| {
        let open = cm.panel.get().is_some();
        match (open, members_before.get_value()) {
            (true, None) => {
                members_before.set_value(Some(ctx.ui.members_open.get_untracked()));
                ctx.ui.members_open.set(false);
            }
            (false, Some(v)) => {
                members_before.set_value(None);
                ctx.ui.members_open.set(v);
            }
            _ => {}
        }
    });

    // Members who haven't completed onboarding get the welcome flow.
    Effect::new(move |_| {
        let Some(g) = ctx.ui.guild.get() else { return };
        let pending = ctx.store(Slices::GUILDS | Slices::MEMBERS, |s| {
            s.guild(g).is_some_and(|gs| gs.me.pending)
        });
        if pending
            && !cm.onboarding_skipped.with(|s| s.contains(&g))
            && cm.onboarding.get_untracked() != Some(g)
        {
            cm.onboarding.set(Some(g));
        }
    });

    // Links opened in the address bar (`/channels/…`, `/invite/…`).
    let handled = StoredValue::new(false);
    Effect::new(move |_| {
        let ready = ctx.store(Slices::ME | Slices::GUILDS, |s| s.is_ready());
        if ready && !handled.get_value() {
            handled.set_value(true);
            set_timeout(
                move || nav::handle_initial_url(ctx),
                std::time::Duration::from_millis(0),
            );
        }
    });

    // Desktop deep links to channels/messages (invites are handled by app.rs).
    crate::platform::on_desktop_event("deep-link", move |v| {
        if let Some(url) = v.as_str()
            && url.starts_with("miackalvin://channels/")
        {
            nav::open_internal_link(ctx, url);
        }
    });
}

/// Show the discovery page (rail "Explore" button).
pub fn open_discovery() {
    let cm = community();
    if !cm.discovery.get_untracked() {
        cm.discovery.set(true);
    }
}

/// Whether a community page replaces the shell's main area.
pub fn main_override() -> bool {
    community().discovery_shown.get()
}

#[component]
pub fn MainOverride() -> impl IntoView {
    view! { <discovery::DiscoveryPage/> }
}

/// "New message" in the DM sidebar: pick friends for a DM or group DM.
pub fn open_new_dm() {
    community().open(CModal::NewDm);
}

/// The main area for a channel: chat (or forum) plus the side panel, with
/// the read-only banner for members who haven't finished onboarding.
#[component]
pub fn ChatArea(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let is_forum = Memo::new(move |_| {
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel).map(|c| c.kind) == Some(ChannelKind::Forum)
        })
    });
    let guild = Memo::new(move |_| {
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel).and_then(|c| c.guild_id)
        })
    });
    let panel = Memo::new(move |_| cm.panel.get());
    view! {
        <div class="cm-area">
            {move || guild.get().map(|g| view! { <onboarding::PendingBanner guild=g/> })}
            <div class=move || if panel.get().is_some() { "cm-split with-panel" } else { "cm-split" }>
                <div class="cm-primary">
                    {move || if is_forum.get() {
                        view! { <forum::ForumView channel=channel/> }.into_any()
                    } else {
                        view! { <ChatView channel=channel/> }.into_any()
                    }}
                </div>
                {move || panel.get().map(|p| match p {
                    Panel::Search => view! { <search::ResultsPanel/> }.into_any(),
                    Panel::Thread(t) => view! { <threads::ThreadPanel thread=t/> }.into_any(),
                    Panel::Threads(c) => view! { <threads::ThreadsBrowser channel=c/> }.into_any(),
                })}
            </div>
        </div>
    }
}

/// Extra chat-header actions: threads, follow, group members, search, inbox.
#[component]
pub fn HeaderTools(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let info = Memo::new(move |_| {
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel)
                .map(|c| (c.kind, c.guild_id.is_some(), c.e2ee))
        })
    });
    let threads_ok = move || {
        info.get().is_some_and(|(k, g, e2ee)| {
            g && !e2ee && matches!(k, ChannelKind::Text | ChannelKind::Announcement)
        })
    };
    let announcement = move || {
        info.get()
            .is_some_and(|(k, _, _)| k == ChannelKind::Announcement)
    };
    let group = move || {
        info.get()
            .is_some_and(|(k, _, _)| k == ChannelKind::GroupDm)
    };
    let in_guild = move || info.get().is_some_and(|(_, g, _)| g);
    let open_inbox = move |ev: web_sys::MouseEvent| {
        if cm.inbox.get_untracked().is_some() {
            cm.inbox.set(None);
            return;
        }
        let (x, y) = anchor_below(&ev);
        cm.inbox.set(Some((x, y)));
    };
    view! {
        <Show when=threads_ok>
            <IconButton
                icon=IconName::Thread
                label=t!("cm.threads.title")
                tooltip_pos="bottom"
                active=Signal::derive(move || cm.panel.get() == Some(Panel::Threads(channel)))
                on_click=move |_| cm.toggle_panel(Panel::Threads(channel))
            />
        </Show>
        <Show when=announcement>
            <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Bell on_click=move |_| cm.open(CModal::Follow { channel })>
                {t!("cm.follow.button")}
            </Button>
        </Show>
        <Show when=group>
            <IconButton icon=IconName::Users label=t!("cm.gdm.members") tooltip_pos="bottom" on_click=move |_| cm.open(CModal::GroupMembers { channel })/>
        </Show>
        {move || if in_guild() {
            view! { <search::SearchBox/> }.into_any()
        } else {
            view! {
                <label class="header-search cm-search-disabled" data-tooltip=t!("cm.search.dm_unavailable") data-tooltip-pos="bottom">
                    <input placeholder=t!("chat.search") aria-label=t!("chat.search") disabled=true/>
                    <Icon name=IconName::Search class="icon-sm"/>
                </label>
            }.into_any()
        }}
        <IconButton
            icon=IconName::Inbox
            label=t!("cm.inbox.title")
            tooltip_pos="bottom"
            active=Signal::derive(move || cm.inbox.get().is_some())
            on_click=open_inbox
        />
    }
}

/// Bottom-right corner of the event's target element.
pub fn anchor_below(ev: &web_sys::MouseEvent) -> (f64, f64) {
    ev.current_target()
        .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
        .map(|e| {
            let r = e.get_bounding_client_rect();
            (r.right(), r.bottom() + 6.0)
        })
        .unwrap_or((ev.client_x() as f64, ev.client_y() as f64))
}

/// Show a context menu at the pointer.
pub fn show_menu(ctx: AppCtx, ev: &web_sys::MouseEvent, entries: Vec<MenuEntry>) {
    ev.prevent_default();
    if entries.is_empty() {
        return;
    }
    ctx.ui.context_menu.set(Some(ContextMenuState {
        x: ev.client_x() as f64,
        y: ev.client_y() as f64,
        entries,
    }));
}

/// Guild-level permission check (reactive-free).
pub fn guild_can(ctx: &AppCtx, guild: GuildId, p: Permissions) -> bool {
    ctx.peek(|s| s.guild_permissions(guild).intersects(p))
}

/// Dialogs, the inbox popover and the onboarding flow.
#[component]
pub fn CommunityOverlays() -> impl IntoView {
    let cm = community();
    let close = Callback::new(move |_| cm.close());
    view! {
        {move || cm.modal.get().map(|m| match m {
            CModal::CreateThread { channel, message, suggested } => view! {
                <threads::CreateThreadModal channel=channel message=message suggested=suggested on_close=close/>
            }.into_any(),
            CModal::CreatePost { forum } => view! { <forum::CreatePostModal forum=forum on_close=close/> }.into_any(),
            CModal::Follow { channel } => view! { <announce::FollowModal channel=channel on_close=close/> }.into_any(),
            CModal::Events { guild } => view! { <events::EventsModal guild=guild on_close=close/> }.into_any(),
            CModal::EventEditor { guild, event } => view! { <events::EventEditor guild=guild event=event.map(|e| *e) on_close=close/> }.into_any(),
            CModal::Report { target, what } => view! { <social::ReportModal target=target what=what on_close=close/> }.into_any(),
            CModal::Bookmark { channel, message, preview } => view! {
                <inbox::BookmarkModal channel=channel message=message preview=preview on_close=close/>
            }.into_any(),
            CModal::NewDm => view! { <social::NewDmModal on_close=close/> }.into_any(),
            CModal::GroupMembers { channel } => view! { <social::GroupMembersModal channel=channel on_close=close/> }.into_any(),
            CModal::DiscoveryPreview { guild } => view! { <discovery::PreviewModal guild=*guild on_close=close/> }.into_any(),
        })}
        {move || cm.inbox.get().map(|(x, y)| view! { <inbox::InboxPopover x=x y=y/> })}
        {move || cm.onboarding.get().map(|g| view! { <onboarding::OnboardingFlow guild=g/> })}
    }
}

/// Events button and live-event banner under the guild header.
#[component]
pub fn SidebarGuildExtras(guild: GuildId) -> impl IntoView {
    view! { <events::SidebarEvents guild=guild/> }
}

#[cfg(test)]
mod tests {
    /// Every `cm.*` key used by this module exists in the English table.
    #[test]
    fn community_strings_exist() {
        let sources = [
            include_str!("mod.rs"),
            include_str!("nav.rs"),
            include_str!("announce.rs"),
            include_str!("discovery.rs"),
            include_str!("events.rs"),
            include_str!("forum.rs"),
            include_str!("inbox.rs"),
            include_str!("onboarding.rs"),
            include_str!("pins.rs"),
            include_str!("search.rs"),
            include_str!("social.rs"),
            include_str!("threads.rs"),
        ];
        let mut missing = vec![];
        for src in sources {
            let mut rest = src;
            while let Some(i) = rest.find("t!(\"cm.") {
                rest = &rest[i + 4..];
                let end = rest.find('"').unwrap_or(0);
                let key = &rest[..end];
                if crate::i18n::tr(key) == key {
                    missing.push(key);
                }
                rest = &rest[end..];
            }
        }
        assert!(missing.is_empty(), "missing i18n keys: {missing:?}");
    }
}
