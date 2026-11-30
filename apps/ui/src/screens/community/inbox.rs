//! Inbox popover (mentions, unreads, bookmarks) and the bookmark dialog.

use super::search::MessageCard;
use super::{community, nav};
use crate::components::*;
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{Bookmark, ChannelKind, Message};
use miackalvin_proto::rest::BookmarkRequest;
use miackalvin_proto::{ChannelId, MessageId, limits};
use std::collections::HashMap;

const WIDTH: f64 = 460.0;
const MENTIONS_PAGE: u32 = 25;

/// Fetch the bookmark ids once (for the message menu's add/remove label).
pub fn ensure_bookmarks(ctx: AppCtx) {
    let cm = community();
    if cm.bookmarks.get_untracked().is_some() {
        return;
    }
    cm.bookmarks.set(Some(HashMap::new()));
    if let Some(c) = ctx.client() {
        leptos::task::spawn_local(async move {
            if let Ok(list) = c.http().bookmarks().await {
                cm.bookmarks.set(Some(
                    list.into_iter().map(|b| (b.message.id, b.note)).collect(),
                ));
            }
        });
    }
}

pub fn is_bookmarked(id: MessageId) -> bool {
    community()
        .bookmarks
        .with_untracked(|b| b.as_ref().is_some_and(|b| b.contains_key(&id)))
}

pub fn remove_bookmark(ctx: AppCtx, channel: ChannelId, message: MessageId) {
    ctx.spawn("Couldn't remove bookmark", move |c| async move {
        c.http().remove_bookmark(channel, message).await?;
        community().bookmarks.update(|b| {
            if let Some(b) = b {
                b.remove(&message);
            }
        });
        ctx.toaster.success(t!("cm.bookmark.removed"));
        Ok(())
    });
}

/// "#channel · Guild" label for a message.
fn location(ctx: &AppCtx, m: &Message) -> String {
    ctx.peek(|s| {
        let ch = s.channel_name(m.channel_id);
        let private = s.channel(m.channel_id).is_some_and(|c| c.kind.is_private());
        let guild = m
            .guild_id
            .and_then(|g| s.guild(g).map(|g| g.guild.name.clone()));
        match (private, guild) {
            (true, _) => format!("@{ch}"),
            (false, Some(g)) => format!("#{ch} · {g}"),
            (false, None) => format!("#{ch}"),
        }
    })
}

#[component]
pub fn InboxPopover(x: f64, y: f64) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let close = Callback::new(move |_| cm.inbox.set(None));
    let unread_count = move || {
        ctx.store(Slices::READ_STATES | Slices::CHANNELS, |s| {
            s.channels()
                .filter(|c| c.kind.is_text() && s.is_unread(c.id) && s.can_view(c.id))
                .count() as u32
        })
    };
    let tabs = Signal::derive(move || {
        vec![
            TabItem::new("mentions", t!("cm.inbox.mentions")),
            TabItem::new("unreads", t!("cm.inbox.unreads")).badge(unread_count()),
            TabItem::new("bookmarks", t!("cm.inbox.bookmarks")),
        ]
    });
    view! {
        <Popover x=x - WIDTH y=y width=WIDTH height_hint=560.0 on_close=close class="cm-inbox">
            <header class="cm-inbox-head">
                <Icon name=IconName::Inbox class="icon-sm"/>
                <h3 class="grow">{t!("cm.inbox.title")}</h3>
                <Button size=Size::Sm variant=Variant::Ghost icon=IconName::Check on_click=move |_| mark_all_read(ctx)>{t!("cm.inbox.mark_all")}</Button>
            </header>
            <Tabs tabs=tabs selected=cm.inbox_tab on_select=move |id| cm.inbox_tab.set(id) flat=true label="Inbox"/>
            <div class="cm-inbox-body">
                {move || match cm.inbox_tab.get() {
                    "unreads" => view! { <Unreads/> }.into_any(),
                    "bookmarks" => view! { <Bookmarks/> }.into_any(),
                    _ => view! { <Mentions/> }.into_any(),
                }}
            </div>
        </Popover>
    }
}

