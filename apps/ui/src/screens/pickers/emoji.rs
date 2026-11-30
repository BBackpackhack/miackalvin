//! Emoji picker: search, favourites, recents, server emoji (role and
//! `USE_EXTERNAL_EMOJIS` rules), the full Unicode set by category, skin
//! tones and keyboard navigation. Reusable anywhere via `on_pick`.

use super::icons::{XIcon, XIconName};
use crate::components::*;
use crate::logic::composer::emoji::{self, CATEGORIES, Picked, Usable};
use crate::logic::format::hue_of;
use crate::logic::fuzzy::rank;
use crate::screens::shell::media;
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::Emoji;
use miackalvin_proto::{ChannelId, GuildId, Permissions};
use wasm_bindgen::JsCast;

/// Grid width (cells per row) — keep in sync with `.xp-cells` in composer.css.
const COLS: usize = 9;

/// A pick from the picker.
#[derive(Clone, Debug, PartialEq)]
pub struct PickEvent {
    pub emoji: Picked,
    /// Shift was held: keep the picker open.
    pub keep_open: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Unicode {
        glyph: String,
        name: &'static str,
        shortcode: String,
    },
    Custom {
        emoji: Emoji,
        usable: Usable,
        guild: String,
    },
}

impl Item {
    fn picked(&self) -> Picked {
        match self {
            Item::Unicode { glyph, .. } => Picked::Unicode(glyph.clone()),
            Item::Custom { emoji, .. } => Picked::Custom {
                id: emoji.id,
                name: emoji.name.clone(),
                animated: emoji.animated,
            },
        }
    }
    fn key(&self) -> String {
        self.picked().key()
    }
    fn label(&self) -> String {
        match self {
            Item::Unicode { shortcode, .. } => format!(":{shortcode}:"),
            Item::Custom { emoji, .. } => format!(":{}:", emoji.name),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum SecIcon {
    Glyph(&'static str),
    Icon(XIconName),
    Guild(String, Option<String>, u16),
}

#[derive(Clone, Debug, PartialEq)]
struct Section {
    id: String,
    label: String,
    icon: SecIcon,
    items: Vec<Item>,
}

fn unicode_item(glyph: &str, tone: u8) -> Option<Item> {
    let base = emojis::get(glyph)?;
    let toned = if base.skin_tones().is_some() {
        emoji::with_tone(base.as_str(), tone)
    } else {
        glyph.to_string()
    };
    Some(Item::Unicode {
        shortcode: emoji::shortcode_of(&toned)
            .map_or_else(|| base.name().replace(' ', "_"), str::to_string),
        name: base.name(),
        glyph: toned,
    })
}

struct Ctx {
    here: Option<GuildId>,
    external: bool,
}

fn custom_items(ctx: &AppCtx, c: &Ctx) -> Vec<(GuildId, String, Option<String>, Vec<Item>)> {
    ctx.store(Slices::EXPRESSIONS | Slices::GUILDS | Slices::ROLES, |s| {
        let mut out: Vec<(GuildId, String, Option<String>, Vec<Item>)> = s
            .guilds()
            .filter(|g| !g.emojis.is_empty())
            .map(|g| {
                let mut items: Vec<Item> = g
                    .emojis
                    .iter()
                    .map(|e| Item::Custom {
                        usable: emoji::custom_usable(
                            g.guild.id,
                            &e.roles,
                            &g.me.roles,
                            c.here,
                            c.external,
                        ),
                        emoji: e.clone(),
                        guild: g.guild.name.clone(),
                    })
                    .collect();
                items.sort_by_key(Item::label);
                (
                    g.guild.id,
                    g.guild.name.clone(),
                    g.guild.icon.as_ref().map(|i| i.key.clone()),
                    items,
                )
            })
            .collect();
        // The current server first.
        out.sort_by_key(|(id, name, _, _)| (Some(*id) != c.here, name.to_lowercase()));
        out
    })
}

fn find_key(
    key: &str,
    customs: &[(GuildId, String, Option<String>, Vec<Item>)],
    tone: u8,
) -> Option<Item> {
    match Picked::from_key(key)? {
        Picked::Unicode(g) => unicode_item(&g, tone).map(|i| match i {
            // Keep the exact tone that was picked.
            Item::Unicode {
                name, shortcode, ..
            } => Item::Unicode {
                glyph: g.clone(),
                name,
                shortcode,
            },
            other => other,
        }),
        Picked::Custom { id, .. } => customs
            .iter()
            .flat_map(|(_, _, _, items)| items.iter())
            .find(|i| matches!(i, Item::Custom { emoji, .. } if emoji.id == id))
            .cloned(),
    }
}

/// Persist a list in `UserSettings.extra`.
pub(crate) fn save_list(ctx: AppCtx, key: &'static str, list: Vec<String>) {
    ctx.spawn("Couldn't save emoji settings", move |c| async move {
        c.update_settings(|s| emoji::write_list(&mut s.extra, key, &list))
            .await
            .map(|_| ())
    });
}

/// Record a pick in the recents list (also used for reactions).
pub fn remember(ctx: AppCtx, picked: &Picked) {
    let mut recents = ctx.peek(|s| emoji::read_list(&s.settings().extra, emoji::RECENTS_KEY));
    emoji::push_recent(&mut recents, &picked.key());
    save_list(ctx, emoji::RECENTS_KEY, recents);
}

#[component]
pub fn EmojiPicker(
    #[prop(into)] on_pick: Callback<PickEvent>,
    /// Channel the emoji is for (custom emoji rules). `None` = anywhere.
    #[prop(optional)]
    channel: Option<ChannelId>,
    /// Hide server emoji (e.g. for places that only accept Unicode).
    #[prop(optional)]
    unicode_only: bool,
    #[prop(optional)] autofocus: bool,
) -> impl IntoView {
    let ctx = use_app();
    let query = RwSignal::new(String::new());
    let hovered = RwSignal::new(None::<Item>);
    let tone_open = RwSignal::new(false);
    let active = RwSignal::new(String::from("recent"));
    let grid = NodeRef::<leptos::html::Div>::new();
    let search = NodeRef::<leptos::html::Input>::new();
    let flat = StoredValue::new(Vec::<Item>::new());
    let focus_idx = StoredValue::new(0usize);

    // Local copy so settings writes (recents) don't re-render the grid.
    let tone_sig = RwSignal::new(ctx.peek(|s| emoji::read_tone(&s.settings().extra)));
    let tone = move || tone_sig.get();
    let favorites = move || {
        ctx.store(Slices::SETTINGS, |s| {
            emoji::read_list(&s.settings().extra, emoji::FAVORITES_KEY)
        })
    };
    let rules = move || {
        let here = channel.and_then(|c| {
            ctx.store(Slices::CHANNELS, |s| {
                s.channel(c).and_then(|ch| ch.guild_id)
            })
        });
        let external = channel.is_none_or(|c| {
            ctx.store(Slices::CHANNELS | Slices::ROLES, |s| {
                s.can(c, Permissions::USE_EXTERNAL_EMOJIS)
            })
        });
        Ctx { here, external }
    };

    let sections = Memo::new(move |_| {
        let tone = tone();
        let customs = if unicode_only {
            vec![]
        } else {
            custom_items(&ctx, &rules())
        };
        let q = query.get();
        let mut out = vec![];
        if !q.trim().is_empty() {
            let mut items = vec![];
            let all: Vec<&Item> = customs.iter().flat_map(|(_, _, _, i)| i.iter()).collect();
            let names: Vec<(usize, String)> = all
                .iter()
                .enumerate()
                .map(|(i, it)| (i, it.label().trim_matches(':').to_string()))
                .collect();
            let mut found: Vec<Item> = rank(&q, &names, 40)
                .into_iter()
                .map(|(i, _)| all[i].clone())
                .collect();
            found.sort_by_key(|i| {
                !matches!(
                    i,
                    Item::Custom {
                        usable: Usable::Yes,
                        ..
                    }
                )
            });
            items.extend(found);
            items.extend(
                emoji::search(&q, 160)
                    .into_iter()
                    .filter_map(|e| unicode_item(e.glyph, tone)),
            );
            out.push(Section {
                id: "search".into(),
                label: t!("composer.emoji.results").to_string(),
                icon: SecIcon::Icon(XIconName::Search),
                items,
            });
            return out;
        }
        // Read untracked: picking/starring while open must not re-render
        // (and scroll-reset) the grid; the lists refresh on the next open.
        let saved = ctx.peek(|s| {
            let x = &s.settings().extra;
            (
                emoji::read_list(x, emoji::FAVORITES_KEY),
                emoji::read_list(x, emoji::RECENTS_KEY),
            )
        });
        let favs: Vec<Item> = saved
            .0
            .iter()
            .filter_map(|k| find_key(k, &customs, tone))
            .collect();
        if !favs.is_empty() {
            out.push(Section {
                id: "favorites".into(),
                label: t!("composer.emoji.favorites").to_string(),
                icon: SecIcon::Icon(XIconName::Star),
                items: favs,
            });
        }
        let rec: Vec<Item> = saved
            .1
            .iter()
            .filter_map(|k| find_key(k, &customs, tone))
            .collect();
        if !rec.is_empty() {
            out.push(Section {
                id: "recent".into(),
                label: t!("composer.emoji.recent").to_string(),
                icon: SecIcon::Icon(XIconName::Clock),
                items: rec,
            });
        }
        for (gid, name, icon, items) in customs {
            out.push(Section {
                id: format!("g-{gid}"),
                label: name.clone(),
                icon: SecIcon::Guild(name, icon.and_then(|k| media(&k)), hue_of(&gid.0)),
                items,
            });
        }
        for (ci, cat) in CATEGORIES.iter().enumerate() {
            out.push(Section {
                id: cat.id.to_string(),
                label: cat.label.to_string(),
                icon: SecIcon::Glyph(cat.icon),
                items: emoji::category(ci)
                    .filter_map(|e| unicode_item(e.glyph, tone))
                    .collect(),
            });
        }
        out
    });

    Effect::new(move |_| {
        let all: Vec<Item> =
            sections.with(|s| s.iter().flat_map(|s| s.items.iter().cloned()).collect());
        flat.set_value(all);
        focus_idx.set_value(0);
    });

    if autofocus {
        Effect::new(move |_| {
            if let Some(el) = search.get() {
                let _ = el.focus();
            }
        });
    }

    let pick = move |item: &Item, shift: bool| {
        if let Item::Custom { usable, .. } = item {
            match usable {
                Usable::Yes => {}
                Usable::External => {
                    ctx.toaster.info(t!("composer.emoji.external_locked"));
                    return;
                }
                Usable::Roles => {
                    ctx.toaster.info(t!("composer.emoji.role_locked"));
                    return;
                }
            }
        }
        let picked = item.picked();
        remember(ctx, &picked);
        on_pick.run(PickEvent {
            emoji: picked,
            keep_open: shift,
        });
    };

    let item_at = move |target: Option<web_sys::EventTarget>| -> Option<(usize, Item)> {
        let el = target?
            .dyn_into::<web_sys::Element>()
            .ok()?
            .closest("[data-idx]")
            .ok()??;
        let idx: usize = el.get_attribute("data-idx")?.parse().ok()?;
        flat.with_value(|f| f.get(idx).cloned()).map(|i| (idx, i))
    };

    let focus_cell = move |idx: usize| {
        let n = flat.with_value(Vec::len);
        if n == 0 {
            return;
        }
        let idx = idx.min(n - 1);
        focus_idx.set_value(idx);
        if let Some(g) = grid.get_untracked()
            && let Ok(Some(el)) = g.query_selector(&format!("[data-idx=\"{idx}\"]"))
            && let Ok(el) = el.dyn_into::<web_sys::HtmlElement>()
        {
            let _ = el.focus();
            if let Some(i) = flat.with_value(|f| f.get(idx).cloned()) {
                hovered.set(Some(i));
            }
        }
    };

    let toggle_favorite = move |item: &Item| {
        let mut favs = ctx.peek(|s| emoji::read_list(&s.settings().extra, emoji::FAVORITES_KEY));
        emoji::toggle(&mut favs, &item.key());
        save_list(ctx, emoji::FAVORITES_KEY, favs);
    };

    let on_grid_key = move |ev: web_sys::KeyboardEvent| {
        let cur = focus_idx.get_value();
        let next = match ev.key().as_str() {
            "ArrowRight" => Some(cur + 1),
            "ArrowLeft" => Some(cur.saturating_sub(1)),
            "ArrowDown" => Some(cur + COLS),
            "ArrowUp" if cur < COLS => {
                ev.prevent_default();
                if let Some(s) = search.get_untracked() {
                    let _ = s.focus();
                }
                None
            }
            "ArrowUp" => Some(cur - COLS),
            "Home" => Some(0),
            "End" => Some(usize::MAX),
            "Enter" | " " => {
                ev.prevent_default();
                if let Some(i) = flat.with_value(|f| f.get(cur).cloned()) {
                    pick(&i, ev.shift_key());
                }
                None
            }
            _ => None,
        };
        if let Some(n) = next {
            ev.prevent_default();
            focus_cell(n);
        }
    };

    let scroll_to = move |id: String| {
        if let Some(g) = grid.get_untracked()
            && let Ok(Some(sec)) = g.query_selector(&format!("section[data-sec=\"{id}\"]"))
            && let Ok(sec) = sec.dyn_into::<web_sys::HtmlElement>()
        {
            g.set_scroll_top(sec.offset_top());
            active.set(id);
        }
    };

    let on_scroll = move |_| {
        let Some(g) = grid.get_untracked() else {
            return;
        };
        let top = g.scroll_top() + 12;
        let Ok(list) = g.query_selector_all("section[data-sec]") else {
            return;
        };
        let mut cur = None;
        for i in 0..list.length() {
            if let Some(el) = list
                .item(i)
                .and_then(|n| n.dyn_into::<web_sys::HtmlElement>().ok())
            {
                if el.offset_top() <= top {
                    cur = el.get_attribute("data-sec");
                } else {
                    break;
                }
            }
        }
        if let Some(c) = cur
            && active.get_untracked() != c
        {
            active.set(c);
        }
    };

    let favorites_now = move || favorites();
    view! {
        <div class="xp-emoji" role="dialog" aria-label=t!("composer.emoji.title")>
            <div class="xp-top">
                <label class="xp-search">
                    <XIcon name=XIconName::Search class="icon-sm"/>
                    <input
                        node_ref=search
                        type="search"
                        placeholder=t!("composer.emoji.search")
                        aria-label=t!("composer.emoji.search")
                        prop:value=move || query.get()
                        on:input=move |ev| {
                            query.set(event_target_value(&ev));
                            if let Some(g) = grid.get_untracked() { g.set_scroll_top(0); }
                        }
                        on:keydown=move |ev: web_sys::KeyboardEvent| match ev.key().as_str() {
                            "ArrowDown" => { ev.prevent_default(); focus_cell(0); }
                            "Enter" => {
                                ev.prevent_default();
                                if let Some(i) = flat.with_value(|f| f.first().cloned()) {
                                    pick(&i, ev.shift_key());
                                }
                            }
                            _ => {}
                        }
                    />
                </label>
                <div class="xp-tone">
                    <button
                        type="button"
                        class="xp-tone-btn"
                        aria-label=t!("composer.emoji.skin_tone")
                        aria-expanded=move || if tone_open.get() { "true" } else { "false" }
                        data-tooltip=t!("composer.emoji.skin_tone")
                        on:click=move |_| tone_open.update(|o| *o = !*o)
                    >
                        {move || emoji::SKIN_TONES[tone() as usize].1}
                    </button>
                    <Show when=move || tone_open.get()>
                        <div class="xp-tone-menu" role="listbox" aria-label=t!("composer.emoji.skin_tone")>
                            {emoji::SKIN_TONES.iter().map(|(i, sw)| {
                                let i = *i;
                                view! {
                                    <button
                                        type="button"
                                        role="option"
                                        class=move || if tone() == i { "xp-tone-opt active" } else { "xp-tone-opt" }
                                        aria-selected=move || if tone() == i { "true" } else { "false" }
                                        on:click=move |_| {
                                            tone_open.set(false);
                                            tone_sig.set(i);
                                            ctx.spawn("Couldn't save skin tone", move |c| async move {
                                                c.update_settings(|s| { s.extra.insert(emoji::SKIN_TONE_KEY.into(), serde_json::json!(i)); }).await.map(|_| ())
                                            });
                                        }
                                    >{*sw}</button>
                                }
                            }).collect_view()}
                        </div>
                    </Show>
                </div>
            </div>
            <div class="xp-body">
                <Show when=move || query.with(|q| q.trim().is_empty())>
                    <nav class="xp-cats" aria-label=t!("composer.emoji.categories")>
                        {move || sections.get().into_iter().map(|s| {
                            let id = s.id.clone();
                            let id2 = s.id.clone();
                            let label = s.label.clone();
                            view! {
                                <button
                                    type="button"
                                    class=move || if active.get() == id { "xp-cat active" } else { "xp-cat" }
                                    aria-label=label.clone()
                                    title=label.clone()
                                    on:click=move |_| scroll_to(id2.clone())
                                >
                                    {match s.icon {
                                        SecIcon::Glyph(g) => view! { <span class="xp-cat-glyph">{g}</span> }.into_any(),
                                        SecIcon::Icon(i) => view! { <XIcon name=i class="icon-sm"/> }.into_any(),
                                        SecIcon::Guild(n, src, hue) => view! { <Avatar name=n src=src size=24 hue=hue/> }.into_any(),
                                    }}
                                </button>
                            }
                        }).collect_view()}
                    </nav>
                </Show>
                <div
                    class="xp-grid"
                    node_ref=grid
                    tabindex="-1"
                    on:scroll=on_scroll
                    on:keydown=on_grid_key
                    on:click=move |ev: web_sys::MouseEvent| {
                        if let Some((i, item)) = item_at(ev.target()) {
                            focus_idx.set_value(i);
                            pick(&item, ev.shift_key());
                        }
                    }
                    on:contextmenu=move |ev: web_sys::MouseEvent| {
                        if let Some((_, item)) = item_at(ev.target()) {
                            ev.prevent_default();
                            toggle_favorite(&item);
                        }
                    }
                    on:mouseover=move |ev: web_sys::MouseEvent| {
                        if let Some((_, item)) = item_at(ev.target())
                            && hovered.with_untracked(|h| h.as_ref() != Some(&item))
                        {
                            hovered.set(Some(item));
                        }
                    }
                >
                    {move || {
                        let mut idx = 0usize;
                        let secs = sections.get();
                        if secs.iter().all(|s| s.items.is_empty()) {
                            return view! { <div class="xp-empty">{t!("composer.emoji.none")}</div> }.into_any();
                        }
                        secs.into_iter().filter(|s| !s.items.is_empty()).map(|s| {
                            let cells = s.items.iter().map(|item| {
                                let i = idx;
                                idx += 1;
                                match item {
                                    Item::Unicode { glyph, name, .. } => view! {
                                        <button type="button" class="xp-cell" tabindex="-1" data-idx=i.to_string() aria-label=*name>{glyph.clone()}</button>
                                    }.into_any(),
                                    Item::Custom { emoji, usable, guild } => {
                                        let locked = *usable != Usable::Yes;
                                        let title = if locked {
                                            format!(":{}: · {}", emoji.name, t!("composer.emoji.locked"))
                                        } else {
                                            format!(":{}: · {guild}", emoji.name)
                                        };
                                        view! {
                                            <button type="button" class=if locked { "xp-cell locked" } else { "xp-cell" } tabindex="-1" data-idx=i.to_string() aria-label=title.clone() aria-disabled=locked.then_some("true") title=title>
                                                <img src=media(&emoji.key) alt="" loading="lazy" draggable="false"/>
                                                {locked.then(|| view! { <span class="xp-lock"><XIcon name=XIconName::Lock class="icon-xs"/></span> })}
                                            </button>
                                        }.into_any()
                                    }
                                }
                            }).collect_view();
                            view! {
                                <section class="xp-sec" data-sec=s.id.clone() aria-label=s.label.clone()>
                                    <h5 class="xp-sec-title">{s.label.clone()}</h5>
                                    <div class="xp-cells" role="group">{cells}</div>
                                </section>
                            }
                        }).collect_view().into_any()
                    }}
                </div>
            </div>
            <footer class="xp-preview" aria-live="polite">
                {move || match hovered.get() {
                    None => view! { <span class="faint">{t!("composer.emoji.hint")}</span> }.into_any(),
                    Some(item) => {
                        let fav = favorites_now().contains(&item.key());
                        let it = item.clone();
                        view! {
                            <span class="xp-preview-glyph">
                                {match &item {
                                    Item::Unicode { glyph, .. } => view! { <span>{glyph.clone()}</span> }.into_any(),
                                    Item::Custom { emoji, .. } => view! { <img src=media(&emoji.key) alt=""/> }.into_any(),
                                }}
                            </span>
                            <span class="xp-preview-text">
                                <strong class="ellipsis">{item.label()}</strong>
                                <span class="faint ellipsis">{match &item {
                                    Item::Unicode { name, .. } => (*name).to_string(),
                                    Item::Custom { guild, .. } => guild.clone(),
                                }}</span>
                            </span>
                            <button
                                type="button"
                                class=if fav { "icon-btn icon-btn-sm active xp-fav" } else { "icon-btn icon-btn-sm xp-fav" }
                                aria-label=if fav { t!("composer.emoji.unfavorite") } else { t!("composer.emoji.favorite") }
                                aria-pressed=if fav { "true" } else { "false" }
                                data-tooltip=if fav { t!("composer.emoji.unfavorite") } else { t!("composer.emoji.favorite") }
                                on:click=move |_| toggle_favorite(&it)
                            >
                                <XIcon name=XIconName::Star/>
                            </button>
                        }.into_any()
                    }
                }}
            </footer>
        </div>
    }
}
