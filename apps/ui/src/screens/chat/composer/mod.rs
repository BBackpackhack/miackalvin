//! The rich message composer.
//!
//! A `contenteditable` editor over a markdown string ([`editor`]) with live
//! markdown highlighting, a selection toolbar and keyboard shortcuts;
//! autocomplete for `@` / `#` / `:` / `/`; slash command forms; uploads
//! with captions and spoilers; the GIF / sticker / emoji popover; polls;
//! voice messages; slow mode, permission and length states.
//!
//! Keys: Enter sends (inside an open code block it inserts a newline;
//! Ctrl/⌘+Enter always sends), Shift+Enter newline (continues lists and
//! quotes), ↑ on an empty composer edits your last message, Esc cancels the
//! reply / edit / open popover. Ctrl/⌘ + B / I / U / E (code), Shift+X
//! (strike), Shift+S (spoiler), Z / Y (undo / redo).

mod autocomplete;
mod commands;
mod dom;
mod editor;
mod poll;
mod toolbar;
mod uploads;
mod voice;

pub use editor::{EditorHandle, RichEditor};
pub use voice::VoiceMessagePlayer;

use crate::components::*;
use crate::logic::composer::edit::{self, Edit};
use crate::logic::composer::markdown::Chip;
use crate::logic::composer::{self as logic, commands as cmd_logic, gif};
use crate::logic::mentions::{TriggerKind, active_trigger, apply_completion};
use crate::screens::pickers::{
    ExpressionPicker, PickEvent, ReactionPickerHost, Tab, XButton, XIcon, XIconName,
};
use crate::state::{AppCtx, use_app};
use crate::t;
use autocomplete::{AutocompletePopup, Suggestion};
use commands::{CommandDraft, CommandForm};
use dom::ChipView;
use leptos::leptos_dom::helpers::set_interval_with_handle;
use leptos::prelude::*;
use miackalvin_client_core::e2ee::E2eeStatus;
use miackalvin_client_core::store::{PendingState, Slices};
use miackalvin_client_core::{ClientError, Draft};
use miackalvin_proto::models::{ApplicationCommand, ChannelKind, Sticker};
use miackalvin_proto::rest::AttachmentRef;
use miackalvin_proto::{ChannelId, GuildId, MessageId, Permissions, limits};
use std::cell::RefCell;
use std::collections::HashMap;
use uploads::{Upload, UploadState, UploadTray, start_upload};
use voice::{RecState, Recorder, RecordingBar};

thread_local! {
    /// Unsent drafts per channel (kept while switching channels).
    static DRAFTS: RefCell<HashMap<ChannelId, String>> = RefCell::new(HashMap::new());
}

/// Everything the composer needs to know about the channel.
#[derive(Clone, Debug, Default, PartialEq)]
struct Info {
    target: String,
    guild: Option<GuildId>,
    e2ee: bool,
    perms: Permissions,
    can_send: bool,
    slowmode: u32,
}

impl Info {
    fn has(&self, p: Permissions) -> bool {
        self.perms.contains(p)
    }
    fn slowmode_exempt(&self) -> bool {
        self.perms
            .intersects(Permissions::MANAGE_MESSAGES | Permissions::MANAGE_CHANNELS)
    }
}

