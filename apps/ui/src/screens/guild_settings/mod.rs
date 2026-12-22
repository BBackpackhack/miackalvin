//! Full-screen server (guild) settings, laid out like the user settings:
//! a section nav on the left, the active section in the middle. Every
//! section is gated on the permissions it needs; the danger zone (transfer /
//! delete) is owner-only.

mod audit;
mod automod;
mod danger;
mod expressions;
mod integrations;
mod invites;
mod members;
mod onboarding;
mod overview;
mod roles;
mod webhooks;

use crate::components::*;
use crate::state::{ModalKind, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::GuildId;
use miackalvin_proto::permissions::Permissions;

pub use roles::{RoleBadge, drop_after};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Overview,
    Roles,
    Members,
    Emoji,
    Stickers,
    Soundboard,
    Invites,
    Bans,
    AuditLog,
    Automod,
    Onboarding,
    Webhooks,
    Integrations,
    Danger,
}

const SECTIONS: &[Section] = &[
    Section::Overview,
    Section::Roles,
    Section::Emoji,
    Section::Stickers,
    Section::Soundboard,
    Section::Members,
    Section::Invites,
    Section::Bans,
    Section::Onboarding,
    Section::AuditLog,
    Section::Automod,
    Section::Webhooks,
    Section::Integrations,
    Section::Danger,
];

impl Section {
    pub fn id(self) -> &'static str {
        match self {
            Section::Overview => "overview",
            Section::Roles => "roles",
            Section::Members => "members",
            Section::Emoji => "emoji",
            Section::Stickers => "stickers",
            Section::Soundboard => "soundboard",
            Section::Invites => "invites",
            Section::Bans => "bans",
            Section::AuditLog => "audit-log",
            Section::Automod => "automod",
            Section::Onboarding => "onboarding",
            Section::Webhooks => "webhooks",
            Section::Integrations => "integrations",
            Section::Danger => "danger",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        SECTIONS.iter().copied().find(|s| s.id() == id)
    }

    fn label(self) -> &'static str {
        match self {
            Section::Overview => t!("gs.overview"),
            Section::Roles => t!("gs.roles"),
            Section::Members => t!("gs.members"),
            Section::Emoji => t!("gs.emoji"),
            Section::Stickers => t!("gs.stickers"),
            Section::Soundboard => t!("gs.soundboard"),
            Section::Invites => t!("gs.invites"),
            Section::Bans => t!("gs.bans"),
            Section::AuditLog => t!("gs.audit_log"),
            Section::Automod => t!("gs.automod"),
            Section::Onboarding => t!("gs.onboarding"),
            Section::Webhooks => t!("gs.webhooks"),
            Section::Integrations => t!("gs.integrations"),
            Section::Danger => t!("gs.danger"),
        }
    }

    fn icon(self) -> IconName {
        match self {
            Section::Overview => IconName::Settings,
            Section::Roles => IconName::Shield,
            Section::Members => IconName::Users,
            Section::Emoji => IconName::Smile,
            Section::Stickers => IconName::Image,
            Section::Soundboard => IconName::Volume,
            Section::Invites => IconName::Link,
            Section::Bans => IconName::Alert,
            Section::AuditLog => IconName::Book,
            Section::Automod => IconName::Sliders,
            Section::Onboarding => IconName::Wave,
            Section::Webhooks => IconName::External,
            Section::Integrations => IconName::Server,
            Section::Danger => IconName::Trash,
        }
    }

    fn group(self) -> &'static str {
        match self {
            Section::Overview
            | Section::Roles
            | Section::Emoji
            | Section::Stickers
            | Section::Soundboard => "gs.group.server",
            Section::Members | Section::Invites | Section::Bans | Section::Onboarding => {
                "gs.group.people"
            }
            Section::AuditLog | Section::Automod => "gs.group.moderation",
            Section::Webhooks | Section::Integrations => "gs.group.apps",
            Section::Danger => "gs.group.danger",
        }
    }

    /// Whether someone with `perms` (and `owner`) may open this section.
    pub fn allowed(self, perms: Permissions, owner: bool) -> bool {
        let any = |p: Permissions| {
            owner || perms.contains(Permissions::ADMINISTRATOR) || perms.intersects(p)
        };
        match self {
            Section::Overview
            | Section::Invites
            | Section::Automod
            | Section::Onboarding
            | Section::Integrations => any(Permissions::MANAGE_GUILD),
            Section::Roles => any(Permissions::MANAGE_ROLES),
            Section::Members => any(Permissions::MANAGE_ROLES
                | Permissions::KICK_MEMBERS
                | Permissions::BAN_MEMBERS
                | Permissions::MODERATE_MEMBERS
                | Permissions::MANAGE_NICKNAMES
                | Permissions::MANAGE_GUILD),
            Section::Emoji | Section::Stickers | Section::Soundboard => {
                any(Permissions::CREATE_EXPRESSIONS | Permissions::MANAGE_EXPRESSIONS)
            }
            Section::Bans => any(Permissions::BAN_MEMBERS),
            Section::AuditLog => any(Permissions::VIEW_AUDIT_LOG),
            Section::Webhooks => any(Permissions::MANAGE_WEBHOOKS),
            Section::Danger => owner,
        }
    }
}

