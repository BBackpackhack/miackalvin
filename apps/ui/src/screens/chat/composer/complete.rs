//! Autocomplete controller shared by the composer and the inline message
//! editor: the trigger token under the caret (`@` `#` `:` and, in the
//! composer, `/`), its suggestions, the highlighted entry and the
//! navigation keys.

use super::autocomplete::{self, Suggestion};
use super::editor::EditorHandle;
use crate::logic::composer::edit::{self, Edit};
use crate::logic::mentions::{Trigger, TriggerKind, active_trigger, apply_completion};
use crate::state::AppCtx;
use leptos::prelude::*;
use miackalvin_proto::models::ApplicationCommand;
use miackalvin_proto::{ChannelId, GuildId};

/// Slash commands of the guild being typed in (loaded lazily).
pub type CommandList = RwSignal<Option<(GuildId, Vec<ApplicationCommand>)>>;

#[derive(Clone, Copy)]
pub struct Completion {
    pub trigger: Memo<Option<Trigger>>,
    pub items: Memo<Vec<Suggestion>>,
    /// Highlighted suggestion.
    pub index: RwSignal<usize>,
    /// Esc closed the popup (until the next keystroke).
    pub dismissed: RwSignal<bool>,
}

impl Completion {
    /// `paused`: no completion while true (e.g. a command form is open).
    /// `commands`: `None` disables `/` commands (message edits).
    pub fn new(
        ctx: AppCtx,
        ed: EditorHandle,
        channel: ChannelId,
        guild: Option<GuildId>,
        paused: Signal<bool>,
        commands: Option<CommandList>,
    ) -> Self {
        let dismissed = RwSignal::new(false);
        let trigger = Memo::new(move |_| {
            if dismissed.get() || paused.get() {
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
                    .filter(|tr| commands.is_some() || tr.kind != TriggerKind::Command)
            })
        });
        let items = Memo::new(move |_| {
            let Some(tr) = trigger.get() else {
                return vec![];
            };
            let list = commands
                .and_then(|c| c.with(|c| c.as_ref().map(|(_, l)| l.clone())))
                .unwrap_or_default();
            autocomplete::suggestions(ctx, channel, guild, &tr, &list)
        });
        Self {
            trigger,
            items,
            index: RwSignal::new(0),
            dismissed,
        }
    }

    pub fn kind(&self) -> Signal<Option<TriggerKind>> {
        let trigger = self.trigger;
        Signal::derive(move || trigger.get().map(|t| t.kind))
    }

    /// Replace the trigger token with a (non-command) suggestion.
    pub fn insert(&self, ed: EditorHandle, s: &Suggestion) {
        let Some(tr) = self.trigger.get_untracked() else {
            return;
        };
        let (text, pos) = apply_completion(&ed.get(), &tr, &s.insert);
        self.index.set(0);
        ed.apply(Edit::caret(text, pos));
    }

    /// The user typed: show completions again, from the top.
    pub fn reset(&self) {
        self.dismissed.set(false);
        self.index.set(0);
    }

    /// ↑ / ↓ move, Tab / Enter pick (through `pick`), Esc closes the
    /// popup. Returns whether the key was handled.
    pub fn on_key(&self, ev: &web_sys::KeyboardEvent, pick: impl Fn(Suggestion)) -> bool {
        let list = self.items.get_untracked();
        if list.is_empty() {
            return false;
        }
        let n = list.len();
        let primary = ev.ctrl_key() || ev.meta_key();
        match ev.key().as_str() {
            "ArrowDown" => {
                ev.prevent_default();
                self.index.update(|i| *i = (*i + 1) % n);
                true
            }
            "ArrowUp" => {
                ev.prevent_default();
                self.index.update(|i| *i = (*i + n - 1) % n);
                true
            }
            "Tab" | "Enter" if !ev.shift_key() && !primary && !ev.is_composing() => {
                ev.prevent_default();
                let i = self.index.get_untracked().min(n - 1);
                pick(list[i].clone());
                true
            }
            "Escape" => {
                ev.prevent_default();
                ev.stop_propagation();
                self.dismissed.set(true);
                true
            }
            _ => false,
        }
    }
}