fn chip_resolver(ctx: AppCtx, guild: Option<GuildId>) -> impl Fn(&Chip) -> ChipView + 'static {
    move |c: &Chip| match c {
        Chip::User(u) => ChipView {
            label: format!(
                "@{}",
                ctx.peek(|s| {
                    let known =
                        s.user(*u).is_some() || guild.is_some_and(|g| s.member(g, *u).is_some());
                    known.then(|| s.display_name(guild, *u))
                })
                .unwrap_or_else(|| t!("composer.chip.unknown_user").to_string())
            ),
            class: "mention",
            img: None,
        },
        Chip::Role(r) => ChipView {
            label: format!(
                "@{}",
                ctx.peek(|s| s.guilds().find_map(|g| g.role(*r).map(|r| r.name.clone())))
                    .unwrap_or_else(|| t!("composer.chip.unknown_role").to_string())
            ),
            class: "mention ce-role",
            img: None,
        },
        Chip::Channel(ch) => ChipView {
            label: format!(
                "#{}",
                ctx.peek(|s| s.channel(*ch).map(|c| c.name.clone()))
                    .unwrap_or_else(|| t!("composer.chip.unknown_channel").to_string())
            ),
            class: "mention",
            img: None,
        },
        Chip::Emoji { id, name, .. } => ChipView {
            label: format!(":{name}:"),
            class: "ce-emoji",
            img: ctx
                .peek(|s| s.find_emoji(*id).map(|e| e.key.clone()))
                .zip(ctx.client())
                .map(|(k, c)| c.http().media_url(&k)),
        },
    }
}

/// Retry delay of a slow-mode / rate-limit rejection.
fn retry_after(e: &ClientError) -> Option<f64> {
    match e {
        ClientError::Api { status: 429, body } => Some(body.retry_after.unwrap_or(5.0)),
        _ => None,
    }
}

