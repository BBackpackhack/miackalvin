//! Quick switcher / command palette (Ctrl/⌘+K): fuzzy search over guilds,
//! channels, DMs and friends.

use crate::components::*;
use crate::logic::fuzzy::{FuzzyMatch, rank};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::models::RelationshipKind;
use miackalvin_proto::{ChannelId, GuildId, UserId};

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Guild(GuildId),
    Channel(ChannelId),
    User(UserId),
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    target: Target,
    label: String,
    context: String,
    icon: IconName,
}

fn entries() -> Vec<Entry> {
    let ctx = use_app();
    ctx.peek(|s| {
        let mut out = Vec::new();
        for c in s.private_channels() {
            out.push(Entry {
                target: Target::Channel(c.id),
                label: s.channel_name(c.id),
                context: "Direct message".into(),
                icon: IconName::At,
            });
        }
        for g in s.guilds() {
            let gid = g.guild.id;
            out.push(Entry {
                target: Target::Guild(gid),
                label: g.guild.name.clone(),
                context: "Server".into(),
                icon: IconName::Server,
            });
            for cid in s.navigable_channels(gid) {
                if let Some(c) = s.channel(cid).filter(|c| c.kind.is_text()) {
                    out.push(Entry {
                        target: Target::Channel(cid),
                        label: c.name.clone(),
                        context: g.guild.name.clone(),
                        icon: crate::screens::shell::channel_icon(c),
                    });
                }
            }
        }
        for r in s
            .relationships()
            .filter(|r| r.kind == RelationshipKind::Friend)
        {
            if s.dm_with(r.user.id).is_none() {
                out.push(Entry {
                    target: Target::User(r.user.id),
                    label: r.user.shown_name().to_string(),
                    context: format!("@{}", r.user.username),
                    icon: IconName::User,
                });
            }
        }
        out
    })
}

fn highlight(label: &str, m: &FuzzyMatch) -> AnyView {
    let chars: Vec<char> = label.chars().collect();
    let mut parts: Vec<AnyView> = Vec::new();
    let mut buf = String::new();
    let mut in_mark = false;
    for (i, c) in chars.iter().enumerate() {
        let hit = m.indices.contains(&i);
        if hit != in_mark && !buf.is_empty() {
            let s = std::mem::take(&mut buf);
            parts.push(if in_mark {
                view! { <mark>{s}</mark> }.into_any()
            } else {
                s.into_any()
            });
        }
        in_mark = hit;
        buf.push(*c);
    }
    if !buf.is_empty() {
        parts.push(if in_mark {
            view! { <mark>{buf}</mark> }.into_any()
        } else {
            buf.into_any()
        });
    }
    parts.into_iter().collect_view().into_any()
}

#[component]
pub fn CommandPalette() -> impl IntoView {
    let ctx = use_app();
    let query = RwSignal::new(String::new());
    let active = RwSignal::new(0usize);
    let all = StoredValue::new(entries());
    let results = Memo::new(move |_| {
        let q = query.get();
        all.with_value(|items| {
            let keyed: Vec<(usize, String)> = items
                .iter()
                .enumerate()
                .map(|(i, e)| (i, e.label.clone()))
                .collect();
            let limit = if q.trim().is_empty() { 12 } else { 30 };
            rank(&q, &keyed, limit)
                .into_iter()
                .map(|(i, m)| (items[i].clone(), m))
                .collect::<Vec<_>>()
        })
    });
    let close = Callback::new(move |_| ctx.ui.palette.set(false));
    let choose = move |e: &Entry| {
        ctx.ui.palette.set(false);
        match e.target {
            Target::Guild(g) => ctx.open_guild(g),
            Target::Channel(c) => ctx.open_channel(c),
            Target::User(u) => ctx.open_dm(u),
        }
    };
    let on_key = move |ev: web_sys::KeyboardEvent| {
        let n = results.with_untracked(|r| r.len());
        match ev.key().as_str() {
            "ArrowDown" if n > 0 => {
                ev.prevent_default();
                active.update(|a| *a = (*a + 1) % n);
            }
            "ArrowUp" if n > 0 => {
                ev.prevent_default();
                active.update(|a| *a = (*a + n - 1) % n);
            }
            "Enter" => {
                ev.prevent_default();
                if let Some((e, _)) =
                    results.with_untracked(|r| r.get(active.get_untracked()).cloned())
                {
                    choose(&e);
                }
            }
            _ => {}
        }
    };
    view! {
        <Modal on_close=close size=ModalSize::Md hide_close=true class="palette">
            <div class="palette-input">
                <Icon name=IconName::Search/>
                <input
                    aria-label=t!("palette.placeholder")
                    placeholder=t!("palette.placeholder")
                    role="combobox"
                    aria-expanded="true"
                    aria-controls="palette-results"
                    prop:value=move || query.get()
                    on:input=move |ev| { query.set(event_target_value(&ev)); active.set(0); }
                    on:keydown=on_key
                />
                <Keys keys=&["Esc"]/>
            </div>
            <div class="palette-results" id="palette-results" role="listbox">
                {move || {
                    let r = results.get();
                    if r.is_empty() {
                        return view! { <EmptyState title=t!("palette.empty").to_string() art=EmptyArt::Search/> }.into_any();
                    }
                    let a = active.get();
                    r.into_iter().enumerate().map(|(i, (e, m))| {
                        let e2 = e.clone();
                        view! {
                            <button
                                class=if i == a { "palette-item active" } else { "palette-item" }
                                role="option"
                                aria-selected=if i == a { "true" } else { "false" }
                                on:mouseenter=move |_| active.set(i)
                                on:click=move |_| choose(&e2)
                            >
                                <Icon name=e.icon class="icon-sm"/>
                                <span class="ellipsis">{highlight(&e.label, &m)}</span>
                                <span class="ctx">{e.context.clone()}</span>
                            </button>
                        }
                    }).collect_view().into_any()
                }}
            </div>
            <div class="palette-footer">{t!("palette.hint")}</div>
        </Modal>
    }
}
