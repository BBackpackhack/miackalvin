//! A single row of the message list: dividers, user messages (with
//! replies, attachments, embeds, stickers, polls, reactions, hover
//! actions, inline editing, pending/failed states) and system messages.

use crate::components::*;
use crate::logic::{dates, format};
use crate::render::{is_jumbo, render_markdown};
use crate::screens::shell::media;
use crate::state::{AppCtx, Popout, use_app};
use crate::t;
use chrono::NaiveDate;
use leptos::prelude::*;
use miackalvin_client_core::store::{MessageText, PendingState, Slices};
use miackalvin_proto::models::*;
use miackalvin_proto::{ChannelId, Permissions};

#[derive(Clone, PartialEq)]
pub struct Row {
    pub key: String,
    pub kind: RowKind,
}

#[derive(Clone, PartialEq)]
pub enum RowKind {
    Day(NaiveDate),
    Unread,
    Message {
        msg: Box<Message>,
        head: bool,
        pending: Option<PendingState>,
        mentioned: bool,
    },
}

#[component]
pub fn MessageView(row: Row, channel: ChannelId) -> impl IntoView {
    match row.kind {
        RowKind::Day(d) => {
            let today = crate::platform::local_now().date();
            let label = dates::day_label(d, today);
            view! { <div class="day-divider" role="separator" aria-label=label.clone()>{label.clone()}</div> }.into_any()
        }
        RowKind::Unread => view! {
            <div class="unread-divider" role="separator" aria-label=t!("chat.new_messages")><span>{t!("chat.new_messages")}</span></div>
        }
        .into_any(),
        RowKind::Message {
            msg,
            head,
            pending,
            mentioned,
        } => {
            if crate::logic::grouping::is_system(msg.kind) {
                view! { <SystemMessage msg=*msg/> }.into_any()
            } else {
                view! { <UserMessage msg=*msg head=head pending=pending mentioned=mentioned channel=channel/> }.into_any()
            }
        }
    }
}

/// Reactive: profile and role-colour edits restyle messages already shown.
fn author_style(
    ctx: &AppCtx,
    m: &Message,
) -> impl Fn() -> (String, String) + Clone + 'static + use<> {
    let (guild, author, snapshot) = (m.guild_id, m.author.id, m.author.name_style.clone());
    let ctx = *ctx;
    move || {
        let (role, style) = ctx.store(Slices::USERS | Slices::MEMBERS | Slices::ROLES, |s| {
            (
                guild.and_then(|g| s.member_color(g, author)),
                // The live user, else the author snapshot the message carries.
                s.user(author).map(|u| u.name_style.clone()),
            )
        });
        format::name_style(&style.unwrap_or_else(|| snapshot.clone()), role.as_ref())
    }
}

fn open_popout(ctx: AppCtx, m: &Message, ev: &web_sys::MouseEvent) {
    ctx.ui.popout.set(Some(Popout {
        user: m.author.id,
        guild: m.guild_id,
        x: ev.client_x() as f64 + 12.0,
        y: ev.client_y() as f64 - 40.0,
    }));
}

#[component]
fn SystemMessage(msg: Message) -> impl IntoView {
    let ctx = use_app();
    let name = ctx.peek(|s| s.display_name(msg.guild_id, msg.author.id));
    let (icon, text) = match msg.kind {
        MessageKind::MemberJoin => (IconName::Wave, t!("chat.system.join")),
        MessageKind::ChannelPinned => (IconName::Pin, t!("chat.system.pinned")),
        MessageKind::ThreadCreated => (IconName::Thread, t!("chat.system.thread")),
        MessageKind::CallStarted => (IconName::Phone, t!("chat.system.call")),
        _ => (IconName::Info, ""),
    };
    let today = crate::platform::local_now().date();
    let time = dates::message_time(dates::local(msg.created_at()), today);
    let m2 = msg.clone();
    view! {
        <div class="message system" id=format!("msg-{}", msg.id)>
            <span class="sys-icon"><Icon name=icon class="icon-sm"/></span>
            <div>
                <span class="who" role="button" tabindex="0" on:click=move |ev| open_popout(ctx, &m2, &ev)>{name}</span>
                " "
                {if text.is_empty() { msg.content.clone() } else { text.to_string() }}
                " "
                <span class="message-time">{time}</span>
            </div>
        </div>
    }
}