/// Ack every unread channel.
pub fn mark_all_read(ctx: AppCtx) {
    let unread: Vec<ChannelId> = ctx.peek(|s| {
        s.channels()
            .filter(|c| c.kind.is_text() && (s.is_unread(c.id) || s.mention_count(c.id) > 0))
            .map(|c| c.id)
            .collect()
    });
    if unread.is_empty() {
        return;
    }
    if let Some(c) = ctx.client() {
        leptos::task::spawn_local(async move {
            for ch in unread {
                let _ = c.ack(ch).await;
            }
            ctx.toaster.success(t!("cm.inbox.all_read"));
        });
    }
}

#[component]
fn Mentions() -> impl IntoView {
    let ctx = use_app();
    let items = RwSignal::new(Vec::<Message>::new());
    let loading = RwSignal::new(true);
    let more = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let load = move |before: Option<MessageId>| {
        let Some(c) = ctx.client() else { return };
        loading.set(true);
        leptos::task::spawn_local(async move {
            match c.http().mentions(before, Some(MENTIONS_PAGE)).await {
                Ok(page) => {
                    more.set(page.len() as u32 >= MENTIONS_PAGE);
                    items.update(|v| v.extend(page));
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            loading.set(false);
        });
    };
    load(None);
    view! {
        {move || error.get().map(|e| view! { <div class="form-error">{e}</div> })}
        {move || {
            let list = items.get();
            if list.is_empty() && !loading.get() {
                return view! { <EmptyState title=t!("cm.inbox.no_mentions").to_string() body=t!("cm.inbox.no_mentions_body") art=EmptyArt::Chat/> }.into_any();
            }
            list.into_iter().map(|m| {
                let (c, id) = (m.channel_id, m.id);
                let here = location(&ctx, &m);
                view! {
                    <div class="cm-result" role="button" tabindex="0" on:click=move |_| {
                        community().inbox.set(None);
                        nav::jump_to_message(ctx, c, id);
                    }>
                        <MessageCard msg=m context=here>
                            <span class="cm-jump">{t!("cm.jump")}</span>
                        </MessageCard>
                    </div>
                }
            }).collect_view().into_any()
        }}
        {move || loading.get().then(|| view! { <div class="history-loading"><Spinner/></div> })}
        <Show when=move || more.get() && !loading.get()>
            <div class="cm-more">
                <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| load(items.with_untracked(|v| v.last().map(|m| m.id)))>{t!("cm.load_more")}</Button>
            </div>
        </Show>
    }
}

#[component]
fn Unreads() -> impl IntoView {
    let ctx = use_app();
    let groups = move || {
        ctx.store(
            Slices::READ_STATES | Slices::CHANNELS | Slices::GUILDS | Slices::ROLES | Slices::USERS,
            |s| {
                let mut v: Vec<(String, ChannelId, String, bool, u32)> = s
                    .channels()
                    .filter(|c| c.kind.is_text() && s.is_unread(c.id) && s.can_view(c.id))
                    .map(|c| {
                        let group = c
                            .guild_id
                            .and_then(|g| s.guild(g).map(|g| g.guild.name.clone()))
                            .unwrap_or_else(|| t!("shell.direct_messages").to_string());
                        (
                            group,
                            c.id,
                            s.channel_name(c.id),
                            matches!(c.kind, ChannelKind::Dm | ChannelKind::GroupDm),
                            s.mention_count(c.id),
                        )
                    })
                    .collect();
                v.sort_by(|a, b| {
                    a.0.to_lowercase()
                        .cmp(&b.0.to_lowercase())
                        .then(a.2.cmp(&b.2))
                });
                v
            },
        )
    };
    move || {
        let list = groups();
        if list.is_empty() {
            return view! { <EmptyState title=t!("cm.inbox.caught_up").to_string() body=t!("cm.inbox.caught_up_body") art=EmptyArt::Friends/> }.into_any();
        }
        let mut last = String::new();
        list.into_iter()
            .map(|(group, id, name, private, mentions)| {
                let header = (group != last).then(|| {
                    last = group.clone();
                    view! { <h4 class="cm-inbox-group">{group}</h4> }
                });
                view! {
                    {header}
                    <div class="cm-unread-row">
                        <button class="cm-unread-open grow" on:click=move |_| {
                            community().inbox.set(None);
                            nav::open_any_channel(ctx, id);
                        }>
                            <Icon name=if private { IconName::At } else { IconName::Hash } class="icon-sm"/>
                            <span class="ellipsis">{name}</span>
                            <Badge count=mentions/>
                        </button>
                        <IconButton icon=IconName::Check label=t!("shell.mark_read") small=true on_click=move |_| {
                            if let Some(c) = ctx.client() {
                                leptos::task::spawn_local(async move { let _ = c.ack(id).await; });
                            }
                        }/>
                    </div>
                }
            })
            .collect_view()
            .into_any()
    }
}

#[component]
fn Bookmarks() -> impl IntoView {
    let ctx = use_app();
    let list = RwSignal::new(None::<Result<Vec<Bookmark>, String>>);
    if let Some(c) = ctx.client() {
        leptos::task::spawn_local(async move {
            let r = c.http().bookmarks().await;
            if let Ok(items) = &r {
                community().bookmarks.set(Some(
                    items
                        .iter()
                        .map(|b| (b.message.id, b.note.clone()))
                        .collect(),
                ));
            }
            list.set(Some(r.map_err(|e| e.user_message())));
        });
    }
    let remove = move |c: ChannelId, m: MessageId| {
        remove_bookmark(ctx, c, m);
        list.update(|l| {
            if let Some(Ok(v)) = l {
                v.retain(|b| b.message.id != m);
            }
        });
    };
    move || {
        match list.get() {
        None => view! { <div class="history-loading"><Spinner/></div> }.into_any(),
        Some(Err(e)) => view! { <div class="form-error">{e}</div> }.into_any(),
        Some(Ok(v)) if v.is_empty() => view! {
            <EmptyState title=t!("cm.inbox.no_bookmarks").to_string() body=t!("cm.inbox.no_bookmarks_body") art=EmptyArt::Pins/>
        }.into_any(),
        Some(Ok(v)) => v
            .into_iter()
            .map(|b| {
                let (c, id) = (b.message.channel_id, b.message.id);
                let here = location(&ctx, &b.message);
                let note = b.note.clone().filter(|n| !n.trim().is_empty());
                view! {
                    <div class="cm-bookmark">
                        {note.map(|n| view! { <div class="cm-note"><super::CIcon name=super::CI::Bookmark class="icon-xs"/>{n}</div> })}
                        <MessageCard msg=b.message context=here>
                            <span class="cm-card-actions">
                                <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| {
                                    community().inbox.set(None);
                                    nav::jump_to_message(ctx, c, id);
                                }>{t!("cm.jump")}</Button>
                                <IconButton icon=IconName::Trash label=t!("cm.bookmark.remove") small=true on_click=move |_| remove(c, id)/>
                            </span>
                        </MessageCard>
                    </div>
                }
            })
            .collect_view()
            .into_any(),
    }
    }
}

/// Save a message with an optional note.
#[component]
pub fn BookmarkModal(
    channel: ChannelId,
    message: MessageId,
    preview: String,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let note = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let save = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let n = note.get_untracked().trim().to_string();
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            let note = (!n.is_empty()).then_some(n);
            match c
                .http()
                .add_bookmark(channel, message, &BookmarkRequest { note: note.clone() })
                .await
            {
                Ok(()) => {
                    community().bookmarks.update(|b| {
                        b.get_or_insert_with(HashMap::new).insert(message, note);
                    });
                    ctx.toaster.success(t!("cm.bookmark.saved"));
                    on_close.run(());
                }
                Err(e) => {
                    busy.set(false);
                    ctx.toaster
                        .error(t!("cm.bookmark.failed"), e.user_message());
                }
            }
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=t!("cm.bookmark.title").to_string()>
            <form class="modal-body" on:submit=move |ev| { ev.prevent_default(); save(); }>
                <blockquote class="cm-quote">{crate::logic::format::ellipsize(&preview, 200)}</blockquote>
                <Input value=note label=t!("cm.bookmark.note") placeholder=t!("cm.bookmark.note_placeholder") maxlength=limits::MESSAGE_CONTENT_MAX.min(500) autofocus=true/>
            </form>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=move |_| save()>{t!("cm.bookmark.save")}</Button>
            </div>
        </Modal>
    }
}
