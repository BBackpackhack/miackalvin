//! Windowed message list.
//!
//! The store keeps a bounded window per channel (newest N, paged); this view
//! renders that window with day dividers, author grouping, the unread
//! divider and pending sends. It loads older history when scrolled near the
//! top (preserving the scroll position), sticks to the bottom while the
//! user is there, offers "jump to present", and marks the channel read
//! while the bottom is visible.

use super::message::{MessageView, Row, RowKind};
use crate::components::*;
use crate::logic::dates;
use crate::logic::grouping::{self, Item, MsgMeta};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::{PendingState, Slices};
use miackalvin_proto::ChannelId;
use miackalvin_proto::models::ChannelKind;
use std::hash::{Hash, Hasher};

const LOAD_THRESHOLD_PX: i32 = 400;
const BOTTOM_SLACK_PX: i32 = 48;

fn fingerprint(m: &miackalvin_proto::models::Message, extra: u64) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    m.content.hash(&mut h);
    m.edited_at.map(|t| t.timestamp_millis()).hash(&mut h);
    m.pinned.hash(&mut h);
    for r in &m.reactions {
        r.emoji.key().hash(&mut h);
        (r.count, r.me, r.burst_count, r.me_burst).hash(&mut h);
    }
    if let Some(p) = &m.poll {
        (p.total_votes, p.finalized).hash(&mut h);
        for a in &p.answers {
            (a.votes, a.me_voted).hash(&mut h);
        }
    }
    m.embeds.len().hash(&mut h);
    m.attachments.len().hash(&mut h);
    // community: re-render when a thread is attached or the message is published
    m.thread_id.hash(&mut h);
    m.flags.bits().hash(&mut h);
    extra.hash(&mut h);
    h.finish()
}

#[derive(Clone, Default, PartialEq)]
struct ListModel {
    rows: Vec<Row>,
    loaded: bool,
    has_more_before: bool,
    attached: bool,
    empty: bool,
}

