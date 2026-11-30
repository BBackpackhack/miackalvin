//! Threads: create dialog, the side panel (its own message list + the shared
//! composer), the threads browser, the indicator under starter messages,
//! sidebar unread dots, and the message menu entries.

use super::{CI, CIcon, CModal, Panel, community, inbox, nav};
use crate::components::*;
use crate::logic::{dates, format};
use crate::screens::chat::{Composer, MessageList};
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::{Slices, Store};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::ids_time::timestamp_of;
use miackalvin_proto::models::{
    Channel, ChannelKind, Message, MessageFlags, MessageKind, ReadState, ReportTarget,
};
use miackalvin_proto::rest::{
    AckRequest, CreateMessageRequest, CreateThreadRequest, MessagesQuery, UpdateChannelRequest,
};
use miackalvin_proto::{ChannelId, MessageId, Permissions, limits};

fn can(ctx: &AppCtx, channel: ChannelId, p: Permissions) -> bool {
    ctx.peek(|s| s.channel_permissions(channel).intersects(p))
}

/// Whether we're (probably) a member of a thread.
fn is_member(ctx: &AppCtx, ch: &Channel) -> bool {
    if let Some(v) = community().joined.with(|j| j.get(&ch.id).copied()) {
        return v;
    }
    ch.thread
        .as_ref()
        .is_some_and(|t| Some(t.owner_id) == ctx.peek(|s| s.my_user_id()))
}

fn set_member(thread: ChannelId, v: bool) {
    community().joined.update(|j| {
        j.insert(thread, v);
    });
}

/// "12 messages · 3 hours ago". The server's count only refreshes on thread
/// updates, so a loaded window can know better.
fn activity_line(s: &Store, ch: &Channel) -> String {
    let loaded = s
        .messages(ch.id)
        .filter(|w| w.loaded)
        .map(|w| w.messages.len() as u32)
        .unwrap_or(0);
    let n = ch
        .thread
        .as_ref()
        .map(|t| t.message_count)
        .unwrap_or(0)
        .max(loaded);
    let last = ch
        .last_message_id
        .map(|m| timestamp_of(m.0))
        .or(ch.thread.as_ref().map(|t| t.created_at));
    let when = last
        .map(|t| dates::relative(dates::local(t), crate::platform::local_now()))
        .unwrap_or_default();
    let count = if n == 1 {
        t!("cm.threads.message_one").to_string()
    } else {
        t!("cm.threads.messages", n = n)
    };
    format!("{count} · {when}")
}