#[component]
fn UserMessage(
    msg: Message,
    head: bool,
    pending: Option<PendingState>,
    mentioned: bool,
    channel: ChannelId,
) -> impl IntoView {
    let ctx = use_app();
    let id = msg.id;
    let me = ctx.peek(|s| s.my_user_id());
    let mine = Some(msg.author.id) == me;
    let can_manage = ctx.peek(|s| s.can(channel, Permissions::MANAGE_MESSAGES));
    let can_react = ctx.peek(|s| s.can(channel, Permissions::ADD_REACTIONS));
    let is_pending = pending.is_some();
    let failed = matches!(pending, Some(PendingState::Failed(_)));
    let nonce = msg.nonce.clone();
    let today = crate::platform::local_now().date();
    let local = dates::local(msg.created_at());
    let time = dates::message_time(local, today);
    let full_time = dates::full(local);
    let short_time = dates::clock(local);
    let name = ctx.peek(|s| s.display_name(msg.guild_id, msg.author.id));
    let author_css = author_style(&ctx, &msg);
    let avatar_key = msg
        .guild_id
        .and_then(|g| ctx.peek(|s| s.member(g, msg.author.id).and_then(|m| m.avatar.clone())))
        .or_else(|| msg.author.avatar.clone());
    let avatar = avatar_key.as_ref().and_then(|a| media(&a.key));
    let animated = avatar_key
        .as_ref()
        .filter(|a| a.animated)
        .and_then(|a| media(&a.key));
    let editing = move || ctx.ui.editing.get() == Some(id);
    let author_id = msg.author.id;
    let author_snapshot = msg.author.avatar_decoration;
    let author_decoration = move || {
        ctx.store(miackalvin_client_core::store::Slices::USERS, |s| {
            s.user(author_id).map(|u| u.avatar_decoration)
        })
        .unwrap_or(author_snapshot)
    };
    let text = ctx.peek(|s| match s.message_text(&msg) {
        MessageText::Plain(t) => (t.to_string(), false),
        MessageText::Decrypted(b) => (b.content.clone(), false),
        MessageText::Encrypted(p) => (p, true),
    });
    let (content, encrypted) = text;
    // e2ee: file keys live inside the decrypted body; the server's copies are ciphertext.
    let e2ee_files = ctx.peek(|s| match s.message_text(&msg) {
        MessageText::Decrypted(b) => b.attachments.clone(),
        _ => vec![],
    });
    let jumbo = !encrypted && is_jumbo(&content);
    let m_popout = msg.clone();
    let m_popout2 = msg.clone();
    let cls = format!(
        "message{}{}{}{}",
        if head { " head" } else { "" },
        if mentioned { " mentioned" } else { "" },
        if is_pending && !failed {
            " pending"
        } else {
            ""
        },
        if failed { " failed" } else { "" },
    );

    let reply = move |_| {
        ctx.ui.reply.set(Some((channel, id)));
        ctx.ui.focus_composer.update(|n| *n += 1);
    };
    let delete = move || {
        ctx.spawn("Couldn't delete message", move |c| async move {
            c.delete_message(channel, id).await
        })
    };
    let content_copy = content.clone();
    let menu_msg = msg.clone();
    let more_menu = move |ev: web_sys::MouseEvent| {
        ev.prevent_default();
        let text = content_copy.clone();
        let mut entries = vec![
            MenuEntry::item(t!("chat.reply"), IconName::Reply, move || {
                ctx.ui.reply.set(Some((channel, id)));
                ctx.ui.focus_composer.update(|n| *n += 1);
            }),
            MenuEntry::item(t!("chat.copy_text"), IconName::Copy, move || {
                crate::platform::copy_to_clipboard(&text);
                ctx.toaster.success(t!("common.copied"));
            }),
            MenuEntry::item(t!("chat.pin"), IconName::Pin, move || {
                ctx.spawn("Couldn't pin message", move |c| async move {
                    c.http().pin(channel, id).await
                })
            }),
            MenuEntry::item(t!("shell.copy_id"), IconName::Link, move || {
                crate::platform::copy_to_clipboard(&id.to_string());
                ctx.toaster.success(t!("common.copied"));
            }),
        ];
        if mine && !encrypted {
            entries.insert(
                1,
                MenuEntry::item(t!("chat.edit"), IconName::Pencil, move || {
                    ctx.ui.editing.set(Some(id))
                }),
            );
        }
        // community: thread, publish, bookmark, mark unread, copy link, report
        entries.extend(crate::screens::community::message_menu_entries(
            ctx, &menu_msg, channel,
        ));
        if mine || can_manage {
            entries.push(MenuEntry::Separator);
            entries.push(MenuEntry::danger(
                t!("chat.delete"),
                IconName::Trash,
                delete,
            ));
        }
        ctx.ui.context_menu.set(Some(ContextMenuState {
            x: ev.client_x() as f64,
            y: ev.client_y() as f64,
            entries,
        }));
    };
    let more_menu2 = more_menu.clone();
    // composer workstream: "Add reaction" opens the full emoji picker.
    let react_menu = move |ev: web_sys::MouseEvent| {
        crate::screens::pickers::open_reaction_picker(channel, id, &ev);
    };

    view! {
        <article
            class=move || if editing() { format!("{cls} editing") } else { cls.clone() }
            id=format!("msg-{id}")
            // a tap focuses the row, which shows its toolbar (touch has no hover)
            tabindex="-1"
            aria-label=format!("{name}, {time}")
            on:contextmenu=move |ev| { if !is_pending { more_menu2(ev) } }
        >
            <div class="message-gutter">
                {if head {
                    let m = m_popout.clone();
                    view! {
                        <span role="button" tabindex="-1" aria-hidden="true" on:click=move |ev| open_popout(ctx, &m, &ev)>
                            <Avatar name=name.clone() src=avatar.clone() animated_src=animated.clone() size=40 hue=format::hue_of(&msg.author.id.0) decoration=Signal::derive(move || crate::screens::modals::profile::decoration_url(author_decoration()))/>
                        </span>
                    }.into_any()
                } else {
                    view! { <time class="hover-time" title=full_time.clone()>{short_time.clone()}</time> }.into_any()
                }}
            </div>
            <div class="message-body">
                {msg.referenced.clone().map(|r| view! { <ReplyPreview msg=*r/> })}
                {head.then(|| {
                    let m = m_popout2.clone();
                    let bot = msg.author.is_bot() || msg.webhook_id.is_some();
                    view! {
                        <div class="message-header">
                            {
                                let mk = m.clone();
                                view! {
                                    // A span, not a <button>: WebKitGTK renders button text with
                                    // its own font settings, so names looked different from the
                                    // member list. Keyboard-operable like a button.
                                    <span
                                        class={ let a = author_css.clone(); move || format!("message-author {}", a().1) }
                                        style={ let a = author_css.clone(); move || a().0 }
                                        role="button"
                                        tabindex="0"
                                        on:click=move |ev| open_popout(ctx, &m, &ev)
                                        on:keydown=move |ev: web_sys::KeyboardEvent| {
                                            if ev.key() == "Enter" || ev.key() == " " {
                                                ev.prevent_default();
                                                let Some(el) = ev.current_target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()) else { return };
                                                let r = el.get_bounding_client_rect();
                                                ctx.ui.popout.set(Some(Popout { user: mk.author.id, guild: mk.guild_id, x: r.left() + 12.0, y: r.bottom() - 40.0 }));
                                            }
                                        }
                                    >{name.clone()}</span>
                                }
                            }
                            {bot.then(|| view! { <span class="bot-tag">"BOT"</span> })}
                            <time class="message-time" title=full_time.clone()>{time.clone()}</time>
                        </div>
                    }
                })}
                {move || if editing() && !encrypted {
                    // composer workstream: the rich editor (E2EE edits are re-encrypted by the client).
                    view! { <super::composer::MessageEditor channel=channel message=id initial=content.clone()/> }.into_any()
                } else {
                    let c = content.clone();
                    view! {
                        <div class=if jumbo { "message-content jumbo" } else { "message-content" }>
                            {if encrypted {
                                view! { <span class="encrypted">{c}</span> }.into_any()
                            } else if let Some(gif) = crate::screens::pickers::gif_message_view(&c) {
                                // composer workstream: GIF messages render inline.
                                gif
                            } else {
                                render_markdown(&c)
                            }}
                            {msg.edited_at.map(|e| view! {
                                <span class="edited" title=dates::full(dates::local(e))>{t!("chat.edited")}</span>
                            })}
                        </div>
                    }.into_any()
                }}
                {(!msg.attachments.is_empty() && msg.encrypted.is_none()).then(|| view! { <Attachments items=msg.attachments.clone()/> })}
                {(!e2ee_files.is_empty()).then(|| view! { <crate::screens::e2ee::E2eeAttachments items=e2ee_files.clone()/> })}
                // Embeds stay hidden while the author suppresses them.
                {(!msg.flags.contains(MessageFlags::SUPPRESS_EMBEDS)).then(|| msg.embeds.iter().cloned().map(|e| view! { <EmbedView embed=e/> }).collect_view())}
                {msg.stickers.iter().map(|s| {
                    let src = media(&s.key);
                    view! { <img class="sticker" src=src alt=s.name.clone() title=s.name.clone()/> }
                }).collect_view()}
                {msg.poll.clone().map(|p| view! { <PollView poll=p channel=channel message=id/> })}
                {(!msg.reactions.is_empty()).then(|| view! { <Reactions items=msg.reactions.clone() channel=channel message=id can_react=can_react/> })}
                // community: thread indicator under starter messages, "published" mark
                <crate::screens::community::MessageExtras msg=msg.clone()/>
                {pending.clone().map(|p| match p {
                    PendingState::Sending => view! { <div class="pending-actions faint">{t!("chat.sending")}</div> }.into_any(),
                    PendingState::Failed(reason) => {
                        let n1 = nonce.clone().unwrap_or_default();
                        let n2 = n1.clone();
                        view! {
                            <div class="pending-actions">
                                <span style="color:var(--danger)">{t!("chat.failed")} " " {reason}</span>
                                <button class="btn btn-link" on:click=move |_| {
                                    let n = n1.clone();
                                    if let Some(c) = ctx.client() {
                                        leptos::task::spawn_local(async move { let _ = c.retry_message(channel, &n).await; });
                                    }
                                }>{t!("chat.resend")}</button>
                                <button class="btn btn-link" style="color:var(--text-muted)" on:click=move |_| {
                                    if let Some(c) = ctx.client() { c.discard_message(channel, &n2); }
                                }>{t!("chat.discard")}</button>
                            </div>
                        }.into_any()
                    }
                })}
            </div>
            {(!is_pending).then(|| view! {
                <div class="message-toolbar" role="toolbar" aria-label="Message actions">
                    {can_react.then(|| view! { <IconButton icon=IconName::Smile label=t!("chat.react") on_click=react_menu/> })}
                    <IconButton icon=IconName::Reply label=t!("chat.reply") on_click=reply/>
                    {(mine && !encrypted).then(|| view! { <IconButton icon=IconName::Pencil label=t!("chat.edit") on_click=move |_| ctx.ui.editing.set(Some(id))/> })}
                    {(mine || can_manage).then(|| view! { <IconButton icon=IconName::Trash label=t!("chat.delete") danger=true on_click=move |_| delete()/> })}
                    <IconButton icon=IconName::More label=t!("chat.more") on_click=more_menu/>
                </div>
            })}
        </article>
    }
}