#[component]
pub fn Composer(
    channel: ChannelId,
    dropped: RwSignal<Vec<web_sys::File>, LocalStorage>,
) -> impl IntoView {
    let ctx = use_app();
    let draft = DRAFTS
        .with(|d| d.borrow_mut().remove(&channel))
        .unwrap_or_default();
    let ed = EditorHandle::new(draft);
    let uploads = RwSignal::new(Vec::<Upload>::new());
    let ac_index = RwSignal::new(0usize);
    let ac_dismissed = RwSignal::new(false);
    let picker = RwSignal::new(None::<Tab>);
    let cmd_form = RwSignal::new(None::<CommandDraft>);
    let cmds = RwSignal::new(None::<(GuildId, Vec<ApplicationCommand>)>);
    let poll_open = RwSignal::new(false);
    let cooldown_until = RwSignal::new(0.0f64);
    let now = RwSignal::new(js_sys::Date::now());
    let rec = Recorder::new();
    let file_input = NodeRef::<leptos::html::Input>::new();
    // Owner for state created from effects / handlers (upload chips).
    let owner = StoredValue::new(Owner::current().unwrap_or_default());

    let info = Memo::new(move |_| {
        ctx.store(
            Slices::CHANNELS | Slices::ROLES | Slices::GUILDS | Slices::USERS | Slices::MEMBERS,
            |s| {
                s.channel(channel)
                    .map(|c| Info {
                        target: match c.kind {
                            ChannelKind::Dm | ChannelKind::GroupDm => {
                                format!("@{}", s.channel_name(channel))
                            }
                            _ => format!("#{}", c.name),
                        },
                        guild: c.guild_id,
                        e2ee: c.e2ee,
                        perms: s.channel_permissions(channel),
                        can_send: s.can_send(channel),
                        slowmode: c.slowmode_secs,
                    })
                    .unwrap_or_default()
            },
        )
    });
    let guild = info.get_untracked().guild;
    ed.set_resolver(chip_resolver(ctx, guild));

    on_cleanup(move || {
        let t = ed.text.get_untracked();
        if !t.trim().is_empty() {
            DRAFTS.with(|d| d.borrow_mut().insert(channel, t));
        }
        rec.cancel();
        for u in uploads.get_untracked() {
            u.revoke();
        }
    });

    // Slow-mode countdown clock.
    let tick = set_interval_with_handle(
        move || {
            if cooldown_until.get_untracked() > now.get_untracked() {
                now.set(js_sys::Date::now());
            }
        },
        std::time::Duration::from_millis(500),
    )
    .ok();
    on_cleanup(move || {
        if let Some(t) = tick {
            t.clear();
        }
    });
    let cooldown = move || logic::cooldown_left(cooldown_until.get(), now.get());
    let start_cooldown = move |secs: f64| {
        let n = js_sys::Date::now();
        now.set(n);
        cooldown_until.set(n + secs * 1000.0);
    };

    // e2ee: read through the store so the composer unlocks once setup finishes.
    let e2ee_ok = move || ctx.store(Slices::E2EE, |s| s.e2ee().status == E2eeStatus::Ready);
    let blocked = move || -> Option<String> {
        let i = info.get();
        if !i.can_send {
            Some(t!("chat.no_permission").to_string())
        } else if i.e2ee && !e2ee_ok() {
            Some(t!("chat.e2ee_unavailable").to_string())
        } else {
            None
        }
    };
    // E2EE workstream hook: encrypted uploads / polls / stickers aren't
    // supported by the server in E2EE channels yet, so they're hidden here.
    let can_attach =
        move || info.with(|i| i.has(Permissions::ATTACH_FILES) && !i.e2ee) && blocked().is_none();
    let can_poll =
        move || info.with(|i| i.has(Permissions::SEND_POLLS) && !i.e2ee) && blocked().is_none();
    let can_gif = move || info.with(|i| i.has(Permissions::SEND_GIFS)) && blocked().is_none();
    let can_sticker = move || info.with(|i| !i.e2ee) && blocked().is_none();
    let can_voice = move || {
        info.with(|i| {
            i.has(Permissions::SEND_VOICE_MESSAGES | Permissions::ATTACH_FILES) && !i.e2ee
        }) && blocked().is_none()
            && voice::supported()
    };
    let placeholder = Signal::derive(move || {
        if let Some(b) = blocked() {
            return b;
        }
        let i = info.get();
        if i.slowmode > 0 && !i.slowmode_exempt() {
            return t!("composer.slowmode_placeholder", target = i.target);
        }
        t!("chat.message_placeholder", target = i.target)
    });
    let label = Signal::derive(move || t!("chat.message_placeholder", target = info.get().target));

    let reply_target = move || {
        ctx.ui
            .reply
            .get()
            .filter(|(c, _)| *c == channel)
            .map(|(_, m)| m)
    };

    // Focus requests (channel switch, reply).
    Effect::new(move |_| {
        ctx.ui.focus_composer.track();
        ed.focus();
    });

    // Files dropped on the chat view.
    Effect::new(move |_| {
        let files = dropped.get();
        if files.is_empty() {
            return;
        }
        if can_attach() {
            for f in files {
                owner.with_value(|o| start_upload(ctx, o, uploads, f));
            }
        } else {
            ctx.toaster.warning(t!("composer.upload.not_allowed"), "");
        }
        dropped.set(vec![]);
    });

    // Auto-stop voice messages at the length cap.
    Effect::new(move |_| {
        rec.elapsed.track();
        if rec.over_limit() && matches!(rec.state.get_untracked(), RecState::Recording { .. }) {
            rec.finish(ctx, channel, reply_target_untracked(ctx, channel));
        }
    });

    // ── autocomplete ──
    let trigger = Memo::new(move |_| {
        if ac_dismissed.get() || cmd_form.with(Option::is_some) {
            return None;
        }
        let (a, f) = ed.sel.get();
        if a != f {
            return None;
        }
        ed.text.with(|t| {
            if edit::in_code_block(t, f) {
                return None;
            }
            active_trigger(t, f)
        })
    });
    Effect::new(move |_| {
        if trigger.with(|t| t.as_ref().is_some_and(|t| t.kind == TriggerKind::Command))
            && let Some(g) = guild
        {
            commands::load_commands(ctx, g, cmds);
        }
    });
    let suggestions = Memo::new(move |_| {
        let Some(tr) = trigger.get() else {
            return vec![];
        };
        let list = cmds.with(|c| c.as_ref().map(|(_, l)| l.clone()).unwrap_or_default());
        autocomplete::suggestions(ctx, channel, guild, &tr, &list)
    });

    let apply = move |s: Suggestion| {
        if let Some(i) = s.command {
            let cmd = cmds.with_untracked(|c| c.as_ref().and_then(|(_, l)| l.get(i).cloned()));
            if let Some(cmd) = cmd {
                ed.clear();
                cmd_form.set(Some(CommandDraft::new(cmd)));
            }
            return;
        }
        let Some(tr) = trigger.get_untracked() else {
            return;
        };
        let (text, pos) = apply_completion(&ed.get(), &tr, &s.insert);
        ac_index.set(0);
        ed.apply(Edit::caret(text, pos));
    };

    // ── sending ──
    let send_draft = move |d: Draft, restore: Option<String>| {
        let Some(c) = ctx.client() else { return };
        let i = info.get_untracked();
        leptos::task::spawn_local(async move {
            let content = d.content.clone();
            match c.send_message(channel, d).await {
                Ok(_) => {
                    if i.slowmode > 0 && !i.slowmode_exempt() {
                        start_cooldown(i.slowmode as f64);
                    }
                }
                Err(e) => {
                    if let Some(secs) = retry_after(&e) {
                        start_cooldown(secs);
                        // Slow mode: give the text back instead of a failed message.
                        let nonce = ctx.peek(|s| {
                            s.messages(channel).and_then(|w| {
                                w.pending
                                    .iter()
                                    .rev()
                                    .find(|p| {
                                        matches!(p.state, PendingState::Failed(_))
                                            && p.request.content == content
                                    })
                                    .map(|p| p.nonce.clone())
                            })
                        });
                        if let Some(n) = nonce
                            && restore.is_some()
                        {
                            c.discard_message(channel, &n);
                            if ed.text.try_get_untracked().is_some_and(|t| t.is_empty())
                                && let Some(t) = restore
                            {
                                ed.set_content(t);
                            }
                        }
                        ctx.toaster.warning(
                            t!(
                                "composer.slowmode_wait",
                                time = logic::cooldown_label(secs.ceil() as u32)
                            ),
                            "",
                        );
                    }
                }
            }
        });
    };

    let send = move || {
        if blocked().is_some() {
            return;
        }
        if cooldown() > 0 {
            ctx.toaster.info(t!(
                "composer.slowmode_wait",
                time = logic::cooldown_label(cooldown())
            ));
            return;
        }
        if let Some(d) = cmd_form.get_untracked() {
            commands::submit(ctx, channel, &d, Callback::new(move |_| cmd_form.set(None)));
            return;
        }
        let mut content = ed.get();
        // `/name` typed out fully: open its form.
        if let Some(name) = cmd_logic::typed_name(content.trim()) {
            let found = cmds.with_untracked(|c| {
                c.as_ref()
                    .and_then(|(_, l)| l.iter().find(|x| x.name == name).cloned())
            });
            if let Some(cmd) = found {
                ed.clear();
                cmd_form.set(Some(CommandDraft::new(cmd)));
                return;
            }
        }
        let ups = uploads.get_untracked();
        if ups
            .iter()
            .any(|u| u.state.get_untracked() == UploadState::Uploading)
        {
            ctx.toaster.info(t!("composer.upload.wait"));
            return;
        }
        let attachments: Vec<AttachmentRef> = ups.iter().filter_map(Upload::attachment).collect();
        let mut silent = false;
        if let Some(rest) = content.strip_prefix("@silent ") {
            silent = true;
            content = rest.to_string();
        }
        if content.trim().is_empty() && attachments.is_empty() {
            return;
        }
        if content.chars().count() > limits::MESSAGE_CONTENT_MAX {
            ctx.toaster.error(
                t!("chat.failed"),
                t!("composer.too_long", max = limits::MESSAGE_CONTENT_MAX),
            );
            return;
        }
        let reply_to = reply_target_untracked(ctx, channel);
        for u in &ups {
            u.revoke();
        }
        ed.clear();
        uploads.set(vec![]);
        ctx.ui.reply.set(None);
        ac_dismissed.set(false);
        let restore = attachments.is_empty().then(|| content.clone());
        send_draft(
            Draft {
                content,
                reply_to,
                attachments,
                silent,
                ..Default::default()
            },
            restore,
        );
    };

    let send_sticker = move |s: Sticker| {
        picker.set(None);
        ed.focus();
        if cooldown() > 0 {
            ctx.toaster.info(t!(
                "composer.slowmode_wait",
                time = logic::cooldown_label(cooldown())
            ));
            return;
        }
        let reply_to = reply_target_untracked(ctx, channel);
        ctx.ui.reply.set(None);
        send_draft(
            Draft {
                sticker_ids: vec![s.id],
                reply_to,
                ..Default::default()
            },
            None,
        );
    };

    let send_gif = move |url: String| {
        picker.set(None);
        ed.focus();
        if cooldown() > 0 {
            ctx.toaster.info(t!(
                "composer.slowmode_wait",
                time = logic::cooldown_label(cooldown())
            ));
            return;
        }
        let reply_to = reply_target_untracked(ctx, channel);
        ctx.ui.reply.set(None);
        send_draft(
            Draft {
                content: gif::message_content(&url),
                reply_to,
                ..Default::default()
            },
            None,
        );
    };

    let insert_emoji = move |p: PickEvent| {
        let text = ed.get();
        let (a, _) = ed.selection();
        let md = p.emoji.markdown();
        // Keep custom emoji tokens separated from adjacent text.
        let needs_space = text[..edit::clamp(&text, a)]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric());
        ed.insert(&if needs_space { format!(" {md}") } else { md });
        if !p.keep_open {
            picker.set(None);
        }
    };

    let edit_last = move || -> bool {
        let me = ctx.peek(|s| s.my_user_id());
        let last = ctx.peek(|s| {
            s.messages(channel).and_then(|w| {
                w.messages
                    .iter()
                    .rev()
                    .find(|m| Some(m.author.id) == me && m.encrypted.is_none() && m.poll.is_none())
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

    let on_key = Callback::new(move |ev: web_sys::KeyboardEvent| -> bool {
        let key = ev.key();
        let primary = ev.ctrl_key() || ev.meta_key();
        let list = suggestions.get_untracked();
        if !list.is_empty() {
            let n = list.len();
            match key.as_str() {
                "ArrowDown" => {
                    ev.prevent_default();
                    ac_index.update(|i| *i = (*i + 1) % n);
                    return true;
                }
                "ArrowUp" => {
                    ev.prevent_default();
                    ac_index.update(|i| *i = (*i + n - 1) % n);
                    return true;
                }
                "Tab" | "Enter" if !ev.shift_key() && !primary => {
                    ev.prevent_default();
                    let i = ac_index.get_untracked().min(n - 1);
                    apply(list[i].clone());
                    return true;
                }
                "Escape" => {
                    ev.prevent_default();
                    ev.stop_propagation();
                    ac_dismissed.set(true);
                    return true;
                }
                _ => {}
            }
        }
        match key.as_str() {
            "Enter" if !ev.shift_key() && !ev.is_composing() => {
                let caret = ed.caret();
                if !primary && ed.text.with_untracked(|t| edit::in_code_block(t, caret)) {
                    return false;
                }
                ev.prevent_default();
                send();
                true
            }
            "ArrowUp"
                if !primary && !ev.shift_key() && ed.text.with_untracked(String::is_empty) =>
            {
                if edit_last() {
                    ev.prevent_default();
                    true
                } else {
                    false
                }
            }
            "Escape" => {
                let handled = if picker.get_untracked().is_some() {
                    picker.set(None);
                    true
                } else if cmd_form.with_untracked(Option::is_some) {
                    cmd_form.set(None);
                    true
                } else if ctx.ui.editing.get_untracked().is_some() {
                    ctx.ui.editing.set(None);
                    true
                } else if ctx.ui.reply.get_untracked().is_some() {
                    ctx.ui.reply.set(None);
                    true
                } else {
                    false
                };
                if handled {
                    ev.prevent_default();
                    ev.stop_propagation();
                }
                handled
            }
            _ => false,
        }
    });

    let on_input = Callback::new(move |_| {
        ac_dismissed.set(false);
        ac_index.set(0);
        if !ed.text.with_untracked(|t| t.trim().is_empty())
            && let Some(c) = ctx.client()
        {
            leptos::task::spawn_local(async move {
                let _ = c.trigger_typing(channel).await;
            });
        }
    });

    let on_files = Callback::new(move |files: Vec<web_sys::File>| {
        if !can_attach() {
            ctx.toaster.warning(t!("composer.upload.not_allowed"), "");
            return;
        }
        for f in files {
            owner.with_value(|o| start_upload(ctx, o, uploads, f));
        }
    });

    let plus_menu = move |ev: web_sys::MouseEvent| {
        let mut entries = vec![];
        if can_attach() {
            entries.push(MenuEntry::item(
                t!("chat.attach"),
                IconName::Upload,
                move || {
                    if let Some(i) = file_input.get_untracked() {
                        i.click();
                    }
                },
            ));
        }
        if can_poll() {
            entries.push(MenuEntry::item(
                t!("composer.poll.create"),
                IconName::Poll,
                move || poll_open.set(true),
            ));
        }
        if entries.is_empty() {
            return;
        }
        let h = entries.len() as f64 * 36.0 + 12.0;
        ctx.ui.context_menu.set(Some(ContextMenuState {
            x: ev.client_x() as f64,
            y: ev.client_y() as f64 - h - 16.0,
            entries,
        }));
    };

    let reply_name = move || {
        reply_target().and_then(|m| {
            ctx.store(Slices::MESSAGES | Slices::MEMBERS, |s| {
                s.messages(channel)
                    .and_then(|w| w.get(m))
                    .map(|msg| s.display_name(msg.guild_id, msg.author.id))
            })
        })
    };
    let count = move || ed.text.with(|t| t.chars().count());
    let has_content =
        move || !ed.text.with(|t| t.trim().is_empty()) || !uploads.with(Vec::is_empty);
    let recording = move || !matches!(rec.state.get(), RecState::Idle);
    let toggle_picker =
        move |t: Tab| picker.update(|p| *p = if *p == Some(t) { None } else { Some(t) });

    view! {
        <div class="composer-wrap xc-wrap">
            <ReactionPickerHost/>
            <AutocompletePopup
                items=suggestions
                kind=Signal::derive(move || trigger.get().map(|t| t.kind))
                active=ac_index
                on_pick=Callback::new(apply)
            />
            <ExpressionPicker
                tab=picker
                channel=channel
                show_gifs=Signal::derive(can_gif)
                show_stickers=Signal::derive(can_sticker)
                on_emoji=Callback::new(insert_emoji)
                on_sticker=Callback::new(send_sticker)
                on_gif=Callback::new(send_gif)
                on_escape=Callback::new(move |_| ed.focus())
            />
            <toolbar::FormatToolbar ed=ed/>
            <Show when=move || poll_open.get()>
                <poll::PollCreator ctx=ctx channel=channel reply_to=reply_target_untracked(ctx, channel) on_close=move |_| poll_open.set(false)/>
            </Show>
            <div class=move || if blocked().is_some() { "composer xc disabled" } else { "composer xc" }>
                {move || reply_name().map(|n| view! {
                    <div class="composer-bar">
                        <Icon name=IconName::Reply class="icon-sm"/>
                        <span class="grow">{t!("chat.replying_to", name = "")}<strong>{n}</strong></span>
                        <IconButton icon=IconName::X label=t!("common.cancel") small=true on_click=move |_| ctx.ui.reply.set(None)/>
                    </div>
                })}
                {move || cmd_form.get().map(|d| view! {
                    <CommandForm ctx=ctx draft=d channel=channel guild=guild on_close=move |_| { cmd_form.set(None); ed.focus(); }/>
                })}
                <toolbar::CodeLangBar ed=ed/>
                <UploadTray uploads=uploads/>
                <div class="composer-row xc-row">
                    <Show when=move || can_attach() || can_poll()>
                        <XButton icon=XIconName::PlusCircle label=t!("composer.more") class="xc-plus"
                            on_click=move |ev: web_sys::MouseEvent| plus_menu(ev)/>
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
                                        owner.with_value(|o| start_upload(ctx, o, uploads, f));
                                    }
                                }
                            }
                            input.set_value("");
                        }
                    />
                    <Show
                        when=move || !recording()
                        fallback=move || view! {
                            <RecordingBar rec=rec on_send=move |_| rec.finish(ctx, channel, reply_target_untracked(ctx, channel))/>
                        }
                    >
                        <div class="xc-editor">
                            <RichEditor
                                handle=ed
                                placeholder=placeholder
                                label=label
                                disabled=Signal::derive(move || blocked().is_some())
                                on_key=on_key
                                on_files=on_files
                                on_input=on_input
                            />
                        </div>
                    </Show>
                    {move || logic::counter(count(), limits::MESSAGE_CONTENT_MAX, 500).map(|(left, over)| view! {
                        <span class=if over { "char-count over" } else { "char-count" } aria-live="polite"
                            title=t!("composer.counter", max = limits::MESSAGE_CONTENT_MAX)>
                            {left.to_string()}
                        </span>
                    })}
                    {move || (cooldown() > 0).then(|| view! {
                        <span class="xc-slowmode" role="timer" aria-live="polite" data-tooltip=t!("composer.slowmode")>
                            <XIcon name=XIconName::Clock class="icon-sm"/>
                            {logic::cooldown_label(cooldown())}
                        </span>
                    })}
                    <Show when=move || blocked().is_none() && !recording()>
                        <div class="xc-expr" role="group" aria-label=t!("composer.picker.title")>
                            <Show when=can_gif>
                                <span data-xp-toggle="gif">
                                    <XButton icon=XIconName::Gif label=t!("composer.picker.gifs")
                                        active=Signal::derive(move || picker.get() == Some(Tab::Gif))
                                        on_click=move |_| toggle_picker(Tab::Gif)/>
                                </span>
                            </Show>
                            <Show when=can_sticker>
                                <span data-xp-toggle="sticker">
                                    <XButton icon=XIconName::Sticker label=t!("composer.picker.stickers")
                                        active=Signal::derive(move || picker.get() == Some(Tab::Sticker))
                                        on_click=move |_| toggle_picker(Tab::Sticker)/>
                                </span>
                            </Show>
                            <span data-xp-toggle="emoji">
                                <XButton icon=XIconName::Smile label=t!("composer.picker.emoji")
                                    active=Signal::derive(move || picker.get() == Some(Tab::Emoji))
                                    on_click=move |_| toggle_picker(Tab::Emoji)/>
                            </span>
                        </div>
                    </Show>
                    <Show when=move || can_voice() && !has_content() && !recording()>
                        <button
                            type="button"
                            class="icon-btn xc-mic"
                            aria-label=t!("composer.voice.record")
                            data-tooltip=t!("composer.voice.hold")
                            on:pointerdown=move |ev: web_sys::PointerEvent| {
                                if ev.button() == 0 {
                                    ev.prevent_default();
                                    rec.press(ctx, channel, reply_target_untracked(ctx, channel));
                                }
                            }
                            on:click=move |ev: web_sys::MouseEvent| {
                                // Keyboard activation (detail = 0): toggle a latched recording.
                                if ev.detail() == 0 {
                                    rec.start(ctx, false);
                                }
                            }
                        >
                            <XIcon name=XIconName::Mic/>
                        </button>
                    </Show>
                    <Show when=move || has_content() && blocked().is_none() && !recording()>
                        <XButton icon=XIconName::Send label=t!("composer.send") class="xc-send" on_click=move |_| send()/>
                    </Show>
                </div>
            </div>
        </div>
    }
}

fn reply_target_untracked(ctx: AppCtx, channel: ChannelId) -> Option<MessageId> {
    ctx.ui
        .reply
        .get_untracked()
        .filter(|(c, _)| *c == channel)
        .map(|(_, m)| m)
}
