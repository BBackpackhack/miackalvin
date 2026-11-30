//! Inline editing of a sent message, with the composer's rich editor: live
//! markdown styling, mention / emoji chips, `@` `#` `:` autocomplete, the
//! formatting toolbar and the length limit. Enter saves (inside a code
//! block it inserts a newline; Ctrl/⌘+Enter always saves), Shift+Enter
//! adds a line, Esc cancels.
//!
//! Saving goes through [`miackalvin_client_core::Client::edit_message`],
//! which re-encrypts edits in E2EE channels.

use super::autocomplete::AutocompletePopup;
use super::complete::Completion;
use super::editor::{EditorHandle, RichEditor};
use super::{chip_resolver, toolbar};
use crate::logic::composer::{self as logic, edit};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::{ChannelId, MessageId, limits};
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    /// Unsaved edits, kept when the message row re-renders mid-edit (new
    /// messages regroup the list, reactions arrive…).
    static EDIT_DRAFTS: RefCell<HashMap<MessageId, String>> = RefCell::new(HashMap::new());
}

#[component]
pub fn MessageEditor(channel: ChannelId, message: MessageId, initial: String) -> impl IntoView {
    let ctx = use_app();
    let draft = EDIT_DRAFTS
        .with(|d| d.borrow_mut().remove(&message))
        .unwrap_or_else(|| initial.clone());
    let ed = EditorHandle::new(draft);
    let guild = ctx.peek(|s| s.channel(channel).and_then(|c| c.guild_id));
    ed.set_resolver(chip_resolver(ctx, guild));
    let ac = Completion::new(ctx, ed, channel, guild, Signal::stored(false), None);
    let original = StoredValue::new(initial);

    on_cleanup(move || {
        // Still editing this message: the row is only being re-rendered.
        if ctx.ui.editing.try_get_untracked().flatten() == Some(message)
            && let Some(t) = ed.text.try_get_untracked()
        {
            EDIT_DRAFTS.with(|d| d.borrow_mut().insert(message, t));
        }
    });

    let cancel = move || {
        ctx.ui.editing.set(None);
        ctx.ui.focus_composer.update(|n| *n += 1);
    };
    let save = move || {
        let content = ed.get();
        if content.chars().count() > limits::MESSAGE_CONTENT_MAX {
            ctx.toaster.error(
                t!("chat.failed"),
                t!("composer.too_long", max = limits::MESSAGE_CONTENT_MAX),
            );
            return;
        }
        cancel();
        if content.trim().is_empty() || original.with_value(|o| *o == content) {
            return;
        }
        ctx.spawn("Couldn't edit message", move |c| async move {
            c.edit_message(channel, message, content).await.map(|_| ())
        });
    };

    let on_key = Callback::new(move |ev: web_sys::KeyboardEvent| -> bool {
        if ac.on_key(&ev, move |s| ac.insert(ed, &s)) {
            return true;
        }
        let primary = ev.ctrl_key() || ev.meta_key();
        match ev.key().as_str() {
            "Enter" if !ev.shift_key() && !ev.is_composing() => {
                let caret = ed.caret();
                if !primary && ed.text.with_untracked(|t| edit::in_code_block(t, caret)) {
                    return false;
                }
                ev.prevent_default();
                save();
                true
            }
            "Escape" => {
                ev.prevent_default();
                ev.stop_propagation();
                cancel();
                true
            }
            _ => false,
        }
    });
    let count = move || ed.text.with(|t| t.chars().count());

    view! {
        <div class="inline-edit xc-inline">
            <AutocompletePopup
                items=ac.items
                kind=ac.kind()
                active=ac.index
                on_pick=Callback::new(move |s| ac.insert(ed, &s))
            />
            <toolbar::FormatToolbar ed=ed/>
            <div class="xc-inline-box">
                <toolbar::CodeLangBar ed=ed/>
                <div class="xc-inline-row">
                    <RichEditor
                        handle=ed
                        placeholder=Signal::derive(|| t!("chat.editing").to_string())
                        label=Signal::derive(|| t!("chat.editing").to_string())
                        on_key=on_key
                        on_input=Callback::new(move |_| ac.reset())
                        autofocus=true
                    />
                    {move || logic::counter(count(), limits::MESSAGE_CONTENT_MAX, 500).map(|(left, over)| view! {
                        <span class=if over { "char-count over" } else { "char-count" } aria-live="polite"
                            title=t!("composer.counter", max = limits::MESSAGE_CONTENT_MAX)>
                            {left.to_string()}
                        </span>
                    })}
                </div>
            </div>
            <div class="hint">
                {t!("chat.edit_hint.escape")} " "
                <button type="button" class="btn-link" on:click=move |_| cancel()>{t!("chat.edit_hint.cancel")}</button>
                " • " {t!("chat.edit_hint.enter")} " "
                <button type="button" class="btn-link" on:click=move |_| save()>{t!("chat.edit_hint.save")}</button>
            </div>
        </div>
    }
}
