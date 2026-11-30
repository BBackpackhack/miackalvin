//! Message composer: auto-growing textarea, Enter to send / Shift+Enter for
//! a newline, reply bar, attachment uploads with progress, ↑ to edit the
//! last message, mention/channel/emoji autocomplete, character counter and
//! a disabled state when sending isn't allowed.

use crate::components::*;
use crate::logic::format::{file_size, hue_of};
use crate::logic::fuzzy::rank;
use crate::logic::mentions::{
    Trigger, TriggerKind, active_trigger, apply_completion, byte_to_utf16, utf16_to_byte,
};
use crate::screens::shell::media;
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::e2ee::E2eeStatus;
use miackalvin_client_core::store::Slices;
use miackalvin_client_core::{Draft, UploadData, UploadFile};
use miackalvin_proto::models::ChannelKind;
use miackalvin_proto::rest::{AttachmentRef, UploadKind};
use miackalvin_proto::{ChannelId, limits};
use wasm_bindgen::JsCast;

#[derive(Clone, Debug, PartialEq)]
enum UploadState {
    Uploading,
    Done(AttachmentRef),
    Failed(String),
}

#[derive(Clone)]
struct Upload {
    id: u64,
    name: String,
    size: u64,
    preview: Option<String>,
    progress: RwSignal<f32>,
    state: RwSignal<UploadState>,
}

#[derive(Clone, Debug, PartialEq)]
struct Suggestion {
    label: String,
    sub: String,
    insert: String,
    avatar: Option<(String, Option<String>, u16)>,
    glyph: Option<String>,
}

const BUILTIN_EMOJI: &[(&str, &str)] = &[
    ("smile", "😄"),
    ("grin", "😁"),
    ("joy", "😂"),
    ("wink", "😉"),
    ("heart", "❤️"),
    ("thumbsup", "👍"),
    ("thumbsdown", "👎"),
    ("clap", "👏"),
    ("tada", "🎉"),
    ("fire", "🔥"),
    ("rocket", "🚀"),
    ("crab", "🦀"),
    ("eyes", "👀"),
    ("thinking", "🤔"),
    ("sob", "😭"),
    ("wave", "👋"),
    ("ok_hand", "👌"),
    ("pray", "🙏"),
    ("sparkles", "✨"),
    ("star", "⭐"),
    ("100", "💯"),
    ("check", "✅"),
    ("x", "❌"),
    ("warning", "⚠️"),
    ("coffee", "☕"),
    ("pizza", "🍕"),
    ("party", "🥳"),
    ("cool", "😎"),
    ("skull", "💀"),
    ("muscle", "💪"),
];