/// Entries appended to the message context / "more" menu.
pub fn message_menu_entries(ctx: AppCtx, msg: &Message, channel: ChannelId) -> Vec<MenuEntry> {
    let cm = community();
    inbox::ensure_bookmarks(ctx);
    let id = msg.id;
    let me = ctx.peek(|s| s.my_user_id());
    let mine = Some(msg.author.id) == me;
    let ch = ctx.peek(|s| s.channel(channel).cloned());
    let kind = ch.as_ref().map(|c| c.kind);
    let in_guild = ch.as_ref().is_some_and(|c| c.guild_id.is_some());
    let e2ee = ch.as_ref().is_some_and(|c| c.e2ee);
    let mut v = vec![MenuEntry::Separator];

    if let Some(t) = msg.thread_id {
        v.push(MenuEntry::item(
            t!("cm.threads.open"),
            IconName::Thread,
            move || nav::open_thread(ctx, t),
        ));
    } else if in_guild
        && !e2ee
        && matches!(kind, Some(ChannelKind::Text | ChannelKind::Announcement))
        && matches!(msg.kind, MessageKind::Default | MessageKind::Reply)
        && can(&ctx, channel, Permissions::CREATE_PUBLIC_THREADS)
    {
        let suggested = format::ellipsize(msg.content.lines().next().unwrap_or_default(), 40);
        v.push(MenuEntry::item(
            t!("cm.threads.create"),
            IconName::Thread,
            move || {
                cm.open(CModal::CreateThread {
                    channel,
                    message: Some(id),
                    suggested: suggested.clone(),
                })
            },
        ));
    }

    if kind == Some(ChannelKind::Announcement)
        && !msg.flags.contains(MessageFlags::CROSSPOSTED)
        && matches!(msg.kind, MessageKind::Default | MessageKind::Reply)
        && ((mine && can(&ctx, channel, Permissions::SEND_MESSAGES))
            || can(&ctx, channel, Permissions::MANAGE_MESSAGES))
    {
        v.push(MenuEntry::item(
            t!("cm.announce.publish"),
            IconName::Megaphone,
            move || super::announce::publish(ctx, channel, id),
        ));
    }

    if inbox::is_bookmarked(id) {
        v.push(MenuEntry::item(
            t!("cm.bookmark.remove"),
            IconName::Trash,
            move || inbox::remove_bookmark(ctx, channel, id),
        ));
    } else {
        let preview = msg.content.clone();
        v.push(MenuEntry::item(
            t!("cm.bookmark.add"),
            IconName::Pin,
            move || {
                cm.open(CModal::Bookmark {
                    channel,
                    message: id,
                    preview: preview.clone(),
                })
            },
        ));
    }

    v.push(MenuEntry::item(
        t!("cm.mark_unread"),
        IconName::Eye,
        move || mark_unread(ctx, channel, id),
    ));
    let m2 = msg.clone();
    v.push(MenuEntry::item(
        t!("cm.copy_link"),
        IconName::Link,
        move || nav::copy_message_link(&ctx, &m2),
    ));
    if !mine {
        let what = format!(
            "{}: {}",
            msg.author.shown_name(),
            format::ellipsize(&msg.content, 80)
        );
        v.push(MenuEntry::danger(
            t!("cm.report.message"),
            IconName::Alert,
            move || {
                cm.open(CModal::Report {
                    target: ReportTarget::Message {
                        channel_id: channel,
                        message_id: id,
                    },
                    what: what.clone(),
                })
            },
        ));
    }
    v
}

/// Move the read marker to just before `message`.
pub fn mark_unread(ctx: AppCtx, channel: ChannelId, message: MessageId) {
    ctx.spawn("Couldn't mark unread", move |c| async move {
        let prev = c.store().read(|s| {
            s.messages(channel).and_then(|w| {
                let i = w.messages.iter().position(|m| m.id == message)?;
                i.checked_sub(1).map(|j| w.messages[j].id)
            })
        });
        let prev = match prev {
            Some(p) => Some(p),
            None => c
                .http()
                .messages(
                    channel,
                    &MessagesQuery {
                        before: Some(message),
                        limit: Some(1),
                        ..Default::default()
                    },
                )
                .await?
                .first()
                .map(|m| m.id),
        };
        let Some(prev) = prev else {
            ctx.toaster.info(t!("cm.mark_unread.first"));
            return Ok(());
        };
        c.http()
            .ack(channel, &AckRequest { message_id: prev })
            .await?;
        c.store().apply(&Event::ReadStateUpdate(ReadState {
            channel_id: channel,
            last_read_message_id: Some(prev),
            mention_count: c.store().read(|s| s.mention_count(channel)),
        }));
        Ok(())
    });
}

/// Under a message: its thread (if any) and the "published" mark.
#[component]
pub fn MessageExtras(msg: Message) -> impl IntoView {
    let published = msg.flags.contains(MessageFlags::CROSSPOSTED);
    let thread = msg.thread_id;
    view! {
        {published.then(|| view! {
            <span class="cm-published"><Icon name=IconName::Megaphone class="icon-xs"/>{t!("cm.announce.published")}</span>
        })}
        {thread.map(|t| view! { <ThreadIndicator thread=t/> })}
    }
}