fn toggle_reaction(
    ctx: AppCtx,
    channel: ChannelId,
    message: miackalvin_proto::MessageId,
    emoji: ReactionEmoji,
) {
    ctx.spawn("Couldn't react", move |c| async move {
        c.toggle_reaction(channel, message, emoji).await
    });
}

#[component]
fn ReplyPreview(msg: Message) -> impl IntoView {
    let ctx = use_app();
    let name = ctx.peek(|s| s.display_name(msg.guild_id, msg.author.id));
    let avatar = msg.author.avatar.as_ref().and_then(|a| media(&a.key));
    // e2ee: replies to encrypted messages show the locally decrypted text.
    let source = ctx.peek(|s| match s.message_text(&msg) {
        MessageText::Plain(t) => t.to_string(),
        MessageText::Decrypted(b) => b.content.clone(),
        MessageText::Encrypted(_) => "🔒 Encrypted message".to_string(),
    });
    let text = format::ellipsize(&source.replace('\n', " "), 120);
    let target = msg.id;
    let channel = msg.channel_id;
    view! {
        <div class="reply-ref" role="button" tabindex="0" on:click=move |_| {
            ctx.ui.highlight.set(Some(target));
            if let Some(c) = ctx.client() {
                leptos::task::spawn_local(async move { let _ = c.jump_to(channel, target).await; });
            }
        }>
            <Avatar name=name.clone() src=avatar size=16 hue=format::hue_of(&msg.author.id.0)/>
            <span class="reply-author">{name}</span>
            <span class="reply-text">{text}</span>
        </div>
    }
}

