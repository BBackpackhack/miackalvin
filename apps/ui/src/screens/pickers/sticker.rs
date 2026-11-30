//! Sticker picker: server sticker packs, external ones gated by
//! `USE_EXTERNAL_STICKERS`. Picking sends the sticker right away.

use super::icons::{XIcon, XIconName};
use crate::components::*;
use crate::logic::format::hue_of;
use crate::screens::shell::media;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::Sticker;
use miackalvin_proto::{ChannelId, GuildId, Permissions};
use wasm_bindgen::JsCast;

#[derive(Clone, Debug, PartialEq)]
struct Pack {
    guild: GuildId,
    name: String,
    icon: Option<String>,
    locked: bool,
    stickers: Vec<Sticker>,
}

#[component]
pub fn StickerPicker(
    channel: ChannelId,
    #[prop(into)] on_pick: Callback<Sticker>,
) -> impl IntoView {
    let ctx = use_app();
    let query = RwSignal::new(String::new());
    let hovered = RwSignal::new(None::<Sticker>);
    let packs = Memo::new(move |_| {
        let q = query.get().trim().to_lowercase();
        ctx.store(
            Slices::EXPRESSIONS | Slices::GUILDS | Slices::CHANNELS | Slices::ROLES,
            |s| {
                let here = s.channel(channel).and_then(|c| c.guild_id);
                let external = s.can(channel, Permissions::USE_EXTERNAL_STICKERS);
                let mut out: Vec<Pack> = s
                    .guilds()
                    .filter(|g| !g.stickers.is_empty())
                    .map(|g| Pack {
                        guild: g.guild.id,
                        name: g.guild.name.clone(),
                        icon: g.guild.icon.as_ref().map(|i| i.key.clone()),
                        locked: Some(g.guild.id) != here && !external,
                        stickers: g
                            .stickers
                            .iter()
                            .filter(|st| {
                                q.is_empty()
                                    || st.name.to_lowercase().contains(&q)
                                    || st.tags.to_lowercase().contains(&q)
                                    || st.description.to_lowercase().contains(&q)
                            })
                            .cloned()
                            .collect(),
                    })
                    .filter(|p| !p.stickers.is_empty())
                    .collect();
                out.sort_by_key(|p| (Some(p.guild) != here, p.locked, p.name.to_lowercase()));
                out
            },
        )
    });
    let all = StoredValue::new(Vec::<(Sticker, bool)>::new());
    Effect::new(move |_| {
        all.set_value(packs.with(|p| {
            p.iter()
                .flat_map(|p| p.stickers.iter().map(|s| (s.clone(), p.locked)))
                .collect()
        }));
    });
    let at = move |t: Option<web_sys::EventTarget>| -> Option<(Sticker, bool)> {
        let el = t?
            .dyn_into::<web_sys::Element>()
            .ok()?
            .closest("[data-idx]")
            .ok()??;
        let i: usize = el.get_attribute("data-idx")?.parse().ok()?;
        all.with_value(|a| a.get(i).cloned())
    };
    let choose = move |s: Sticker, locked: bool| {
        if locked {
            ctx.toaster.info(t!("composer.sticker.external_locked"));
        } else {
            on_pick.run(s);
        }
    };
    view! {
        <div class="xp-stickers" role="dialog" aria-label=t!("composer.sticker.title")>
            <div class="xp-top">
                <label class="xp-search">
                    <XIcon name=XIconName::Search class="icon-sm"/>
                    <input
                        type="search"
                        placeholder=t!("composer.sticker.search")
                        aria-label=t!("composer.sticker.search")
                        prop:value=move || query.get()
                        on:input=move |ev| query.set(event_target_value(&ev))
                    />
                </label>
            </div>
            <div
                class="xp-grid xp-sticker-grid"
                on:click=move |ev: web_sys::MouseEvent| if let Some((s, l)) = at(ev.target()) { choose(s, l) }
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    if matches!(ev.key().as_str(), "Enter" | " ") && let Some((s, l)) = at(ev.target()) {
                        ev.prevent_default();
                        choose(s, l);
                    }
                }
                on:mouseover=move |ev: web_sys::MouseEvent| if let Some((s, _)) = at(ev.target()) { hovered.set(Some(s)) }
            >
                {move || {
                    let list = packs.get();
                    if list.is_empty() {
                        return view! {
                            <div class="xp-empty">
                                <XIcon name=XIconName::Sticker class="icon-lg"/>
                                <p>{if query.with(|q| q.trim().is_empty()) { t!("composer.sticker.none") } else { t!("composer.sticker.no_match") }}</p>
                            </div>
                        }.into_any();
                    }
                    let mut idx = 0usize;
                    list.into_iter().map(|p| {
                        let cells = p.stickers.iter().map(|s| {
                            let i = idx;
                            idx += 1;
                            let label = if p.locked { format!("{} · {}", s.name, t!("composer.emoji.locked")) } else { s.name.clone() };
                            view! {
                                <button type="button" class=if p.locked { "xp-sticker locked" } else { "xp-sticker" } data-idx=i.to_string() aria-label=label.clone() title=label aria-disabled=p.locked.then_some("true")>
                                    <img src=media(&s.key) alt="" loading="lazy" draggable="false"/>
                                </button>
                            }
                        }).collect_view();
                        view! {
                            <section class="xp-sec" aria-label=p.name.clone()>
                                <h5 class="xp-sec-title">
                                    <Avatar name=p.name.clone() src=p.icon.clone().and_then(|k| media(&k)) size=16 hue=hue_of(&p.guild.0)/>
                                    <span>{p.name.clone()}</span>
                                    {p.locked.then(|| view! { <XIcon name=XIconName::Lock class="icon-xs"/> })}
                                </h5>
                                <div class="xp-sticker-cells">{cells}</div>
                            </section>
                        }
                    }).collect_view().into_any()
                }}
            </div>
            <footer class="xp-preview" aria-live="polite">
                {move || match hovered.get() {
                    None => view! { <span class="faint">{t!("composer.sticker.hint")}</span> }.into_any(),
                    Some(s) => view! {
                        <span class="xp-preview-text">
                            <strong class="ellipsis">{s.name.clone()}</strong>
                            <span class="faint ellipsis">{s.description.clone()}</span>
                        </span>
                    }.into_any(),
                }}
            </footer>
        </div>
    }
}