fn upload_data(file: &web_sys::File) -> UploadData {
    #[cfg(target_arch = "wasm32")]
    {
        UploadData::Blob(file.clone().into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = file;
        UploadData::Bytes(vec![])
    }
}

fn start_upload(ctx: AppCtx, uploads: RwSignal<Vec<Upload>>, file: web_sys::File) {
    let Some(client) = ctx.client() else { return };
    let max = ctx
        .peek(|s| s.instance().map(|i| i.max_upload_bytes))
        .unwrap_or(limits::DEFAULT_MAX_UPLOAD_BYTES);
    let size = file.size() as u64;
    if size > max {
        ctx.toaster.error(
            t!(
                "chat.upload_failed",
                error = format!("file is larger than {}", file_size(max))
            ),
            file.name(),
        );
        return;
    }
    if uploads.with_untracked(|u| u.len()) >= limits::MAX_ATTACHMENTS_PER_MESSAGE {
        return;
    }
    let id = (js_sys::Math::random() * 1e12) as u64;
    let name = file.name();
    let content_type = {
        let t = file.type_();
        if t.is_empty() {
            "application/octet-stream".to_string()
        } else {
            t
        }
    };
    let preview = content_type
        .starts_with("image/")
        .then(|| crate::platform::object_url(file.unchecked_ref()))
        .flatten();
    let progress = RwSignal::new(0.0f32);
    let state = RwSignal::new(UploadState::Uploading);
    uploads.update(|u| {
        u.push(Upload {
            id,
            name: name.clone(),
            size,
            preview,
            progress,
            state,
        })
    });
    let data = upload_data(&file);
    leptos::task::spawn_local(async move {
        let cb: miackalvin_client_core::http::ProgressFn = Box::new(move |sent, total| {
            if total > 0 {
                progress.set(sent as f32 / total as f32);
            }
        });
        let file = UploadFile {
            filename: name.clone(),
            content_type,
            data,
        };
        // e2ee: `Client::upload_attachment` encrypts files for E2EE channels
        // client-side (the key travels inside the encrypted message).
        let r = match ctx.ui.channel.get_untracked() {
            Some(ch) => client.upload_attachment(ch, file, Some(cb)).await,
            None => client
                .http()
                .upload_with_progress(UploadKind::Attachment, file, Some(cb))
                .await
                .map(|resp| AttachmentRef {
                    upload_id: resp.upload_id,
                    filename: Some(name.clone()),
                    spoiler: false,
                    description: None,
                    waveform: None,
                }),
        };
        match r {
            Ok(att) => state.set(UploadState::Done(att)),
            Err(e) => {
                state.set(UploadState::Failed(e.user_message()));
                ctx.toaster
                    .error(t!("chat.upload_failed", error = e.user_message()), name);
            }
        }
    });
}

#[component]
pub fn Composer(
    channel: ChannelId,
    dropped: RwSignal<Vec<web_sys::File>, LocalStorage>,
) -> impl IntoView {
    let ctx = use_app();
    let text = RwSignal::new(String::new());
    let uploads = RwSignal::new(Vec::<Upload>::new());
    let caret = RwSignal::new(0usize);
    let ac_index = RwSignal::new(0usize);
    let ac_dismissed = RwSignal::new(false);
    let area = NodeRef::<leptos::html::Textarea>::new();
    let file_input = NodeRef::<leptos::html::Input>::new();

    let info = move || {
        ctx.store(
            Slices::CHANNELS | Slices::ROLES | Slices::GUILDS | Slices::USERS,
            |s| {
                s.channel(channel).map(|c| {
                    let target = match c.kind {
                        ChannelKind::Dm | ChannelKind::GroupDm => {
                            format!("@{}", s.channel_name(channel))
                        }
                        _ => format!("#{}", c.name),
                    };
                    (
                        target,
                        s.can_send(channel),
                        c.e2ee,
                        s.can(channel, miackalvin_proto::Permissions::ATTACH_FILES),
                        c.guild_id,
                    )
                })
            },
        )
    };
    // e2ee: read through the store so the composer unlocks once setup finishes.
    let e2ee_ok = move || ctx.store(Slices::E2EE, |s| s.e2ee().status == E2eeStatus::Ready);
    let blocked = move || {
        info()
            .map(|(_, can, e2ee, _, _)| {
                if !can {
                    Some(t!("chat.no_permission"))
                } else if e2ee && !e2ee_ok() {
                    Some(t!("chat.e2ee_unavailable"))
                } else {
                    None
                }
            })
            .unwrap_or(Some(t!("chat.no_permission")))
    };

    // Focus requests (channel switch, reply).
    Effect::new(move |_| {
        ctx.ui.focus_composer.track();
        if let Some(el) = area.get() {
            let _ = el.focus();
        }
    });

    // Files dropped on the chat view.
    Effect::new(move |_| {
        let files = dropped.get();
        if files.is_empty() {
            return;
        }
        for f in files {
            start_upload(ctx, uploads, f);
        }
        dropped.set(vec![]);
    });

    let grow = move || {
        if let Some(el) = area.get_untracked() {
            let style = web_sys::HtmlElement::style(&el);
            let _ = style.set_property("height", "auto");
            let _ = style.set_property("height", &format!("{}px", el.scroll_height()));
        }
    };

    let trigger = move || -> Option<Trigger> {
        if ac_dismissed.get() {
            return None;
        }
        let t = text.get();
        active_trigger(&t, caret.get())
    };

    let suggestions = move || -> Vec<Suggestion> {
        let Some(tr) = trigger() else { return vec![] };
        let guild = info().and_then(|i| i.4);
        match tr.kind {
            TriggerKind::User => {
                ctx.store(Slices::MEMBERS | Slices::USERS | Slices::CHANNELS, |s| {
                    let mut people: Vec<(
                        miackalvin_proto::UserId,
                        String,
                        String,
                        Option<String>,
                    )> = Vec::new();
                    if let Some(g) = guild.and_then(|g| s.guild(g)) {
                        for m in g.members.values() {
                            people.push((
                                m.user.id,
                                m.shown_name().to_string(),
                                m.user.username.clone(),
                                m.user.avatar.as_ref().map(|a| a.key.clone()),
                            ));
                        }
                    } else if let Some(c) = s.channel(channel) {
                        for u in &c.recipients {
                            people.push((
                                u.id,
                                u.shown_name().to_string(),
                                u.username.clone(),
                                u.avatar.as_ref().map(|a| a.key.clone()),
                            ));
                        }
                    }
                    let items: Vec<(usize, String)> = people
                        .iter()
                        .enumerate()
                        .map(|(i, p)| (i, format!("{} {}", p.1, p.2)))
                        .collect();
                    let mut out: Vec<Suggestion> = rank(&tr.query, &items, 8)
                        .into_iter()
                        .map(|(i, _)| {
                            let (id, name, user, avatar) = people[i].clone();
                            Suggestion {
                                label: name.clone(),
                                sub: format!("@{user}"),
                                insert: format!("<@{id}>"),
                                avatar: Some((name, avatar, hue_of(&id.0))),
                                glyph: None,
                            }
                        })
                        .collect();
                    if guild.is_some() {
                        for (word, sub) in [
                            ("everyone", "Notify everyone in this channel"),
                            ("here", "Notify everyone online"),
                        ] {
                            if word.starts_with(&tr.query.to_lowercase()) {
                                out.push(Suggestion {
                                    label: format!("@{word}"),
                                    sub: sub.into(),
                                    insert: format!("@{word}"),
                                    avatar: None,
                                    glyph: Some("@".into()),
                                });
                            }
                        }
                    }
                    out
                })
            }
            TriggerKind::Channel => ctx.store(Slices::CHANNELS, |s| {
                let Some(g) = guild else { return vec![] };
                let chans: Vec<(miackalvin_proto::ChannelId, String)> = s
                    .navigable_channels(g)
                    .into_iter()
                    .filter_map(|c| {
                        s.channel(c)
                            .filter(|c| c.kind.is_text())
                            .map(|c| (c.id, c.name.clone()))
                    })
                    .collect();
                rank(&tr.query, &chans, 8)
                    .into_iter()
                    .map(|(id, _)| {
                        let name = chans
                            .iter()
                            .find(|(i, _)| *i == id)
                            .map(|(_, n)| n.clone())
                            .unwrap_or_default();
                        Suggestion {
                            label: name,
                            sub: String::new(),
                            insert: format!("<#{id}>"),
                            avatar: None,
                            glyph: Some("#".into()),
                        }
                    })
                    .collect()
            }),
            TriggerKind::Emoji => {
                let mut out: Vec<Suggestion> = ctx.store(Slices::EXPRESSIONS, |s| {
                    let custom: Vec<(usize, String)> = s
                        .usable_emojis()
                        .iter()
                        .enumerate()
                        .map(|(i, e)| (i, e.name.clone()))
                        .collect();
                    let list = s.usable_emojis();
                    rank(&tr.query, &custom, 6)
                        .into_iter()
                        .map(|(i, _)| {
                            let e = list[i];
                            Suggestion {
                                label: format!(":{}:", e.name),
                                sub: String::new(),
                                insert: format!(
                                    "<{}:{}:{}>",
                                    if e.animated { "a" } else { "" },
                                    e.name,
                                    e.id
                                ),
                                avatar: None,
                                glyph: None,
                            }
                        })
                        .collect()
                });
                let builtin: Vec<(usize, String)> = BUILTIN_EMOJI
                    .iter()
                    .enumerate()
                    .map(|(i, (n, _))| (i, (*n).to_string()))
                    .collect();
                out.extend(
                    rank(&tr.query, &builtin, 8)
                        .into_iter()
                        .map(|(i, _)| Suggestion {
                            label: format!(":{}:", BUILTIN_EMOJI[i].0),
                            sub: String::new(),
                            insert: BUILTIN_EMOJI[i].1.to_string(),
                            avatar: None,
                            glyph: Some(BUILTIN_EMOJI[i].1.to_string()),
                        }),
                );
                out.truncate(10);
                out
            }
            TriggerKind::Command => vec![],
        }
    };

    let apply = move |s: &Suggestion| {
        let Some(tr) = trigger() else { return };
        let (new, pos) = apply_completion(&text.get_untracked(), &tr, &s.insert);
        text.set(new.clone());
        caret.set(pos);
        ac_index.set(0);
        if let Some(el) = area.get_untracked() {
            el.set_value(&new);
            let p = byte_to_utf16(&new, pos) as u32;
            let _ = el.set_selection_range(p, p);
            let _ = el.focus();
        }
        grow();
    };

    let sync_caret = move || {
        if let Some(el) = area.get_untracked() {
            let v = el.value();
            let pos = el.selection_start().ok().flatten().unwrap_or(0) as usize;
            caret.set(utf16_to_byte(&v, pos));
        }
    };

    let send = move || {
        if blocked().is_some() {
            return;
        }
        let content = text.get_untracked();
        let ups = uploads.get_untracked();
        if ups
            .iter()
            .any(|u| u.state.get_untracked() == UploadState::Uploading)
        {
            ctx.toaster.info("Waiting for uploads to finish…");
            return;
        }
        let attachments: Vec<AttachmentRef> = ups
            .iter()
            .filter_map(|u| match u.state.get_untracked() {
                UploadState::Done(r) => Some(r),
                _ => None,
            })
            .collect();
        if content.trim().is_empty() && attachments.is_empty() {
            return;
        }
        if content.chars().count() > limits::MESSAGE_CONTENT_MAX {
            ctx.toaster.error(
                t!("chat.failed"),
                format!(
                    "Messages can be at most {} characters.",
                    limits::MESSAGE_CONTENT_MAX
                ),
            );
            return;
        }
        let reply_to = ctx
            .ui
            .reply
            .get_untracked()
            .filter(|(c, _)| *c == channel)
            .map(|(_, m)| m);
        for u in &ups {
            if let Some(p) = &u.preview {
                crate::platform::revoke_object_url(p);
            }
        }
        text.set(String::new());
        uploads.set(vec![]);
        ctx.ui.reply.set(None);
        if let Some(el) = area.get_untracked() {
            el.set_value("");
        }
        grow();
        if let Some(c) = ctx.client() {
            leptos::task::spawn_local(async move {
                // Failures stay visible as a failed message with retry/discard.
                let _ = c
                    .send_message(
                        channel,
                        Draft {
                            content,
                            reply_to,
                            attachments,
                            ..Default::default()
                        },
                    )
                    .await;
            });
        }
    };

    let edit_last = move || -> bool {
        let me = ctx.peek(|s| s.my_user_id());
        let last = ctx.peek(|s| {
            s.messages(channel).and_then(|w| {
                w.messages
                    .iter()
                    .rev()
                    .find(|m| Some(m.author.id) == me && m.encrypted.is_none())
                    .map(|m| m.id)
            })
        });
        match last {
            Some(id) => {
                ctx.ui.editing.set(Some(id));
                ctx.ui.highlight.set(Some(id));
                true
            }
            None => false,
        }
    };

    let on_keydown = move |ev: web_sys::KeyboardEvent| {
        let sugg = suggestions();
        if !sugg.is_empty() {
            let n = sugg.len();
            match ev.key().as_str() {
                "ArrowDown" => {
                    ev.prevent_default();
                    ac_index.update(|i| *i = (*i + 1) % n);
                    return;
                }
                "ArrowUp" => {
                    ev.prevent_default();
                    ac_index.update(|i| *i = (*i + n - 1) % n);
                    return;
                }
                "Tab" | "Enter" if !ev.shift_key() => {
                    ev.prevent_default();
                    let i = ac_index.get_untracked().min(n - 1);
                    apply(&sugg[i]);
                    return;
                }
                "Escape" => {
                    ev.prevent_default();
                    ev.stop_propagation();
                    ac_dismissed.set(true);
                    return;
                }
                _ => {}
            }
        }
        match ev.key().as_str() {
            "Enter" if !ev.shift_key() && !ev.is_composing() => {
                ev.prevent_default();
                send();
            }
            "ArrowUp" if text.get_untracked().is_empty() => {
                if edit_last() {
                    ev.prevent_default();
                }
            }
            "Escape" if ctx.ui.reply.get_untracked().is_some() => {
                ev.stop_propagation();
                ctx.ui.reply.set(None);
            }
            _ => {}
        }
    };

    let on_paste = move |ev: web_sys::ClipboardEvent| {
        let Some(files) = ev.clipboard_data().and_then(|d| d.files()) else {
            return;
        };
        if files.length() == 0 {
            return;
        }
        if !info().is_some_and(|i| i.3) {
            return;
        }
        ev.prevent_default();
        for i in 0..files.length() {
            if let Some(f) = files.get(i) {
                start_upload(ctx, uploads, f);
            }
        }
    };

    let reply_name = move || {
        ctx.ui
            .reply
            .get()
            .filter(|(c, _)| *c == channel)
            .and_then(|(_, m)| {
                ctx.store(Slices::MESSAGES | Slices::MEMBERS, |s| {
                    s.messages(channel)
                        .and_then(|w| w.get(m))
                        .map(|msg| s.display_name(msg.guild_id, msg.author.id))
                })
            })
    };
    let count = move || text.with(|t| t.chars().count());

    view! {
        <div class="composer-wrap">
            {move || {
                let list = suggestions();
                (!list.is_empty()).then(|| {
                    let title = match trigger().map(|t| t.kind) {
                        Some(TriggerKind::User) => "Members",
                        Some(TriggerKind::Channel) => "Channels",
                        _ => "Emoji",
                    };
                    let active = ac_index.get().min(list.len().saturating_sub(1));
                    view! {
                        <div class="autocomplete" role="listbox" aria-label=title>
                            <h4>{title}</h4>
                            {list.into_iter().enumerate().map(|(i, s)| {
                                let s2 = s.clone();
                                view! {
                                    <button
                                        class=if i == active { "ac-item active" } else { "ac-item" }
                                        role="option"
                                        aria-selected=if i == active { "true" } else { "false" }
                                        on:mousedown=move |ev| { ev.prevent_default(); apply(&s2); }
                                        on:mouseenter=move |_| ac_index.set(i)
                                    >
                                        {s.avatar.clone().map(|(name, key, hue)| view! { <Avatar name=name src=key.and_then(|k| media(&k)) size=24 hue=hue/> })}
                                        {s.glyph.clone().map(|g| view! { <span style="width:24px;text-align:center;font-size:1.1rem">{g}</span> })}
                                        <span>{s.label.clone()}</span>
                                        <span class="ac-sub">{s.sub.clone()}</span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    }
                })
            }}
            <div class=move || if blocked().is_some() { "composer disabled" } else { "composer" }>
                {move || reply_name().map(|n| view! {
                    <div class="composer-bar">
                        <Icon name=IconName::Reply class="icon-sm"/>
                        <span class="grow">{t!("chat.replying_to", name = "")}<strong>{n}</strong></span>
                        <IconButton icon=IconName::X label=t!("common.cancel") small=true on_click=move |_| ctx.ui.reply.set(None)/>
                    </div>
                })}
                <Show when=move || !uploads.get().is_empty()>
                    <div class="composer-uploads">
                        <For each=move || uploads.get() key=|u| u.id let:u>
                            {
                                let id = u.id;
                                let st = u.state;
                                let prog = u.progress;
                                let preview = u.preview.clone();
                                view! {
                                    <div class=move || if matches!(st.get(), UploadState::Failed(_)) { "upload-chip error" } else { "upload-chip" }>
                                        <div class="thumb">
                                            {match preview {
                                                Some(p) => view! { <img src=p alt=""/> }.into_any(),
                                                None => view! { <Icon name=IconName::File class="icon-lg"/> }.into_any(),
                                            }}
                                        </div>
                                        <div class="name ellipsis" title=u.name.clone()>{u.name.clone()}</div>
                                        <div class="faint" style="font-size:.7rem">{file_size(u.size)}</div>
                                        <Show when=move || st.get() == UploadState::Uploading>
                                            <div class="progress" role="progressbar" aria-valuenow=move || ((prog.get() * 100.0) as u32).to_string()>
                                                <div style=move || format!("width:{}%", (prog.get() * 100.0).round())></div>
                                            </div>
                                        </Show>
                                        <IconButton icon=IconName::X label="Remove" small=true no_tooltip=true class="remove" on_click=move |_| uploads.update(|v| v.retain(|x| x.id != id))/>
                                    </div>
                                }
                            }
                        </For>
                    </div>
                </Show>
                <div class="composer-row">
                    <Show when=move || info().is_some_and(|i| i.3) && blocked().is_none()>
                        <IconButton icon=IconName::Paperclip label=t!("chat.attach") on_click=move |_| {
                            if let Some(i) = file_input.get_untracked() { i.click(); }
                        }/>
                    </Show>
                    <input
                        type="file"
                        multiple=true
                        node_ref=file_input
                        style="display:none"
                        on:change=move |ev| {
                            let input: web_sys::HtmlInputElement = event_target(&ev);
                            if let Some(list) = input.files() {
                                for i in 0..list.length() {
                                    if let Some(f) = list.get(i) {
                                        start_upload(ctx, uploads, f);
                                    }
                                }
                            }
                            input.set_value("");
                        }
                    />
                    <textarea
                        node_ref=area
                        rows="1"
                        aria-label=move || info().map(|i| t!("chat.message_placeholder", target = i.0)).unwrap_or_default()
                        placeholder=move || blocked().map(|b| b.to_string()).unwrap_or_else(|| info().map(|i| t!("chat.message_placeholder", target = i.0)).unwrap_or_default())
                        disabled=move || blocked().is_some()
                        maxlength=(limits::MESSAGE_CONTENT_MAX + 200).to_string()
                        on:input=move |ev| {
                            text.set(event_target_value(&ev));
                            ac_dismissed.set(false);
                            ac_index.set(0);
                            sync_caret();
                            grow();
                            if !text.get_untracked().trim().is_empty()
                                && let Some(c) = ctx.client()
                            {
                                leptos::task::spawn_local(async move { let _ = c.trigger_typing(channel).await; });
                            }
                        }
                        on:keydown=on_keydown
                        on:keyup=move |ev: web_sys::KeyboardEvent| {
                            if matches!(ev.key().as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") { sync_caret(); }
                        }
                        on:click=move |_| sync_caret()
                        on:paste=on_paste
                        on:blur=move |_| ac_dismissed.set(true)
                        on:focus=move |_| ac_dismissed.set(false)
                    ></textarea>
                    <Show when=move || { count() > limits::MESSAGE_CONTENT_MAX - 500 }>
                        <span class=move || { if count() > limits::MESSAGE_CONTENT_MAX { "char-count over" } else { "char-count" } } aria-live="polite">
                            {move || (limits::MESSAGE_CONTENT_MAX as i64 - count() as i64).to_string()}
                        </span>
                    </Show>
                    <IconButton icon=IconName::Smile label="Emoji" on_click=move |_| {
                        text.update(|t| t.push(':'));
                        if let Some(el) = area.get_untracked() {
                            let v = text.get_untracked();
                            el.set_value(&v);
                            let _ = el.focus();
                            caret.set(v.len());
                        }
                        ctx.toaster.info("Type a name after : to search emoji");
                    }/>
                </div>
            </div>
        </div>
    }
}
