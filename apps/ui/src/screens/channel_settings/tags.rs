//! Forum tag editor (keyed rows, so typing doesn't re-render siblings).

use crate::components::*;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::ForumTagId;
use miackalvin_proto::models::{ForumTag, ReactionEmoji};
use miackalvin_proto::rest::NewForumTag;

/// Max tags per forum (matches the server).
pub const MAX_TAGS: usize = 20;

#[derive(Clone, Copy)]
pub struct TagRow {
    key: u64,
    id: Option<ForumTagId>,
    name: RwSignal<String>,
    emoji: RwSignal<String>,
    moderated: RwSignal<bool>,
}

fn next_key() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static K: AtomicU64 = AtomicU64::new(1);
    K.fetch_add(1, Ordering::Relaxed)
}

pub fn tags_from(tags: &[ForumTag]) -> Vec<TagRow> {
    tags.iter()
        .map(|t| TagRow {
            key: next_key(),
            id: Some(t.id),
            name: RwSignal::new(t.name.clone()),
            emoji: RwSignal::new(match &t.emoji {
                Some(ReactionEmoji::Unicode { value }) => value.clone(),
                _ => String::new(),
            }),
            moderated: RwSignal::new(t.moderated),
        })
        .collect()
}

pub fn tags_to_new(rows: &[TagRow]) -> Vec<NewForumTag> {
    rows.iter()
        .filter(|r| !r.name.get_untracked().trim().is_empty())
        .map(|r| {
            let e = r.emoji.get_untracked();
            NewForumTag {
                id: r.id,
                name: r.name.get_untracked().trim().to_string(),
                emoji: (!e.trim().is_empty()).then(|| ReactionEmoji::Unicode {
                    value: e.trim().to_string(),
                }),
                moderated: r.moderated.get_untracked(),
            }
        })
        .collect()
}

/// Tracked snapshot (for dirty checks).
pub fn tags_value(rows: &[TagRow]) -> Vec<(String, String, bool)> {
    rows.iter()
        .map(|r| (r.name.get(), r.emoji.get(), r.moderated.get()))
        .collect()
}

#[component]
pub fn TagEditor(tags: RwSignal<Vec<TagRow>>) -> impl IntoView {
    let add = move |_| {
        tags.update(|v| {
            if v.len() < MAX_TAGS {
                v.push(TagRow {
                    key: next_key(),
                    id: None,
                    name: RwSignal::new(String::new()),
                    emoji: RwSignal::new(String::new()),
                    moderated: RwSignal::new(false),
                })
            }
        })
    };
    view! {
        <div class="field">
            <div class="row"><span class="field-label grow">{t!("cs.tags")}</span>
                <Button size=Size::Sm variant=Variant::Ghost icon=IconName::Plus
                    disabled=Signal::derive(move || tags.with(|v| v.len() >= MAX_TAGS)) on_click=add>{t!("cs.tag_add")}</Button>
            </div>
            <p class="field-hint">{t!("cs.tags.body")}</p>
            <For each=move || tags.get() key=|r| r.key let:r>
                <div class="row tag-row">
                    <input class="input emoji-input" placeholder="🏷" aria-label=t!("gs.sound_emoji") maxlength="8" prop:value=move || r.emoji.get() on:input=move |ev| r.emoji.set(event_target_value(&ev))/>
                    <input class="input grow" placeholder=t!("cs.tag_name") aria-label=t!("cs.tag_name") maxlength="20" prop:value=move || r.name.get() on:input=move |ev| r.name.set(event_target_value(&ev))/>
                    <Checkbox label=t!("cs.tag_moderated").to_string() checked=Signal::derive(move || r.moderated.get()) on_toggle=move |v| r.moderated.set(v)/>
                    <IconButton icon=IconName::X label=t!("admin.remove") small=true on_click=move |_| tags.update(|v| v.retain(|x| x.key != r.key))/>
                </div>
            </For>
        </div>
    }
}