/// Can the current user open server settings at all?
pub fn can_open(perms: Permissions, owner: bool) -> bool {
    SECTIONS.iter().any(|s| s.allowed(perms, owner))
}

/// First section the user may open (preferring `wanted`).
pub fn first_allowed(wanted: Option<Section>, perms: Permissions, owner: bool) -> Option<Section> {
    wanted
        .filter(|s| s.allowed(perms, owner))
        .or_else(|| SECTIONS.iter().copied().find(|s| s.allowed(perms, owner)))
}

#[component]
pub fn GuildSettingsView(guild: GuildId, section: &'static str) -> impl IntoView {
    let ctx = use_app();
    let access = move || {
        ctx.store(Slices::GUILDS | Slices::ROLES | Slices::ME, |s| {
            let owner = s
                .guild(guild)
                .is_some_and(|g| Some(g.guild.owner_id) == s.my_user_id());
            (s.guild_permissions(guild), owner, s.guild(guild).is_some())
        })
    };
    let initial = Section::from_id(section);
    let current = RwSignal::new(initial);
    // Memoised so store updates (e.g. a role change) don't re-mount the section.
    let shown_memo = Memo::new(move |_| {
        let (perms, owner, _) = access();
        first_allowed(current.get(), perms, owner)
    });
    let shown = move || shown_memo.get();
    let name = move || {
        ctx.store(Slices::GUILDS, |s| {
            s.guild(guild)
                .map(|g| g.guild.name.clone())
                .unwrap_or_default()
        })
    };
    // Close if the guild disappears (deleted / left / kicked).
    Effect::new(move |_| {
        if !access().2 {
            ctx.ui.modal.set(None);
        }
    });
    let close = move || ctx.ui.modal.set(None);
    let node = NodeRef::<leptos::html::Div>::new();
    // Phones: the section list first, unless opened at a specific section.
    let show_menu = crate::components::settings_shell::start_on_menu(section != "overview");
    let page_title =
        Signal::derive(move || shown().map(|s| s.label().to_string()).unwrap_or_default());
    view! {
        <div
            class=crate::components::settings_shell::settings_class("settings admin-settings", show_menu)
            role="dialog"
            aria-modal="true"
            aria-label=t!("gs.title")
            node_ref=node
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if let Some(el) = node.get() {
                    crate::components::modal::trap_tab(&el.into(), &ev);
                }
            }
        >
            <div class="settings-nav">
                <SettingsMenuBar title=t!("gs.title").to_string() on_close=move |_| close()/>
                <nav aria-label=t!("gs.title") on:click=crate::components::settings_shell::nav_click(show_menu)>
                    <h4 class="ellipsis" title=name>{name}</h4>
                    {move || {
                        let (perms, owner, _) = access();
                        let mut last_group = "";
                        SECTIONS.iter().copied().filter(|s| s.allowed(perms, owner)).map(|s| {
                            let header = (s.group() != last_group).then(|| {
                                last_group = s.group();
                                view! { <h5 class="nav-sub">{crate::i18n::tr(s.group())}</h5> }
                            });
                            view! {
                                {header}
                                <button
                                    class=if s == Section::Danger { "danger" } else { "" }
                                    aria-current=move || (shown() == Some(s)).then_some("page")
                                    on:click=move |_| current.set(Some(s))
                                >
                                    <Icon name=s.icon() class="icon-sm"/>
                                    {s.label()}
                                </button>
                            }
                        }).collect_view()
                    }}
                </nav>
            </div>
            <SettingsPageBar show_menu=show_menu title=page_title on_close=move |_| close()/>
            <div class="settings-content">
                {move || match shown() {
                    None => view! { <EmptyState title=t!("gs.no_access").to_string() body=t!("gs.no_access.body")/> }.into_any(),
                    Some(Section::Overview) => view! { <overview::Overview guild=guild/> }.into_any(),
                    Some(Section::Roles) => view! { <roles::Roles guild=guild/> }.into_any(),
                    Some(Section::Members) => view! { <members::Members guild=guild/> }.into_any(),
                    Some(Section::Emoji) => view! { <expressions::EmojiManager guild=guild/> }.into_any(),
                    Some(Section::Stickers) => view! { <expressions::StickerManager guild=guild/> }.into_any(),
                    Some(Section::Soundboard) => view! { <expressions::SoundManager guild=guild/> }.into_any(),
                    Some(Section::Invites) => view! { <invites::Invites guild=guild/> }.into_any(),
                    Some(Section::Bans) => view! { <invites::Bans guild=guild/> }.into_any(),
                    Some(Section::AuditLog) => view! { <audit::AuditLog guild=guild/> }.into_any(),
                    Some(Section::Automod) => view! { <automod::Automod guild=guild/> }.into_any(),
                    Some(Section::Onboarding) => view! { <onboarding::OnboardingEditor guild=guild/> }.into_any(),
                    Some(Section::Webhooks) => view! { <webhooks::Webhooks guild=guild channel=None/> }.into_any(),
                    Some(Section::Integrations) => view! { <integrations::Integrations guild=guild/> }.into_any(),
                    Some(Section::Danger) => view! { <danger::DangerZone guild=guild/> }.into_any(),
                }}
            </div>
            <div class="settings-close">
                <IconButton icon=IconName::X label=t!("settings.close") no_tooltip=true on_click=move |_| close()/>
                <span class="kbd-hint">"ESC"</span>
            </div>
        </div>
    }
}

