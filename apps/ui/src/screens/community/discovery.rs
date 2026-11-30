//! Instance-local guild discovery: search + browse discoverable guilds,
//! preview and join.

use super::{CModal, community};
use crate::components::*;
use crate::logic::format::hue_of;
use crate::screens::shell::media;
use crate::state::{AppCtx, ModalKind, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::GuildId;
use miackalvin_proto::models::GuildPreview;
use miackalvin_proto::rest::DiscoveryQuery;

/// Server page size for `GET /discovery`.
const PAGE: usize = 24;

fn banner_style(g: &GuildPreview) -> String {
    match g
        .banner
        .as_ref()
        .or(g.splash.as_ref())
        .and_then(|a| media(&a.key))
    {
        Some(src) => format!("background-image:url('{src}')"),
        None => {
            let h = hue_of(&g.id.0);
            format!(
                "background:linear-gradient(135deg,hsl({h} 55% 42%),hsl({} 60% 30%))",
                (h + 60) % 360
            )
        }
    }
}

/// Join a discoverable guild (its id works as an invite code) and open it.
pub fn join(ctx: AppCtx, guild: GuildId, busy: RwSignal<bool>) {
    if ctx.peek(|s| s.guild(guild).is_some()) {
        community().close();
        ctx.open_guild(guild);
        return;
    }
    busy.set(true);
    let Some(c) = ctx.client() else { return };
    leptos::task::spawn_local(async move {
        match c.join_invite(&guild.to_string()).await {
            Ok(g) => {
                busy.set(false);
                community().close();
                ctx.toaster
                    .success(t!("cm.discovery.joined", name = g.guild.name));
                ctx.open_guild(g.guild.id);
            }
            Err(e) => {
                busy.set(false);
                ctx.toaster
                    .error(t!("cm.discovery.join_failed"), e.user_message());
            }
        }
    });
}

#[component]
pub fn DiscoveryPage() -> impl IntoView {
    let ctx = use_app();
    let query = RwSignal::new(String::new());
    let items = RwSignal::new(Vec::<GuildPreview>::new());
    let loading = RwSignal::new(false);
    let more = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let seq = StoredValue::new(0u64);
    let load = move |reset: bool| {
        let Some(c) = ctx.client() else { return };
        seq.update_value(|s| *s += 1);
        let mine = seq.get_value();
        let offset = if reset {
            0
        } else {
            items.with_untracked(|v| v.len()) as u32
        };
        let q = query.get_untracked().trim().to_string();
        loading.set(true);
        leptos::task::spawn_local(async move {
            let r = c
                .http()
                .discovery(&DiscoveryQuery {
                    q: (!q.is_empty()).then_some(q),
                    offset: Some(offset),
                })
                .await;
            if seq.try_get_value() != Some(mine) {
                return;
            }
            loading.set(false);
            match r {
                Ok(page) => {
                    more.set(page.len() >= PAGE);
                    error.set(None);
                    if reset {
                        items.set(page);
                    } else {
                        items.update(|v| v.extend(page));
                    }
                }
                Err(e) => error.set(Some(e.user_message())),
            }
        });
    };
    load(true);
    // Debounced search-as-you-type.
    let generation = StoredValue::new(0u64);
    let on_input = move |v: String| {
        query.set(v);
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        set_timeout(
            move || {
                if generation.try_get_value() == Some(mine) {
                    load(true);
                }
            },
            std::time::Duration::from_millis(300),
        );
    };
    let joined = move |g: GuildId| ctx.store(Slices::GUILDS, |s| s.guild(g).is_some());
    view! {
        <section class="cm-discovery" aria-label=t!("cm.discovery.title")>
            <header class="main-header">
                <IconButton icon=IconName::Menu label="Open navigation" class="mobile-only" on_click=move |_| ctx.ui.nav_open.set(true)/>
                <div class="channel-title"><Icon name=IconName::Compass/><h1>{t!("cm.discovery.title")}</h1></div>
                <div class="spacer"></div>
                <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Link on_click=move |_| ctx.ui.modal.set(Some(ModalKind::JoinGuild(None)))>{t!("cm.discovery.have_invite")}</Button>
                <IconButton icon=IconName::X label=t!("common.close") on_click=move |_| community().close_discovery()/>
            </header>
            <div class="cm-discovery-scroll">
                <div class="cm-discovery-hero">
                    <h2>{t!("cm.discovery.headline")}</h2>
                    <p class="muted">{t!("cm.discovery.subtitle")}</p>
                    <label class="cm-discovery-search">
                        <Icon name=IconName::Search/>
                        <input
                            placeholder=t!("cm.discovery.search")
                            aria-label=t!("cm.discovery.search")
                            prop:value=move || query.get()
                            on:input=move |ev| on_input(event_target_value(&ev))
                            on:keydown=move |ev: web_sys::KeyboardEvent| if ev.key() == "Enter" { load(true) }
                        />
                    </label>
                </div>
                {move || error.get().map(|e| view! { <div class="form-error" style="margin:0 24px">{e}</div> })}
                {move || {
                    let list = items.get();
                    if list.is_empty() && !loading.get() {
                        return view! {
                            <EmptyState title=t!("cm.discovery.empty").to_string() body=t!("cm.discovery.empty_body") art=EmptyArt::Search/>
                        }.into_any();
                    }
                    view! {
                        <div class="cm-discovery-grid">
                            {list.into_iter().map(|g| {
                                let id = g.id;
                                let icon = g.icon.as_ref().and_then(|a| media(&a.key));
                                let card = g.clone();
                                view! {
                                    <article class="cm-guild-card" role="button" tabindex="0"
                                        on:click=move |_| community().open(CModal::DiscoveryPreview { guild: Box::new(card.clone()) })
                                    >
                                        <div class="cm-guild-banner" style=banner_style(&g)></div>
                                        <div class="cm-guild-icon"><Avatar name=g.name.clone() src=icon size=48 hue=hue_of(&g.id.0)/></div>
                                        <div class="cm-guild-body">
                                            <h3 class="ellipsis">{g.name.clone()}</h3>
                                            <p class="muted cm-guild-desc">{g.description.clone().unwrap_or_else(|| t!("cm.discovery.no_description").to_string())}</p>
                                            <div class="row faint cm-guild-counts">
                                                <span><span class="cm-online-dot"></span>{t!("guild.online_count", n = g.online_count)}</span>
                                                <span><span class="cm-member-dot"></span>{t!("guild.members_count", n = g.member_count)}</span>
                                                <span class="grow"></span>
                                                {move || joined(id).then(|| view! { <span class="pill-tag">{t!("cm.discovery.joined_tag")}</span> })}
                                            </div>
                                        </div>
                                    </article>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any()
                }}
                {move || loading.get().then(|| view! { <div class="history-loading"><Spinner/></div> })}
                <Show when=move || more.get() && !loading.get()>
                    <div class="cm-more"><Button variant=Variant::Secondary on_click=move |_| load(false)>{t!("cm.load_more")}</Button></div>
                </Show>
            </div>
        </section>
    }
}

#[component]
pub fn PreviewModal(guild: GuildPreview, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let busy = RwSignal::new(false);
    let id = guild.id;
    let icon = guild.icon.as_ref().and_then(|a| media(&a.key));
    let member = move || ctx.store(Slices::GUILDS, |s| s.guild(id).is_some());
    view! {
        <Modal on_close=on_close size=ModalSize::Sm class="cm-preview">
            <div class="cm-guild-banner large" style=banner_style(&guild)></div>
            <div class="modal-body cm-preview-body">
                <div class="cm-guild-icon"><Avatar name=guild.name.clone() src=icon size=72 hue=hue_of(&guild.id.0)/></div>
                <h2>{guild.name.clone()}</h2>
                <div class="row faint cm-guild-counts">
                    <span><span class="cm-online-dot"></span>{t!("guild.online_count", n = guild.online_count)}</span>
                    <span><span class="cm-member-dot"></span>{t!("guild.members_count", n = guild.member_count)}</span>
                </div>
                <p class="muted">{guild.description.clone().unwrap_or_else(|| t!("cm.discovery.no_description").to_string())}</p>
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.close")}</Button>
                <Button loading=busy on_click=move |_| join(ctx, id, busy)>
                    {move || if member() { t!("cm.discovery.open") } else { t!("cm.discovery.join") }}
                </Button>
            </div>
        </Modal>
    }
}