#[component]
fn Attachments(items: Vec<Attachment>) -> impl IntoView {
    let ctx = use_app();
    view! {
        <div class="attachments">
            {items.into_iter().map(|a| {
                let url = media(&a.key).unwrap_or_default();
                let ct = a.content_type.to_lowercase();
                if ct.starts_with("image/") {
                    let thumb = a.thumbnail_key.as_ref().and_then(|k| media(k)).unwrap_or_else(|| url.clone());
                    let revealed = RwSignal::new(!a.spoiler);
                    let full = url.clone();
                    let w = a.width.map(|w| w.min(420).to_string());
                    let alt = a.description.clone().unwrap_or_else(|| a.filename.clone());
                    view! {
                        <button
                            class=move || if revealed.get() { "attachment-image" } else { "attachment-image spoiler" }
                            aria-label=alt.clone()
                            on:click=move |_| {
                                if revealed.get_untracked() {
                                    ctx.ui.lightbox.set(Some(full.clone()));
                                } else {
                                    revealed.set(true);
                                }
                            }
                        >
                            <img src=thumb alt=alt.clone() width=w loading="lazy"/>
                            <Show when=move || !revealed.get()><span class="spoiler-label">"SPOILER"</span></Show>
                        </button>
                    }.into_any()
                } else if ct.starts_with("video/") {
                    view! { <video class="attachment-video" src=url controls=true preload="metadata"></video> }.into_any()
                } else if ct.starts_with("audio/") && a.waveform.is_some() {
                    // composer workstream: voice messages get the waveform player.
                    view! { <super::composer::VoiceMessagePlayer attachment=a.clone() url=url/> }.into_any()
                } else if ct.starts_with("audio/") {
                    view! {
                        <div class="attachment-audio">
                            <div class="row"><Icon name=IconName::Volume class="file-icon"/><span class="file-name ellipsis">{a.filename.clone()}</span></div>
                            <audio src=url controls=true preload="metadata"></audio>
                        </div>
                    }.into_any()
                } else {
                    view! {
                        <div class="attachment-file">
                            <Icon name=IconName::File class="icon-lg file-icon"/>
                            <div class="grow" style="min-width:0">
                                <a class="file-name ellipsis" href=url.clone() download=a.filename.clone() rel="noopener">{a.filename.clone()}</a>
                                <div class="file-size">{format::file_size(a.size)}</div>
                            </div>
                            <a class="icon-btn" href=url download=a.filename.clone() aria-label="Download"><Icon name=IconName::Download/></a>
                        </div>
                    }.into_any()
                }
            }).collect_view()}
        </div>
    }
}