#[component]
fn ThreadIndicator(thread: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    // Threads aren't in READY: fetch once.
    let known = ctx.peek(|s| s.channel(thread).is_some());
    let fresh = cm
        .fetched
        .try_update_value(|f| f.insert(thread))
        .unwrap_or(false);
    if !known
        && fresh
        && let Some(c) = ctx.client()
    {
        leptos::task::spawn_local(async move {
            let _ = nav::ensure_channel(&c, thread).await;
        });
    }
    let info = move || {
        ctx.clock.track();
        ctx.store(
            Slices::CHANNELS | Slices::READ_STATES | Slices::MESSAGES,
            |s| {
                s.channel(thread)
                    .map(|c| (c.name.clone(), activity_line(s, c), s.is_unread(thread)))
            },
        )
    };
    move || {
        info().map(|(name, line, unread)| {
            view! {
                <button class="cm-thread-chip" on:click=move |_| nav::open_thread(ctx, thread)>
                    <Icon name=IconName::Thread class="icon-sm"/>
                    <span class="cm-thread-name">{name}</span>
                    <span class="faint">{line}</span>
                    {unread.then(|| view! { <span class="cm-dot" aria-label=t!("cm.unread")></span> })}
                    <Icon name=IconName::ChevronRight class="icon-xs"/>
                </button>
            }
        })
    }
}

/// Threads with unread messages (or open) under their parent in the sidebar.
#[component]
pub fn SidebarThreads(parent: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let list = Memo::new(move |_| {
        let open = match cm.panel.get() {
            Some(Panel::Thread(t)) => Some(t),
            _ => None,
        };
        let selected = ctx.ui.channel.get();
        ctx.store(Slices::CHANNELS | Slices::READ_STATES, |s| {
            let mut v: Vec<(ChannelId, String, bool, bool)> = s
                .channels()
                .filter(|c| c.parent_id == Some(parent) && c.kind.is_thread())
                .filter(|c| !c.thread.as_ref().is_some_and(|t| t.archived))
                .filter_map(|c| {
                    let unread = s.is_unread(c.id);
                    let active = open == Some(c.id) || selected == Some(c.id);
                    (unread || active).then(|| (c.id, c.name.clone(), unread, active))
                })
                .collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.0));
            v.truncate(5);
            v
        })
    });
    move || {
        let items = list.get();
        (!items.is_empty()).then(|| {
            view! {
                <ul class="cm-side-threads" role="list">
                    {items.into_iter().map(|(id, name, unread, active)| view! {
                        <li>
                            <button
                                class=format!("channel-item cm-side-thread{}{}", if unread { " unread" } else { "" }, if active { " selected" } else { "" })
                                on:click=move |_| nav::open_thread(ctx, id)
                            >
                                <span class="cm-branch" aria-hidden="true"></span>
                                <span class="name">{name}</span>
                                {unread.then(|| view! { <span class="cm-dot" aria-label=t!("cm.unread")></span> })}
                            </button>
                        </li>
                    }).collect_view()}
                </ul>
            }
        })
    }
}

/// Create a thread from a message or in a channel.
#[component]
pub fn CreateThreadModal(
    channel: ChannelId,
    message: Option<MessageId>,
    suggested: String,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let name = RwSignal::new(if suggested.trim().is_empty() {
        String::new()
    } else {
        suggested
    });
    let first = RwSignal::new(String::new());
    let private = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let private_ok = message.is_none()
        && ctx.peek(|s| s.channel(channel).map(|c| c.kind)) == Some(ChannelKind::Text)
        && can(&ctx, channel, Permissions::CREATE_PRIVATE_THREADS);
    let submit = move || {
        let n = name.get_untracked().trim().to_string();
        if n.is_empty() {
            error.set(Some(t!("cm.threads.name_required").into()));
            return;
        }
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let body = first.get_untracked().trim().to_string();
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            let req = CreateThreadRequest {
                name: n,
                kind: private
                    .get_untracked()
                    .then_some(ChannelKind::PrivateThread),
                message: (!body.is_empty()).then(|| CreateMessageRequest {
                    content: body,
                    ..Default::default()
                }),
                applied_tags: vec![],
            };
            let r = match message {
                Some(m) => c.http().create_thread_from_message(channel, m, &req).await,
                None => c.http().create_thread(channel, &req).await,
            };
            busy.set(false);
            match r {
                Ok(t) => {
                    c.store().mutate(|s| s.insert_channel(&t));
                    set_member(t.id, true);
                    on_close.run(());
                    community().panel.set(Some(Panel::Thread(t.id)));
                }
                Err(e) => error.set(Some(e.user_message())),
            }
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=t!("cm.threads.create").to_string()>
            <form class="modal-body" on:submit=move |ev| { ev.prevent_default(); submit(); }>
                <Input value=name label=t!("cm.threads.name") required=true autofocus=true maxlength=limits::CHANNEL_NAME_MAX error=Signal::derive(move || error.get())/>
                {message.is_none().then(|| view! {
                    <TextArea value=first label=t!("cm.threads.first") placeholder=t!("cm.threads.first_placeholder") maxlength=limits::MESSAGE_CONTENT_MAX rows=3/>
                })}
                {private_ok.then(|| view! {
                    <SwitchRow title=t!("cm.threads.private") description=t!("cm.threads.private_desc") checked=private on_toggle=move |v| private.set(v)/>
                })}
            </form>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=move |_| submit()>{t!("cm.threads.create_submit")}</Button>
            </div>
        </Modal>
    }
}