#[component]
pub fn MessageList(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let scroller = NodeRef::<leptos::html::Div>::new();
    let at_bottom = RwSignal::new(true);
    let loading_older = RwSignal::new(false);
    let restore = StoredValue::new(None::<(i32, i32)>);
    // Freeze the unread marker when the channel is opened.
    let last_read = ctx.peek(|s| s.last_read(channel));

    let model = Memo::new(move |_| {
        ctx.clock.track();
        ctx.store(
            Slices::MESSAGES | Slices::USERS | Slices::MEMBERS | Slices::ROLES,
            |s| {
                let me = s.my_user_id();
                let Some(w) = s.messages(channel) else {
                    return ListModel {
                        rows: vec![],
                        loaded: false,
                        has_more_before: true,
                        attached: true,
                        empty: true,
                    };
                };
                let pending: Vec<_> = w.pending.iter().collect();
                let all: Vec<(&miackalvin_proto::models::Message, Option<&PendingState>)> = w
                    .messages
                    .iter()
                    .map(|m| (m, None))
                    .chain(pending.iter().map(|p| (&p.message, Some(&p.state))))
                    .collect();
                let metas: Vec<MsgMeta> = all
                    .iter()
                    .map(|(m, _)| MsgMeta {
                        id: m.id,
                        author: m.author.id,
                        at: dates::local(m.created_at()),
                        kind: m.kind,
                        is_reply: m.reply_to.is_some(),
                    })
                    .collect();
                let my_roles: Vec<_> = s
                    .channel(channel)
                    .and_then(|c| c.guild_id)
                    .and_then(|g| s.guild(g))
                    .map(|g| g.me.roles.clone())
                    .unwrap_or_default();
                let items = grouping::build(&metas, last_read, me);
                let mut rows = Vec::with_capacity(items.len());
                for it in items {
                    match it {
                        Item::Day(d) => rows.push(Row {
                            key: format!("d{d}"),
                            kind: RowKind::Day(d),
                        }),
                        Item::Unread => rows.push(Row {
                            key: "unread".into(),
                            kind: RowKind::Unread,
                        }),
                        Item::Message { index, head } => {
                            let (m, state) = all[index];
                            let mentioned = me.is_some_and(|u| m.mentions.contains(&u))
                                || m.mention_everyone
                                || m.mention_roles.iter().any(|r| my_roles.contains(r))
                                || m.referenced.as_ref().is_some_and(|r| {
                                    Some(r.author.id) == me && m.mentions.contains(&r.author.id)
                                });
                            // e2ee: re-render when a failure turns into plaintext (and back).
                            let decrypt = match s.decrypted(m.id) {
                                Some(miackalvin_client_core::store::Decrypted::Ok(_)) => 1,
                                Some(_) => 3,
                                None => 0,
                            };
                            let st = match state {
                                None => 0,
                                Some(PendingState::Sending) => 1,
                                Some(PendingState::Failed(_)) => 2,
                            };
                            let fp = fingerprint(m, decrypt + st * 10);
                            rows.push(Row {
                                key: format!("m{}-{}-{fp}", m.id, head as u8),
                                kind: RowKind::Message {
                                    msg: Box::new(m.clone()),
                                    head,
                                    pending: state.cloned(),
                                    mentioned,
                                },
                            });
                        }
                    }
                }
                ListModel {
                    empty: rows.is_empty(),
                    rows,
                    loaded: w.loaded,
                    has_more_before: w.has_more_before,
                    attached: w.is_attached(),
                }
            },
        )
    });

    let scroll_to_bottom = move || {
        if let Some(el) = scroller.get_untracked() {
            el.set_scroll_top(el.scroll_height());
        }
    };

    // After every render: restore position after prepends, or stick to bottom.
    Effect::new(move |_| {
        model.track();
        request_animation_frame(move || {
            let Some(el) = scroller.get_untracked() else {
                return;
            };
            if let Some((prev_height, prev_top)) = restore.get_value() {
                restore.set_value(None);
                el.set_scroll_top(el.scroll_height() - prev_height + prev_top);
            } else if at_bottom.get_untracked() {
                el.set_scroll_top(el.scroll_height());
            }
        });
    });

    // Read while looking at the bottom of an attached window.
    Effect::new(move |_| {
        let m = model.get();
        if at_bottom.get() && m.attached && m.loaded {
            ctx.ack_current();
        }
    });

    // Scroll to (and flash) a highlighted message.
    Effect::new(move |_| {
        model.track();
        if let Some(id) = ctx.ui.highlight.get() {
            request_animation_frame(move || {
                let found = crate::platform::document()
                    .and_then(|d| d.get_element_by_id(&format!("msg-{id}")));
                // community: a thread panel list can sit beside this one; only
                // the list that contains the message reacts.
                let mine = found.as_ref().is_some_and(|el| {
                    scroller
                        .get_untracked()
                        .is_some_and(|s| s.contains(Some(el.as_ref())))
                });
                if let Some(el) = found.as_ref().filter(|_| mine) {
                    let opts = web_sys::ScrollIntoViewOptions::new();
                    opts.set_block(web_sys::ScrollLogicalPosition::Center);
                    el.scroll_into_view_with_scroll_into_view_options(&opts);
                    let _ = el.class_list().add_1("highlight");
                    at_bottom.set(false);
                }
                if mine || found.is_none() {
                    ctx.ui.highlight.set(None);
                }
            });
        }
    });

    let load_older = move || {
        let m = model.get_untracked();
        if loading_older.get_untracked() || !m.has_more_before || !m.loaded {
            return;
        }
        let Some(c) = ctx.client() else { return };
        if let Some(el) = scroller.get_untracked() {
            restore.set_value(Some((el.scroll_height(), el.scroll_top())));
        }
        loading_older.set(true);
        leptos::task::spawn_local(async move {
            if let Err(e) = c.load_older(channel).await {
                restore.set_value(None);
                ctx.toaster.error(t!("chat.load_failed"), e.user_message());
            }
            loading_older.set(false);
        });
    };

    let on_scroll = move |_| {
        let Some(el) = scroller.get_untracked() else {
            return;
        };
        let bottom = el.scroll_height() - el.scroll_top() - el.client_height() <= BOTTOM_SLACK_PX;
        if bottom != at_bottom.get_untracked() {
            at_bottom.set(bottom);
        }
        if el.scroll_top() < LOAD_THRESHOLD_PX {
            load_older();
        }
        // Detached window: load newer when reaching the bottom.
        if bottom
            && !model.get_untracked().attached
            && !loading_older.get_untracked()
            && let Some(c) = ctx.client()
        {
            loading_older.set(true);
            leptos::task::spawn_local(async move {
                let _ = c.load_newer(channel).await;
                loading_older.set(false);
            });
        }
    };

    let jump_present = move |_| {
        let attached = model.get_untracked().attached;
        at_bottom.set(true);
        if attached {
            if let Some(el) = scroller.get_untracked() {
                let opts = web_sys::ScrollToOptions::new();
                opts.set_top(el.scroll_height() as f64);
                opts.set_behavior(web_sys::ScrollBehavior::Smooth);
                el.scroll_to_with_scroll_to_options(&opts);
            }
        } else if let Some(c) = ctx.client() {
            leptos::task::spawn_local(async move {
                let _ = c.load_latest(channel).await;
                scroll_to_bottom();
            });
        }
    };

    let header = move || {
        ctx.store(Slices::CHANNELS | Slices::USERS, |s| {
            s.channel(channel)
                .map(|c| (s.channel_name(channel), c.kind))
        })
    };

    view! {
        <div class="message-scroller" node_ref=scroller on:scroll=on_scroll role="log" aria-live="polite" aria-relevant="additions">
            <div class="message-list">
                {move || {
                    let m = model.get();
                    if !m.loaded && m.empty {
                        return view! { <MessageSkeleton rows=8/> }.into_any();
                    }
                    if m.has_more_before {
                        if loading_older.get() {
                            view! { <div class="history-loading"><Spinner label=t!("chat.loading_older")/></div> }.into_any()
                        } else {
                            view! { <div style="height:48px"></div> }.into_any()
                        }
                    } else {
                        header().map(|(name, kind)| {
                            let private = matches!(kind, ChannelKind::Dm | ChannelKind::GroupDm);
                            view! {
                                <div class="history-start">
                                    <div class="hs-icon"><Icon name=if private { IconName::At } else { IconName::Hash }/></div>
                                    {if private {
                                        view! {
                                            <h2>{name.clone()}</h2>
                                            <p>{t!("chat.dm_welcome", name = name)}</p>
                                        }.into_any()
                                    } else {
                                        view! {
                                            <h2>{t!("chat.welcome", channel = name.clone())}</h2>
                                            <p>{t!("chat.welcome.body", channel = name)}</p>
                                        }.into_any()
                                    }}
                                </div>
                            }
                        }).into_any()
                    }
                }}
                <For each=move || model.get().rows key=|r| r.key.clone() let:row>
                    <MessageView row=row channel=channel/>
                </For>
            </div>
        </div>
        <div style="position:relative">
            <Show when=move || { let m = model.get(); (!at_bottom.get() && !m.empty) || !m.attached }>
                <button class="jump-present" on:click=jump_present>
                    {t!("chat.jump_present")}<Icon name=IconName::ArrowDown class="icon-sm"/>
                </button>
            </Show>
        </div>
    }
}