#[component]
fn EmbedView(embed: Embed) -> impl IntoView {
    let color = embed.color.map(|c| format!("--embed-color:{}", c.to_css()));
    let link = embed
        .url
        .clone()
        .filter(|u| crate::render::safe_url(u).is_some());
    let image = embed.image.as_ref().and_then(|i| media(&i.key));
    let thumb = embed.thumbnail.as_ref().and_then(|i| media(&i.key));
    let rich = embed.kind == EmbedKind::Rich;
    view! {
        <div class="embed" style=color>
            {embed.site_name.clone().map(|s| view! { <div class="embed-site">{s}</div> })}
            {embed.author.clone().map(|a| view! { <div class="embed-author">{a.name}</div> })}
            {embed.title.clone().map(|t| match link.clone() {
                Some(u) => {
                    let open = u.clone();
                    view! {
                        <a class="embed-title" href=u target="_blank" rel="noopener noreferrer nofollow"
                            on:click=move |ev: web_sys::MouseEvent| {
                                // Desktop: the webview never opens new windows; go through the shell.
                                if crate::platform::is_desktop() {
                                    ev.prevent_default();
                                    crate::platform::open_external(&open);
                                }
                            }
                        >{t}</a>
                    }.into_any()
                }
                None => view! { <div class="embed-title">{t}</div> }.into_any(),
            })}
            // Rich (bot/webhook) embeds carry markdown; unfurled page text is plain.
            {embed.description.clone().map(|d| view! { <div class="embed-desc">{if rich { crate::render::render_markdown(&d) } else { d.into_any() }}</div> })}
            {(!embed.fields.is_empty()).then(|| view! {
                <div class="embed-fields">
                    {embed.fields.iter().map(|f| view! {
                        <div style=if f.inline { "" } else { "grid-column:1/-1" }>
                            <div class="embed-field-name">{f.name.clone()}</div>
                            <div class="embed-field-value">{crate::render::render_markdown(&f.value)}</div>
                        </div>
                    }).collect_view()}
                </div>
            })}
            {image.or(thumb).map(|src| view! { <img src=src alt="" loading="lazy"/> })}
            {embed.footer.clone().map(|f| view! { <div class="embed-footer">{f}</div> })}
        </div>
    }
}