/// A thread beside the chat: header actions, messages and composer.
#[component]
pub fn ThreadPanel(thread: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let dropped = RwSignal::new_local(Vec::<web_sys::File>::new());
    let exists = Memo::new(move |_| ctx.store(Slices::CHANNELS, |s| s.channel(thread).is_some()));
    let info = Memo::new(move |_| ctx.store(Slices::CHANNELS, |s| s.channel(thread).cloned()));

    // Load (fetching the thread itself if needed).
    if let Some(c) = ctx.client() {
        let toaster = ctx.toaster;
        leptos::task::spawn_local(async move {
            match nav::ensure_channel(&c, thread).await {
                Ok(ch) => {
                    if let Err(e) = c.ensure_loaded(thread).await {
                        toaster.error(t!("chat.load_failed"), e.user_message());
                    }
                    if let Some(g) = ch.guild_id {
                        c.request_unknown_members(g, thread);
                    }
                }
                Err(e) => toaster.error(t!("cm.nav.no_access"), e.user_message()),
            }
        });
    }
    // Read while open.
    let last = Memo::new(move |_| {
        ctx.store(Slices::CHANNELS | Slices::READ_STATES, |s| {
            s.is_unread(thread)
                .then(|| s.channel(thread).and_then(|c| c.last_message_id))
        })
    });
    Effect::new(move |_| {
        if last.get().flatten().is_some()
            && let Some(c) = ctx.client()
        {
            leptos::task::spawn_local(async move {
                let _ = c.ack(thread).await;
            });
        }
    });

    let update = move |req: UpdateChannelRequest| {
        ctx.spawn("Couldn't update thread", move |c| async move {
            let ch = c.http().update_channel(thread, &req).await?;
            c.store().mutate(|s| s.insert_channel(&ch));
            Ok(())
        })
    };
    let join = move |v: bool| {
        ctx.spawn("Couldn't update thread membership", move |c| async move {
            if v {
                c.http().join_thread(thread).await?;
            } else {
                c.http().leave_thread(thread).await?;
            }
            set_member(thread, v);
            ctx.toaster.success(if v {
                t!("cm.threads.joined")
            } else {
                t!("cm.threads.left")
            });
            Ok(())
        })
    };

    view! {
        <aside class="cm-panel cm-thread" aria-label=t!("cm.threads.panel")>
            <Show
                when=move || exists.get()
                fallback=move || view! {
                    <header class="cm-panel-head">
                        <Icon name=IconName::Thread class="icon-sm"/><h3>{t!("cm.threads.panel")}</h3>
                        <IconButton icon=IconName::X label=t!("common.close") small=true on_click=move |_| cm.panel.set(None)/>
                    </header>
                    <div class="history-loading"><Spinner/></div>
                }
            >
                {move || info.get().map(|ch| {
                    let meta = ch.thread.clone();
                    let archived = meta.as_ref().is_some_and(|t| t.archived);
                    let locked = meta.as_ref().is_some_and(|t| t.locked);
                    let private = ch.kind == ChannelKind::PrivateThread;
                    let manage = can(&ctx, thread, Permissions::MANAGE_THREADS);
                    let owner = meta.as_ref().is_some_and(|t| Some(t.owner_id) == ctx.peek(|s| s.my_user_id()));
                    let member = is_member(&ctx, &ch);
                    let starter = meta.as_ref().and_then(|t| t.starter_message_id).zip(ch.parent_id);
                    let forum_post = ch.parent_id.and_then(|p| ctx.peek(|s| s.channel(p).map(|c| c.kind))) == Some(ChannelKind::Forum);
                    view! {
                        <header class="cm-panel-head">
                            <Icon name=IconName::Thread class="icon-sm"/>
                            <h3 class="ellipsis" title=ch.name.clone()>{ch.name.clone()}</h3>
                            {private.then(|| view! { <span class="pill-tag"><Icon name=IconName::Lock class="icon-xs"/>{t!("cm.threads.private_tag")}</span> })}
                            {archived.then(|| view! { <span class="pill-tag"><CIcon name=CI::Archive class="icon-xs"/>{t!("cm.threads.archived")}</span> })}
                            {locked.then(|| view! { <span class="pill-tag"><Icon name=IconName::Lock class="icon-xs"/>{t!("cm.threads.locked")}</span> })}
                            <span class="grow"></span>
                            {if member {
                                view! { <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| join(false)>{t!("cm.threads.leave")}</Button> }.into_any()
                            } else {
                                view! { <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| join(true)>{t!("cm.threads.join")}</Button> }.into_any()
                            }}
                            {(manage || owner).then(|| view! {
                                <IconButton
                                    icon=IconName::Folder
                                    label=if archived { t!("cm.threads.unarchive") } else { t!("cm.threads.archive") }
                                    small=true
                                    on_click=move |_| update(UpdateChannelRequest { archived: Some(!archived), ..Default::default() })
                                />
                            })}
                            {manage.then(|| view! {
                                <IconButton
                                    icon=IconName::Lock
                                    label=if locked { t!("cm.threads.unlock") } else { t!("cm.threads.lock") }
                                    active=locked
                                    small=true
                                    on_click=move |_| update(UpdateChannelRequest { locked: Some(!locked), ..Default::default() })
                                />
                            })}
                            <IconButton icon=IconName::External label=t!("cm.threads.full_view") small=true on_click=move |_| {
                                cm.panel.set(None);
                                ctx.open_channel(thread);
                            }/>
                            <IconButton icon=IconName::X label=t!("common.close") small=true on_click=move |_| cm.panel.set(None)/>
                        </header>
                        {(!forum_post).then(|| starter.map(|(m, p)| view! { <StarterPreview channel=p message=m/> }))}
                    }
                })}
                <div class="cm-thread-body">
                    <MessageList channel=thread/>
                </div>
                <Composer channel=thread dropped=dropped/>
            </Show>
        </aside>
    }
}

