//! User popout and profile modal (banner, avatar + decoration, styled
//! display name, pronouns, bio, roles, mutual guilds, profile effect).

use crate::components::*;
use crate::effects::ProfileEffectLayer;
use crate::logic::{dates, format};
use crate::render::render_markdown;
use crate::screens::shell::media;
use crate::state::{ModalKind, Popout, SettingsSection, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{CosmeticsCatalog, RelationshipKind, User, UserProfile};
use miackalvin_proto::rest::FriendRequest;
use miackalvin_proto::{GuildId, UserId};
use std::cell::RefCell;

thread_local! {
    static CATALOG: RefCell<Option<CosmeticsCatalog>> = const { RefCell::new(None) };
}

/// The instance cosmetics catalogue (fetched once).
pub fn use_catalog() -> RwSignal<Option<CosmeticsCatalog>> {
    let sig = RwSignal::new(CATALOG.with(|c| c.borrow().clone()));
    if sig.get_untracked().is_none()
        && let Some(c) = use_app().client()
    {
        leptos::task::spawn_local(async move {
            if let Ok(cat) = c.http().cosmetics().await {
                CATALOG.with(|c| *c.borrow_mut() = Some(cat.clone()));
                sig.set(Some(cat));
            }
        });
    }
    sig
}

thread_local! {
    static SHARED_CATALOG: std::cell::OnceCell<ArcRwSignal<Option<CosmeticsCatalog>>> =
        const { std::cell::OnceCell::new() };
}

/// One app-wide catalogue signal (fetched once), for the many avatars that
/// show decorations.
fn shared_catalog() -> ArcRwSignal<Option<CosmeticsCatalog>> {
    SHARED_CATALOG.with(|cell| {
        cell.get_or_init(|| {
            let sig = ArcRwSignal::new(CATALOG.with(|c| c.borrow().clone()));
            if sig.get_untracked().is_none()
                && let Some(c) = use_app().client()
            {
                let s = sig.clone();
                leptos::task::spawn_local(async move {
                    if let Ok(cat) = c.http().cosmetics().await {
                        CATALOG.with(|c| *c.borrow_mut() = Some(cat.clone()));
                        s.set(Some(cat));
                    }
                });
            }
            sig
        })
        .clone()
    })
}

/// Image URL of a user's equipped avatar decoration (reactive: fills in once
/// the catalogue has loaded).
pub fn decoration_url(id: Option<miackalvin_proto::DecorationId>) -> Option<String> {
    let id = id?;
    shared_catalog().with(|c| {
        c.as_ref()
            .and_then(|c| c.decorations.iter().find(|e| e.id == id))
            .and_then(|d| media(&d.image.key))
    })
}

/// Everything the profile card renders (live preview uses the same type).
#[derive(Clone, Debug, PartialEq)]
pub struct CardData {
    pub user: User,
    pub profile: Option<UserProfile>,
    pub guild: Option<GuildId>,
}

#[component]
pub fn ProfileCard(
    #[prop(into)] data: Signal<CardData>,
    #[prop(optional)] large: bool,
    #[prop(optional)] actions: bool,
) -> impl IntoView {
    let ctx = use_app();
    let catalog = use_catalog();
    let uid = move || data.with(|d| d.user.id);
    let status = move || ctx.store(Slices::PRESENCES, |s| s.status(uid()));
    let custom = move || {
        ctx.store(Slices::PRESENCES, |s| {
            s.presence(uid())
                .and_then(|p| p.custom_status.as_ref().and_then(|c| c.text.clone()))
        })
    };
    let themed = move || {
        data.with(|d| {
            d.profile.as_ref().and_then(|p| p.theme_colors).map(|c| {
                format!(
                    "--pc-a:{};--pc-b:{}",
                    c.primary.to_css(),
                    c.secondary.unwrap_or(c.primary).to_css()
                )
            })
        })
    };
    let banner_style = move || {
        data.with(|d| {
            let p = d.profile.as_ref();
            if let Some(src) = p
                .and_then(|p| p.banner.as_ref())
                .and_then(|b| media(&b.key))
            {
                format!("background-image:url('{src}')")
            } else if let Some(c) = p.and_then(|p| p.accent_color) {
                format!("background:{}", format::color_style_bg(&c))
            } else {
                let h = format::hue_of(&d.user.id.0);
                format!("background:hsl({h} 38% 40%)")
            }
        })
    };
    let effect = move || {
        let id = data.with(|d| d.profile.as_ref().and_then(|p| p.profile_effect))?;
        catalog.with(|c| {
            c.as_ref().and_then(|c| {
                c.effects
                    .iter()
                    .find(|e| e.id == id)
                    .map(|e| e.renderer.clone())
            })
        })
    };
    let decoration = move || {
        let id = data.with(|d| d.user.avatar_decoration)?;
        catalog.with(|c| {
            c.as_ref()
                .and_then(|c| c.decorations.iter().find(|e| e.id == id))
                .and_then(|d| media(&d.image.key))
        })
    };
    let roles = move || {
        data.with(|d| d.guild).map(|g| {
            ctx.store(Slices::MEMBERS | Slices::ROLES, |s| {
                s.member_roles(g, uid())
                    .into_iter()
                    .map(|r| (r.name.clone(), r.color.map(|c| format::color_style_bg(&c))))
                    .collect::<Vec<_>>()
            })
        })
    };
    let me = ctx.peek(|s| s.my_user_id());
    view! {
        <div
            class=move || format!("profile-card{}", if themed().is_some() { " themed" } else { "" })
            style=themed
        >
            {move || effect().map(|r| view! { <ProfileEffectLayer renderer=r/> })}
            <div class="pc-banner" style=banner_style></div>
            <div class="pc-avatar">
                {move || data.with(|d| {
                    let u = &d.user;
                    let src = u.avatar.as_ref().and_then(|a| media(&a.key));
                    view! {
                        <Avatar name=u.shown_name().to_string() src=src size=if large { 112 } else { 88 } status=Some(status()) hue=format::hue_of(&u.id.0) decoration=decoration()/>
                    }
                })}
            </div>
            <div class="pc-badges">
                {move || data.with(|d| d.user.is_bot()).then(|| view! { <span class="bot-tag">"BOT"</span> })}
            </div>
            <div class="pc-body">
                {move || data.with(|d| {
                    let (css, cls) = format::name_style(&d.user.name_style, None);
                    let shown = d.guild
                        .and_then(|g| ctx.peek(|s| s.member(g, d.user.id).map(|m| m.shown_name().to_string())))
                        .unwrap_or_else(|| d.user.shown_name().to_string());
                    let pronouns = d.profile.as_ref().and_then(|p| p.pronouns.clone()).filter(|p| !p.is_empty());
                    view! {
                        <div>
                            <div class=format!("pc-name {cls}") style=css>{shown}</div>
                            <div class="pc-handle">
                                "@"{d.user.username.clone()}
                                {pronouns.map(|p| view! { " · " {p} })}
                            </div>
                        </div>
                    }
                })}
                {move || custom().map(|c| view! { <div class="pc-section"><div style="font-size:.9rem">{c}</div></div> })}
                <Divider/>
                {move || data.with(|d| {
                    let bio = d.profile.as_ref().map(|p| p.bio.clone()).unwrap_or_default();
                    let since = d.profile.as_ref().map(|p| dates::short_date(dates::local(p.created_at)));
                    view! {
                        <div class="pc-section">
                            <h4>{t!("user.about")}</h4>
                            <div class="pc-bio">
                                {if bio.trim().is_empty() {
                                    view! { <span class="faint">{t!("user.no_bio")}</span> }.into_any()
                                } else {
                                    render_markdown(&bio)
                                }}
                            </div>
                        </div>
                        {since.map(|s| view! {
                            <div class="pc-section"><h4>{t!("user.member_since")}</h4><div style="font-size:.9rem">{s}</div></div>
                        })}
                    }
                })}
                {move || roles().filter(|r| !r.is_empty()).map(|r| view! {
                    <div class="pc-section">
                        <h4>{t!("user.roles")}</h4>
                        <div class="pc-roles">
                            {r.into_iter().map(|(name, color)| view! {
                                <span class="pill-tag"><span class="dot" style=format!("background:{}", color.unwrap_or_else(|| "var(--text-faint)".into()))></span>{name}</span>
                            }).collect_view()}
                        </div>
                    </div>
                })}
                {move || (large).then(|| data.with(|d| {
                    let mutual = d.profile.as_ref().map(|p| p.mutual_guilds.clone()).unwrap_or_default();
                    (!mutual.is_empty()).then(|| view! {
                        <div class="pc-section">
                            <h4>{t!("user.mutual_guilds")}</h4>
                            {mutual.into_iter().map(|g| {
                                let name = ctx.peek(|s| s.guild(g).map(|x| x.guild.name.clone())).unwrap_or_default();
                                view! {
                                    <button class="mutual-guild btn-ghost" style="border:0;background:transparent;width:100%;text-align:left" on:click=move |_| { ctx.ui.modal.set(None); ctx.open_guild(g); }>
                                        <Avatar name=name.clone() size=28 hue=format::hue_of(&g.0)/>
                                        <span>{name}</span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    })
                }))}
                {move || actions.then(|| {
                    let u = data.with(|d| d.user.clone());
                    let id = u.id;
                    if Some(id) == me {
                        view! {
                            <div class="pc-actions">
                                <Button block=true icon=IconName::Pencil on_click=move |_| {
                                    ctx.ui.popout.set(None);
                                    ctx.ui.modal.set(None);
                                    ctx.ui.settings.set(Some(SettingsSection::Profile));
                                }>"Edit profile"</Button>
                            </div>
                        }.into_any()
                    } else {
                        let friend = ctx.peek(|s| s.relationship(id).map(|r| r.kind));
                        let username = u.username.clone();
                        view! {
                            <div class="pc-actions">
                                <Button block=true icon=IconName::Message on_click=move |_| ctx.open_dm(id)>{t!("user.message")}</Button>
                                // e2ee: safety number / verification
                                <crate::screens::e2ee::VerifyButton user=id/>
                                {(friend.is_none()).then(|| view! {
                                    <IconButton icon=IconName::UserPlus label=t!("user.add_friend") on_click=move |_| {
                                        let username = username.clone();
                                        ctx.spawn("Couldn't send friend request", move |c| async move {
                                            c.http().send_friend_request(&FriendRequest { username: username.clone() }).await?;
                                            ctx.toaster.success(t!("home.add_friend.sent", name = username));
                                            Ok(())
                                        })
                                    }/>
                                })}
                                {(friend == Some(RelationshipKind::Friend)).then(|| view! { <span class="pill-tag"><Icon name=IconName::Users class="icon-xs"/>"Friend"</span> })}
                                // community: block/unblock, accept, more (report, copy id)
                                <crate::screens::community::social::ProfileExtraActions user=id/>
                            </div>
                        }.into_any()
                    }
                })}
            </div>
        </div>
    }
}

fn fetch_profile(user: UserId, guild: Option<GuildId>) -> RwSignal<Option<UserProfile>> {
    let sig = RwSignal::new(None);
    if let Some(c) = use_app().client() {
        leptos::task::spawn_local(async move {
            if let Ok(p) = c.http().user_profile(user, guild).await {
                sig.set(Some(p));
            }
        });
    }
    sig
}

fn card_data(
    user: UserId,
    guild: Option<GuildId>,
    profile: RwSignal<Option<UserProfile>>,
) -> Signal<CardData> {
    let ctx = use_app();
    Signal::derive(move || {
        let p = profile.get();
        let u = p
            .as_ref()
            .map(|p| p.user.clone())
            .or_else(|| ctx.store(Slices::USERS, |s| s.user(user).cloned()))
            .unwrap_or_else(|| User {
                id: user,
                username: "unknown".into(),
                display_name: None,
                avatar: None,
                flags: Default::default(),
                avatar_decoration: None,
                name_style: Default::default(),
            });
        CardData {
            user: u,
            profile: p,
            guild,
        }
    })
}

#[component]
pub fn UserPopout(popout: Popout) -> impl IntoView {
    let ctx = use_app();
    let profile = fetch_profile(popout.user, popout.guild);
    let data = card_data(popout.user, popout.guild, profile);
    let close = Callback::new(move |_| ctx.ui.popout.set(None));
    let (x, y) = place(popout.x, popout.y, 340.0, 460.0);
    let user = popout.user;
    let guild = popout.guild;
    view! {
        <Popover x=x y=y width=340.0 height_hint=460.0 on_close=close class="popout-layer">
            <ProfileCard data=data actions=true/>
            <div style="padding:6px 12px 10px;text-align:center">
                <button class="btn btn-link" style="font-size:.8rem" on:click=move |_| {
                    ctx.ui.popout.set(None);
                    ctx.ui.modal.set(Some(ModalKind::Profile { user, guild }));
                }>{t!("user.profile")}</button>
            </div>
        </Popover>
    }
}

#[component]
pub fn ProfileModal(
    user: UserId,
    guild: Option<GuildId>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let profile = fetch_profile(user, guild);
    let data = card_data(user, guild, profile);
    view! {
        <Modal on_close=on_close size=ModalSize::Md class="profile-modal">
            <ProfileCard data=data large=true actions=true/>
        </Modal>
    }
}