#[component]
fn Reactions(
    items: Vec<ReactionSummary>,
    channel: ChannelId,
    message: miackalvin_proto::MessageId,
    can_react: bool,
) -> impl IntoView {
    let ctx = use_app();
    view! {
        <div class="reactions" role="group" aria-label="Reactions">
            {items.into_iter().map(|r| {
                let emoji = r.emoji.clone();
                let label = match &r.emoji {
                    ReactionEmoji::Unicode { value } => value.clone(),
                    ReactionEmoji::Custom { name, .. } => format!(":{name}:"),
                };
                let glyph = match &r.emoji {
                    ReactionEmoji::Unicode { value } => view! { <span class="emoji">{value.clone()}</span> }.into_any(),
                    ReactionEmoji::Custom { id, name, .. } => {
                        let src = ctx.peek(|s| s.find_emoji(*id).map(|e| e.key.clone())).and_then(|k| media(&k));
                        match src {
                            Some(s) => view! { <img class="custom-emoji" src=s alt=format!(":{name}:")/> }.into_any(),
                            None => view! { <span class="emoji">{format!(":{name}:")}</span> }.into_any(),
                        }
                    }
                };
                let count = r.count + r.burst_count;
                let cls = format!("reaction{}{}", if r.me || r.me_burst { " me" } else { "" }, if r.burst_count > 0 { " burst" } else { "" });
                view! {
                    <button
                        class=cls
                        aria-pressed=if r.me { "true" } else { "false" }
                        aria-label=format!("{label}, {count} reactions")
                        disabled=!can_react && !r.me
                        on:click=move |_| toggle_reaction(ctx, channel, message, emoji.clone())
                    >
                        {glyph}<span>{count}</span>
                    </button>
                }
            }).collect_view()}
        </div>
    }
}

#[component]
fn PollView(poll: Poll, channel: ChannelId, message: miackalvin_proto::MessageId) -> impl IntoView {
    let ctx = use_app();
    let total = poll.total_votes.max(1);
    let ended = poll.finalized
        || poll
            .expires_at
            .is_some_and(|e| e < miackalvin_client_core::platform::now());
    let meta = if ended {
        format!(
            "{} · {}",
            t!("chat.poll.votes", n = poll.total_votes),
            t!("chat.poll.ended")
        )
    } else {
        let ends = poll
            .expires_at
            .map(|e| {
                format!(
                    " · ends {}",
                    dates::message_time(dates::local(e), crate::platform::local_now().date())
                )
            })
            .unwrap_or_default();
        format!("{}{ends}", t!("chat.poll.votes", n = poll.total_votes))
    };
    view! {
        <div class="poll" role="group" aria-label=poll.question.clone()>
            <div class="poll-question">{poll.question.clone()}</div>
            <div class="poll-meta">{meta}{poll.allow_multiselect.then_some(" · select multiple")}</div>
            {poll.answers.iter().map(|a| {
                let pct = (a.votes as f32 / total as f32 * 100.0).round();
                let voted = a.me_voted;
                let aid = a.id;
                view! {
                    <button
                        class=if voted { "poll-answer voted" } else { "poll-answer" }
                        aria-pressed=if voted { "true" } else { "false" }
                        disabled=ended
                        on:click=move |_| {
                            ctx.spawn("Couldn't vote", move |c| async move {
                                if voted { c.http().poll_unvote(channel, message, aid).await } else { c.http().poll_vote(channel, message, aid).await }
                            })
                        }
                    >
                        <span class="bar" style=format!("width:{pct}%")></span>
                        {a.emoji.as_ref().map(|e| match e {
                            ReactionEmoji::Unicode { value } => value.clone(),
                            ReactionEmoji::Custom { name, .. } => format!(":{name}:"),
                        })}
                        <span>{a.text.clone()}</span>
                        {voted.then(|| view! { <Icon name=IconName::CheckCircle class="icon-sm"/> })}
                        <span class="pct">{format!("{pct}%")}</span>
                    </button>
                }
            }).collect_view()}
        </div>
    }
}