#[component]
fn StarterPreview(channel: ChannelId, message: MessageId) -> impl IntoView {
    let ctx = use_app();
    let msg = RwSignal::new(None::<Message>);
    let local = ctx.peek(|s| s.messages(channel).and_then(|w| w.get(message).cloned()));
    match local {
        Some(m) => msg.set(Some(m)),
        None => {
            if let Some(c) = ctx.client() {
                leptos::task::spawn_local(async move {
                    if let Ok(m) = c.http().message(channel, message).await {
                        msg.set(Some(m));
                    }
                });
            }
        }
    }
    move || {
        msg.get().map(|m| {
            view! {
                <button class="cm-starter" on:click=move |_| nav::jump_to_message(ctx, channel, message)>
                    <div class="faint cm-starter-label">{t!("cm.threads.started_from")}</div>
                    <super::search::MessageCard msg=m/>
                </button>
            }
        })
    }
}

/// Active / archived threads of a channel.
#[component]
pub fn ThreadsBrowser(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let tab = RwSignal::new("active");
    let loading = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let archived = tab.get() == "archived";
        let Some(c) = ctx.client() else { return };
        loading.set(true);
        leptos::task::spawn_local(async move {
            match c.http().threads(channel, Some(archived)).await {
                Ok(list) => {
                    c.store().mutate(|s| {
                        let mut ch = miackalvin_client_core::Changes::default();
                        for t in &list {
                            ch.merge(s.insert_channel(t));
                        }
                        ch
                    });
                    error.set(None);
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            loading.set(false);
        });
    });
    let list = move || {
        let archived = tab.get() == "archived";
        ctx.clock.track();
        ctx.store(
            Slices::CHANNELS | Slices::READ_STATES | Slices::MESSAGES,
            |s| {
                let mut v: Vec<(ChannelId, String, String, bool, bool, bool)> = s
                    .channels()
                    .filter(|c| c.parent_id == Some(channel) && c.kind.is_thread())
                    .filter(|c| c.thread.as_ref().is_some_and(|t| t.archived) == archived)
                    .map(|c| {
                        (
                            c.id,
                            c.name.clone(),
                            activity_line(s, c),
                            s.is_unread(c.id),
                            c.thread.as_ref().is_some_and(|t| t.locked),
                            c.kind == ChannelKind::PrivateThread,
                        )
                    })
                    .collect();
                let last = |id: &ChannelId| {
                    s.channel(*id)
                        .and_then(|c| c.last_message_id)
                        .map_or(id.0, |m| m.0)
                };
                v.sort_by_key(|x| std::cmp::Reverse(last(&x.0)));
                v
            },
        )
    };
    let can_create = can(&ctx, channel, Permissions::CREATE_PUBLIC_THREADS);
    let tabs = Signal::derive(move || {
        vec![
            TabItem::new("active", t!("cm.threads.active")),
            TabItem::new("archived", t!("cm.threads.archived")),
        ]
    });
    view! {
        <aside class="cm-panel" aria-label=t!("cm.threads.title")>
            <header class="cm-panel-head">
                <Icon name=IconName::Thread class="icon-sm"/>
                <h3 class="grow">{t!("cm.threads.title")}</h3>
                {can_create.then(|| view! {
                    <Button size=Size::Sm icon=IconName::Plus on_click=move |_| cm.open(CModal::CreateThread { channel, message: None, suggested: String::new() })>
                        {t!("cm.threads.create_short")}
                    </Button>
                })}
                <IconButton icon=IconName::X label=t!("common.close") small=true on_click=move |_| cm.panel.set(None)/>
            </header>
            <div style="padding:0 12px">
                <Tabs tabs=tabs selected=tab on_select=move |id| tab.set(id) flat=true label="Threads"/>
            </div>
            <div class="cm-panel-body">
                {move || error.get().map(|e| view! { <div class="form-error">{e}</div> })}
                {move || {
                    let items = list();
                    if items.is_empty() {
                        return if loading.get() {
                            view! { <div class="history-loading"><Spinner/></div> }.into_any()
                        } else {
                            view! { <EmptyState title=t!("cm.threads.none").to_string() body=t!("cm.threads.none_body") art=EmptyArt::Chat/> }.into_any()
                        };
                    }
                    items.into_iter().map(|(id, name, line, unread, locked, private)| view! {
                        <button class=if unread { "cm-thread-row unread" } else { "cm-thread-row" } on:click=move |_| cm.panel.set(Some(Panel::Thread(id)))>
                            <Icon name=if private { IconName::Lock } else { IconName::Thread } class="icon-sm"/>
                            <div class="grow" style="min-width:0">
                                <div class="ellipsis cm-thread-row-name">{name}</div>
                                <div class="faint cm-thread-row-sub">{line}</div>
                            </div>
                            {locked.then(|| view! { <Icon name=IconName::Lock class="icon-xs"/> })}
                            {unread.then(|| view! { <span class="cm-dot" aria-label=t!("cm.unread")></span> })}
                        </button>
                    }).collect_view().into_any()
                }}
            </div>
        </aside>
    }
}