/// Open server settings (used by the sidebar header menu).
pub fn open(ctx: crate::state::AppCtx, guild: GuildId, section: &'static str) {
    ctx.ui
        .modal
        .set(Some(ModalKind::GuildSettings { guild, section }));
}

pub use expressions::{SoundUpload, emoji_text};
pub use integrations::AddBot;
pub use webhooks::Webhooks as WebhookManager;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_gating() {
        let none = Permissions::empty();
        assert!(!can_open(none, false));
        assert!(can_open(none, true));
        assert!(Section::Danger.allowed(Permissions::all(), true));
        assert!(
            !Section::Danger.allowed(Permissions::ADMINISTRATOR, false),
            "owner only"
        );
        assert!(Section::Bans.allowed(Permissions::BAN_MEMBERS, false));
        assert!(!Section::Bans.allowed(Permissions::KICK_MEMBERS, false));
        assert!(Section::Members.allowed(Permissions::KICK_MEMBERS, false));
        assert!(Section::Emoji.allowed(Permissions::CREATE_EXPRESSIONS, false));
        assert!(Section::Roles.allowed(Permissions::ADMINISTRATOR, false));
        assert_eq!(
            first_allowed(Some(Section::Roles), Permissions::BAN_MEMBERS, false),
            Some(Section::Members)
        );
        for s in SECTIONS {
            assert_eq!(Section::from_id(s.id()), Some(*s));
        }
    }
}
