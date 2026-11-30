//! Forum channels: post list (title, tags, first-message preview, replies,
//! last activity) with sorting, tag filters and search, and the new-post
//! dialog. Posts open in the thread panel.

use super::{CI, CIcon, CModal, HeaderTools, Panel, community};
use crate::components::*;
use crate::logic::community_forum::{ForumSort, PostMeta, filter_posts, sort_posts, toggle_tag};
use crate::logic::{dates, format};
use crate::screens::shell::media;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{ChannelKind, ForumTag, Message, ReactionEmoji};
use miackalvin_proto::rest::{CreateMessageRequest, CreateThreadRequest};
use miackalvin_proto::{ChannelId, ForumTagId, Permissions, limits};
use std::collections::HashMap;

fn tag_label(t: &ForumTag) -> String {
    match &t.emoji {
        Some(ReactionEmoji::Unicode { value }) => format!("{value} {}", t.name),
        _ => t.name.clone(),
    }
}

#[component]
pub fn ForumView(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let sort = RwSignal::new(ForumSort::Activity);
    let tags = RwSignal::new(Vec::<ForumTagId>::new());
    let query = RwSignal::new(String::new());
    let show_archived = RwSignal::new(false);
    let loading = RwSignal::new(true);
    let error = RwSignal::new(None::<String>);
    // First messages of posts, fetched lazily.
    let previews = RwSignal::new(HashMap::<ChannelId, Option<Message>>::new());

    Effect::new(move |_| {
        let archived = show_archived.get();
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

    let header = Memo::new(move |_| {
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel)
                .map(|c| (c.name.clone(), c.topic.clone(), c.available_tags.clone()))
        })
    });
    let posts = Memo::new(move |_| {
        ctx.clock.track();
        let archived = show_archived.get();
        let mut v: Vec<PostMeta> = ctx.store(Slices::CHANNELS, |s| {
            s.channels()
                .filter(|c| c.parent_id == Some(channel) && c.kind.is_thread())
                .filter_map(PostMeta::from_channel)
                .filter(|p| p.archived == archived)
                .collect()
        });
        v = tags.with(|t| query.with(|q| filter_posts(&v, t, q)));
        sort_posts(&mut v, sort.get());
        v
    });
    let can_post = move || {
        ctx.store(Slices::CHANNELS | Slices::ROLES, |s| {
            s.can(channel, Permissions::SEND_MESSAGES)
        })
    };
    let sort_options: Vec<(String, String)> = ForumSort::ALL
        .iter()
        .map(|s| {
            let label = match s {
                ForumSort::Activity => t!("cm.forum.sort.activity"),
                ForumSort::Created => t!("cm.forum.sort.created"),
                ForumSort::Replies => t!("cm.forum.sort.replies"),
            };
            (s.id().to_string(), label.to_string())
        })
        .collect();

    view! {
        <section class="chat cm-forum" aria-label=t!("cm.forum.title")>
            <header class="main-header">
                <IconButton icon=IconName::Menu label="Open navigation" class="mobile-only" on_click=move |_| ctx.ui.nav_open.set(true)/>
                {move || header.get().map(|(name, topic, _)| view! {
                    <div class="channel-title"><Icon name=IconName::Forum/><h1>{name}</h1></div>
                    <div class="topic">{topic.unwrap_or_default()}</div>
                })}
                <div class="spacer"></div>
                <HeaderTools channel=channel/>
            </header>
            <div class="cm-forum-toolbar">
                <label class="cm-forum-search">
                    <Icon name=IconName::Search class="icon-sm"/>
                    <input
                        placeholder=t!("cm.forum.search")
                        aria-label=t!("cm.forum.search")
                        prop:value=move || query.get()
                        on:input=move |ev| query.set(event_target_value(&ev))
                    />
                </label>
                <Show when=can_post>
                    <Button icon=IconName::Plus on_click=move |_| cm.open(CModal::CreatePost { forum: channel })>{t!("cm.forum.new_post")}</Button>
                </Show>
            </div>
            <div class="cm-forum-filters">
                <div class="cm-select-inline">
                    <Select
                        value=Signal::derive(move || sort.get().id().to_string())
                        on_change=move |v: String| sort.set(ForumSort::from_id(&v))
                        options=sort_options
                    />
                </div>
                {move || header.get().map(|(_, _, available)| available.into_iter().map(|tag| {
                    let id = tag.id;
                    let label = tag_label(&tag);
                    view! {
                        <button
                            class=move || if tags.with(|t| t.contains(&id)) { "cm-tag active" } else { "cm-tag" }
                            aria-pressed=move || if tags.with(|t| t.contains(&id)) { "true" } else { "false" }
                            on:click=move |_| tags.update(|t| toggle_tag(t, id))
                        ><CIcon name=CI::Tag class="icon-xs"/>{label}</button>
                    }
                }).collect_view())}
                <span class="grow"></span>
                <button
                    class=move || if show_archived.get() { "cm-tag active" } else { "cm-tag" }
                    on:click=move |_| show_archived.update(|v| *v = !*v)
                ><CIcon name=CI::Archive class="icon-xs"/>{t!("cm.forum.archived")}</button>
            </div>
            <div class="cm-forum-list scroll-area">
                {move || error.get().map(|e| view! { <div class="form-error" style="margin:12px">{e}</div> })}
                {move || {
                    let list = posts.get();
                    if list.is_empty() {
                        return if loading.get() {
                            view! { <div class="history-loading"><Spinner/></div> }.into_any()
                        } else {
                            view! { <EmptyState title=t!("cm.forum.empty").to_string() body=t!("cm.forum.empty_body") art=EmptyArt::Chat/> }.into_any()
                        };
                    }
                    let available = header.get_untracked().map(|h| h.2).unwrap_or_default();
                    list.into_iter().map(|p| {
                        let available = available.clone();
                        view! { <PostCard post=p available=available previews=previews/> }
                    }).collect_view().into_any()
                }}
            </div>
        </section>
    }
}

#[component]
fn PostCard(
    post: PostMeta,
    available: Vec<ForumTag>,
    previews: RwSignal<HashMap<ChannelId, Option<Message>>>,
) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let id = post.id;
    // The starter id arrives with THREAD_UPDATE after creation: fetch once known.
    let starter = Memo::new(move |_| {
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(id)
                .and_then(|c| c.thread.as_ref().and_then(|t| t.starter_message_id))
        })
    });
    Effect::new(move |_| {
        let Some(m) = starter.get() else { return };
        if previews.with_untracked(|p| p.contains_key(&id)) {
            return;
        }
        previews.update_untracked(|p| {
            p.insert(id, None);
        });
        if let Some(c) = ctx.client() {
            leptos::task::spawn_local(async move {
                if let Ok(msg) = c.http().message(id, m).await {
                    previews.update(|p| {
                        p.insert(id, Some(msg));
                    });
                }
            });
        }
    });
    let preview = move || previews.with(|p| p.get(&id).cloned().flatten());
    let unread = move || ctx.store(Slices::READ_STATES | Slices::CHANNELS, |s| s.is_unread(id));
    let open = move || cm.panel.get() == Some(Panel::Thread(id));
    let now = crate::platform::local_now();
    let activity = dates::relative(dates::local(post.last_activity), now);
    let tags: Vec<String> = post
        .tags
        .iter()
        .filter_map(|t| available.iter().find(|a| a.id == *t).map(tag_label))
        .collect();
    let replies = post.replies;
    view! {
        <article
            class=move || format!("cm-post{}{}", if unread() { " unread" } else { "" }, if open() { " open" } else { "" })
            role="button"
            tabindex="0"
            on:click=move |_| cm.panel.set(Some(Panel::Thread(id)))
            on:keydown=move |ev: web_sys::KeyboardEvent| if ev.key() == "Enter" { cm.panel.set(Some(Panel::Thread(id))) }
        >
            <div class="cm-post-main">
                <h3 class="cm-post-title">
                    {move || unread().then(|| view! { <span class="cm-dot" aria-label=t!("cm.unread")></span> })}
                    {post.title.clone()}
                    {post.locked.then(|| view! { <Icon name=IconName::Lock class="icon-xs"/> })}
                </h3>
                {(!tags.is_empty()).then(|| view! {
                    <div class="cm-post-tags">{tags.into_iter().map(|t| view! { <span class="cm-tag small">{t}</span> }).collect_view()}</div>
                })}
                {move || preview().map(|m| {
                    let name = ctx.peek(|s| s.display_name(m.guild_id, m.author.id));
                    let avatar = m.author.avatar.as_ref().and_then(|a| media(&a.key));
                    let text = format::ellipsize(&m.content.replace('\n', " "), 180);
                    let image = m.attachments.iter().find(|a| a.content_type.starts_with("image/"))
                        .and_then(|a| media(a.thumbnail_key.as_deref().unwrap_or(&a.key)));
                    view! {
                        <div class="cm-post-preview">
                            <Avatar name=name.clone() src=avatar size=18 hue=format::hue_of(&m.author.id.0)/>
                            <strong>{name}</strong>
                            <span class="muted ellipsis">{text}</span>
                        </div>
                        {image.map(|src| view! { <img class="cm-post-thumb" src=src alt="" loading="lazy"/> })}
                    }
                })}
            </div>
            <div class="cm-post-meta faint">
                <span><Icon name=IconName::Message class="icon-xs"/>{replies}</span>
                <span>{activity}</span>
            </div>
        </article>
    }
}

/// New forum post: title, tags, body.
#[component]
pub fn CreatePostModal(forum: ChannelId, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let title = RwSignal::new(String::new());
    let body = RwSignal::new(String::new());
    let tags = RwSignal::new(Vec::<ForumTagId>::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let manage = ctx.peek(|s| s.can(forum, Permissions::MANAGE_THREADS));
    let available: Vec<ForumTag> = ctx
        .peek(|s| {
            s.channel(forum)
                .filter(|c| c.kind == ChannelKind::Forum)
                .map(|c| c.available_tags.clone())
        })
        .unwrap_or_default()
        .into_iter()
        .filter(|t| manage || !t.moderated)
        .collect();
    let submit = move || {
        let name = title.get_untracked().trim().to_string();
        let content = body.get_untracked().trim().to_string();
        if name.is_empty() || content.is_empty() {
            error.set(Some(t!("cm.forum.required").into()));
            return;
        }
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            let req = CreateThreadRequest {
                name,
                kind: None,
                message: Some(CreateMessageRequest {
                    content,
                    ..Default::default()
                }),
                applied_tags: tags.get_untracked(),
            };
            match c.http().create_thread(forum, &req).await {
                Ok(t) => {
                    c.store().mutate(|s| s.insert_channel(&t));
                    community().joined.update(|j| {
                        j.insert(t.id, true);
                    });
                    on_close.run(());
                    community().panel.set(Some(Panel::Thread(t.id)));
                }
                Err(e) => {
                    busy.set(false);
                    error.set(Some(e.user_message()));
                }
            }
        });
    };
    view! {
        <Modal on_close=on_close sticky=true title=t!("cm.forum.new_post").to_string()>
            <form class="modal-body" on:submit=move |ev| { ev.prevent_default(); submit(); }>
                <Input value=title label=t!("cm.forum.post_title") required=true autofocus=true maxlength=limits::CHANNEL_NAME_MAX/>
                {(!available.is_empty()).then(|| view! {
                    <div class="field">
                        <span class="field-label">{t!("cm.forum.tags")}</span>
                        <div class="cm-tag-row">
                            {available.into_iter().map(|tag| {
                                let id = tag.id;
                                let label = tag_label(&tag);
                                view! {
                                    <button type="button"
                                        class=move || if tags.with(|t| t.contains(&id)) { "cm-tag active" } else { "cm-tag" }
                                        aria-pressed=move || if tags.with(|t| t.contains(&id)) { "true" } else { "false" }
                                        on:click=move |_| tags.update(|t| toggle_tag(t, id))
                                    ><CIcon name=CI::Tag class="icon-xs"/>{label}</button>
                                }
                            }).collect_view()}
                        </div>
                    </div>
                })}
                <TextArea value=body label=t!("cm.forum.body") placeholder=t!("cm.forum.body_placeholder") maxlength=limits::MESSAGE_CONTENT_MAX rows=6 auto_grow=true/>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </form>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy icon=IconName::Forum on_click=move |_| submit()>{t!("cm.forum.post")}</Button>
            </div>
        </Modal>
    }
}
