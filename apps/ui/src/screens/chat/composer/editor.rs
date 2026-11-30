//! The `contenteditable` controller.
//!
//! The markdown string in [`EditorHandle::text`] is the source of truth.
//! Plain typing is left to the browser (so IME, spellcheck and autocorrect
//! keep working); after every `input` the DOM is read back into markdown
//! and re-rendered from the parsed model, restoring the caret by byte
//! offset. Everything structural — Enter, paste, drop, formatting, undo —
//! is intercepted and applied to the string instead, so the browser never
//! inserts its own markup (pasted HTML in particular never reaches the DOM).

use super::dom::{self, ChipView, Layout};
use crate::logic::composer::edit::{self, Edit};
use crate::logic::composer::markdown::{Chip, Doc};
use leptos::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::Closure;

type Resolver = Rc<dyn Fn(&Chip) -> ChipView>;

const HISTORY_MAX: usize = 200;
const COALESCE_MS: f64 = 900.0;

#[derive(Clone, Debug, Default)]
struct History {
    stack: Vec<(String, usize, usize)>,
    idx: usize,
    last_ms: f64,
}

impl History {
    fn new(text: &str) -> Self {
        Self {
            stack: vec![(text.to_string(), text.len(), text.len())],
            idx: 0,
            last_ms: 0.0,
        }
    }

    fn record(&mut self, text: &str, a: usize, f: usize, coalesce: bool) {
        let now = js_sys::Date::now();
        if self.stack.get(self.idx).is_some_and(|s| s.0 == text) {
            return;
        }
        self.stack.truncate(self.idx + 1);
        if coalesce && self.idx > 0 && now - self.last_ms < COALESCE_MS {
            self.stack[self.idx] = (text.to_string(), a, f);
        } else {
            self.stack.push((text.to_string(), a, f));
            if self.stack.len() > HISTORY_MAX {
                self.stack.remove(0);
            }
            self.idx = self.stack.len() - 1;
        }
        self.last_ms = if coalesce { now } else { 0.0 };
    }
}

/// Handle to one editor instance (Copy; create with [`EditorHandle::new`]).
#[derive(Clone, Copy)]
pub struct EditorHandle {
    /// Markdown source.
    pub text: RwSignal<String>,
    /// Selection as (anchor, focus) byte offsets.
    pub sel: RwSignal<(usize, usize)>,
    pub focused: RwSignal<bool>,
    root: NodeRef<leptos::html::Div>,
    layout: StoredValue<Option<Layout>, LocalStorage>,
    resolver: StoredValue<Option<Resolver>, LocalStorage>,
    history: StoredValue<History>,
    composing: StoredValue<bool>,
}

impl EditorHandle {
    pub fn new(initial: String) -> Self {
        let len = initial.len();
        Self {
            history: StoredValue::new(History::new(&initial)),
            text: RwSignal::new(initial),
            sel: RwSignal::new((len, len)),
            focused: RwSignal::new(false),
            root: NodeRef::new(),
            layout: StoredValue::new_local(None),
            resolver: StoredValue::new_local(None),
            composing: StoredValue::new(false),
        }
    }

    /// How chips (`<@id>`, `<:name:id>`…) are displayed.
    pub fn set_resolver(&self, f: impl Fn(&Chip) -> ChipView + 'static) {
        self.resolver.set_value(Some(Rc::new(f)));
    }

    pub fn get(&self) -> String {
        self.text.get_untracked()
    }

    /// Ordered selection (start, end).
    pub fn selection(&self) -> (usize, usize) {
        let (a, f) = self.sel.get_untracked();
        (a.min(f), a.max(f))
    }

    pub fn caret(&self) -> usize {
        self.sel.get_untracked().1
    }

    fn render(&self, restore: bool) {
        let (Some(root), Some(doc)) = (self.root.get_untracked(), crate::platform::document())
        else {
            return;
        };
        let text = self.text.get_untracked();
        let model = Doc::parse(&text);
        let resolver = self.resolver.with_value(|r| r.clone());
        let fallback = |c: &Chip| ChipView {
            label: c.markdown(),
            class: "",
            img: None,
        };
        let layout = match &resolver {
            Some(r) => dom::render(&doc, &root, &model, r.as_ref()),
            None => dom::render(&doc, &root, &model, &fallback),
        };
        if restore {
            let (a, f) = self.sel.get_untracked();
            let (a, f) = (edit::clamp(&text, a), edit::clamp(&text, f));
            if let (Some(am), Some(fm)) = (layout.locate(a), layout.locate(f)) {
                dom::set_selection(&am, &fm);
            }
        }
        self.layout.set_value(Some(layout));
    }

    fn set_all(&self, text: String, a: usize, f: usize, coalesce: bool, focus: bool) {
        self.history
            .update_value(|h| h.record(&text, a, f, coalesce));
        self.text.set(text);
        self.sel.set((a, f));
        if focus && let Some(r) = self.root.get_untracked() {
            let _ = r.focus();
        }
        self.render(focus || self.focused.get_untracked());
    }

    /// Apply a programmatic edit and focus the editor.
    pub fn apply(&self, e: Edit) {
        self.set_all(e.text, e.start, e.end, false, true);
    }

    /// Replace the selection with `s`.
    pub fn insert(&self, s: &str) {
        let (a, b) = self.selection();
        self.apply(edit::replace(&self.get(), a, b, s));
    }

    /// Replace the whole content without focusing (drafts, edits).
    pub fn set_content(&self, text: String) {
        let len = text.len();
        self.set_all(text, len, len, false, false);
    }

    /// Empty the editor and its history (after sending).
    pub fn clear(&self) {
        self.history.set_value(History::new(""));
        self.text.set(String::new());
        self.sel.set((0, 0));
        self.render(self.focused.get_untracked());
    }

    pub fn focus(&self) {
        if let Some(r) = self.root.get_untracked() {
            let _ = r.focus();
            self.render(true);
        }
    }

    pub fn undo(&self) {
        self.step_history(-1);
    }

    pub fn redo(&self) {
        self.step_history(1);
    }

    fn step_history(&self, d: isize) {
        let entry = self.history.try_update_value(|h| {
            let next = h.idx as isize + d;
            if next < 0 || next as usize >= h.stack.len() {
                return None;
            }
            h.idx = next as usize;
            h.last_ms = 0.0;
            h.stack.get(h.idx).cloned()
        });
        if let Some(Some((t, a, f))) = entry {
            self.text.set(t);
            self.sel.set((a, f));
            self.render(true);
        }
    }

    /// Read the DOM after the browser edited it.
    fn sync_from_dom(&self) {
        let Some(root) = self.root.get_untracked() else {
            return;
        };
        let marks = dom::selection_marks(&root);
        let (text, a, f) = dom::read(
            &root,
            marks.as_ref().map(|m| m.0.clone()),
            marks.map(|m| m.1),
        );
        let a = a.unwrap_or(text.len());
        let f = f.unwrap_or(a);
        if text != self.text.get_untracked() {
            self.history.update_value(|h| h.record(&text, a, f, true));
            self.text.set(text);
        }
        self.sel.set((a, f));
        if !self.composing.get_value() {
            self.render(true);
        }
    }

    fn sync_selection(&self) {
        if self.composing.get_value() {
            return;
        }
        let Some(root) = self.root.get_untracked() else {
            return;
        };
        if let Some((am, fm)) = dom::selection_marks(&root) {
            let (text, a, f) = dom::read(&root, Some(am), Some(fm));
            let a = a.unwrap_or(text.len());
            let sel = (a, f.unwrap_or(a));
            if self.sel.get_untracked() != sel {
                self.sel.set(sel);
            }
        }
    }

    /// Viewport rect of a non-collapsed selection inside the editor.
    pub fn selection_rect(&self) -> Option<web_sys::DomRect> {
        let (a, b) = self.selection();
        if a == b || !self.focused.get_untracked() {
            return None;
        }
        dom::selection_rect()
    }

    /// Toggle an inline delimiter on the selection.
    pub fn toggle(&self, delim: &str) {
        let (a, b) = self.selection();
        let e = if delim == "`" {
            edit::toggle_code(&self.get(), a, b)
        } else {
            edit::toggle_inline(&self.get(), a, b, delim)
        };
        self.apply(e);
    }

    pub fn toggle_prefix(&self, prefix: &str) {
        let (a, b) = self.selection();
        self.apply(edit::toggle_line_prefix(&self.get(), a, b, prefix));
    }
}

// ── document listeners (selectionchange isn't seen by window listeners) ──

thread_local! {
    static LISTENERS: RefCell<HashMap<u64, (String, js_sys::Function)>> = RefCell::new(HashMap::new());
}

fn document_listener(name: &str, cb: impl Fn() + 'static) -> Option<u64> {
    let doc = crate::platform::document()?;
    let f: js_sys::Function = Closure::<dyn Fn()>::new(cb)
        .into_js_value()
        .unchecked_into();
    doc.add_event_listener_with_callback(name, &f).ok()?;
    let id = (js_sys::Math::random() * 9.0e15) as u64;
    LISTENERS.with(|l| l.borrow_mut().insert(id, (name.to_string(), f)));
    Some(id)
}

fn remove_listener(id: u64) {
    if let Some((name, f)) = LISTENERS.with(|l| l.borrow_mut().remove(&id))
        && let Some(doc) = crate::platform::document()
    {
        let _ = doc.remove_event_listener_with_callback(&name, &f);
    }
}

/// Plain text from the clipboard / a drop, normalised (no HTML is ever read).
fn plain_text(dt: &web_sys::DataTransfer) -> Option<String> {
    let t = dt.get_data("text/plain").ok()?;
    let t = t.replace("\r\n", "\n").replace('\r', "\n");
    let t: String = t
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect();
    (!t.is_empty()).then_some(t)
}

fn files_of(dt: &web_sys::DataTransfer) -> Vec<web_sys::File> {
    dt.files()
        .map(|l| (0..l.length()).filter_map(|i| l.get(i)).collect())
        .unwrap_or_default()
}

#[component]
pub fn RichEditor(
    handle: EditorHandle,
    #[prop(into)] placeholder: Signal<String>,
    #[prop(into)] label: Signal<String>,
    #[prop(optional, into)] disabled: Signal<bool>,
    /// Called first on every keydown; return `true` when handled.
    #[prop(into)]
    on_key: Callback<web_sys::KeyboardEvent, bool>,
    /// Files pasted into the editor.
    #[prop(optional, into)]
    on_files: Option<Callback<Vec<web_sys::File>>>,
    /// After every content change made by the user.
    #[prop(optional, into)]
    on_input: Option<Callback<()>>,
    #[prop(optional)] class: &'static str,
    /// Focus once mounted (caret where the handle's selection is).
    #[prop(optional)]
    autofocus: bool,
) -> impl IntoView {
    let root = handle.root;
    Effect::new(move |_| {
        if root.get().is_some() {
            handle.render(false);
            if autofocus {
                handle.focus();
            }
        }
    });
    let listener = document_listener("selectionchange", move || {
        if handle.focused.get_untracked() {
            handle.sync_selection();
        }
    });
    on_cleanup(move || {
        if let Some(id) = listener {
            remove_listener(id);
        }
    });

    let changed = move || {
        if let Some(cb) = on_input {
            cb.run(());
        }
    };

    let on_beforeinput = move |ev: web_sys::InputEvent| {
        handle.sync_selection();
        let kind = ev.input_type();
        match kind.as_str() {
            "insertParagraph" | "insertLineBreak" => {
                ev.prevent_default();
                let (a, b) = handle.selection();
                handle.apply(edit::newline(&handle.get(), a, b));
                changed();
            }
            "historyUndo" => {
                ev.prevent_default();
                handle.undo();
                changed();
            }
            "historyRedo" => {
                ev.prevent_default();
                handle.redo();
                changed();
            }
            k if k.starts_with("format") => ev.prevent_default(),
            "insertFromPaste"
            | "insertFromDrop"
            | "insertFromYank"
            | "insertFromPasteAsQuotation" => {
                // Handled by the paste / drop listeners as plain text.
                ev.prevent_default();
            }
            "deleteContentBackward" | "deleteContentForward" => {
                let (a, b) = handle.selection();
                if a == b {
                    let t = handle.get();
                    let range = if kind == "deleteContentBackward" {
                        edit::atomic_before(&t, a).map(|s| (s, a))
                    } else {
                        edit::atomic_after(&t, a).map(|e| (a, e))
                    };
                    if let Some((s, e)) = range {
                        ev.prevent_default();
                        handle.apply(edit::replace(&t, s, e, ""));
                        changed();
                    }
                }
            }
            _ => {}
        }
    };

    let on_keydown = move |ev: web_sys::KeyboardEvent| {
        handle.sync_selection();
        if on_key.run(ev.clone()) || ev.default_prevented() {
            return;
        }
        let primary = ev.ctrl_key() || ev.meta_key();
        let key = ev.key();
        if primary && !ev.alt_key() {
            let delim = match key.to_lowercase().as_str() {
                "b" if !ev.shift_key() => Some("**"),
                "i" if !ev.shift_key() => Some("*"),
                "u" if !ev.shift_key() => Some("__"),
                "e" if !ev.shift_key() => Some("`"),
                "x" if ev.shift_key() => Some("~~"),
                "s" if ev.shift_key() => Some("||"),
                _ => None,
            };
            if let Some(d) = delim {
                ev.prevent_default();
                handle.toggle(d);
                changed();
                return;
            }
            match key.as_str() {
                "z" | "Z" => {
                    ev.prevent_default();
                    if ev.shift_key() {
                        handle.redo();
                    } else {
                        handle.undo();
                    }
                    changed();
                    return;
                }
                "y" | "Y" => {
                    ev.prevent_default();
                    handle.redo();
                    changed();
                    return;
                }
                _ => {}
            }
        }
        if key == "Enter" && !ev.is_composing() {
            ev.prevent_default();
            let (a, b) = handle.selection();
            handle.apply(edit::newline(&handle.get(), a, b));
            changed();
        }
    };

    let on_paste = move |ev: web_sys::ClipboardEvent| {
        ev.prevent_default();
        handle.sync_selection();
        let Some(dt) = ev.clipboard_data() else {
            return;
        };
        let files = files_of(&dt);
        if !files.is_empty() {
            if let Some(cb) = on_files {
                cb.run(files);
            }
            return;
        }
        if let Some(t) = plain_text(&dt) {
            handle.insert(&t);
            changed();
        }
    };

    let on_copy_cut = move |ev: web_sys::ClipboardEvent, cut: bool| {
        handle.sync_selection();
        let (a, b) = handle.selection();
        if a == b {
            return;
        }
        let Some(dt) = ev.clipboard_data() else {
            return;
        };
        ev.prevent_default();
        let t = handle.get();
        let _ = dt.set_data("text/plain", &t[edit::clamp(&t, a)..edit::clamp(&t, b)]);
        if cut {
            handle.apply(edit::replace(&t, a, b, ""));
            changed();
        }
    };

    let on_drop = move |ev: web_sys::DragEvent| {
        let Some(dt) = ev.data_transfer() else { return };
        // Files bubble up to the chat view's drop zone (uploads).
        if !files_of(&dt).is_empty() {
            return;
        }
        ev.prevent_default();
        if let Some(t) = plain_text(&dt) {
            handle.insert(&t);
            changed();
        }
    };

    view! {
        <div
            node_ref=root
            class=move || format!(
                "ce-root{}{}{}",
                if handle.text.with(String::is_empty) { " is-empty" } else { "" },
                if disabled.get() { " is-disabled" } else { "" },
                if class.is_empty() { String::new() } else { format!(" {class}") },
            )
            role="textbox"
            aria-multiline="true"
            aria-label=move || label.get()
            aria-placeholder=move || placeholder.get()
            aria-disabled=move || disabled.get().then_some("true")
            data-placeholder=move || placeholder.get()
            contenteditable=move || if disabled.get() { "false" } else { "true" }
            spellcheck="true"
            autocapitalize="sentences"
            translate="no"
            tabindex="0"
            on:beforeinput=on_beforeinput
            on:input=move |ev: web_sys::Event| {
                let composing = ev.dyn_ref::<web_sys::InputEvent>().is_some_and(|e| e.is_composing());
                if !composing {
                    handle.composing.set_value(false);
                }
                handle.sync_from_dom();
                changed();
            }
            on:compositionstart=move |_| handle.composing.set_value(true)
            on:compositionend=move |_| {
                handle.composing.set_value(false);
                handle.sync_from_dom();
                changed();
            }
            on:keydown=on_keydown
            on:paste=on_paste
            on:copy=move |ev| on_copy_cut(ev, false)
            on:cut=move |ev| on_copy_cut(ev, true)
            on:drop=on_drop
            on:focus=move |_| handle.focused.set(true)
            on:blur=move |_| handle.focused.set(false)
            on:mouseup=move |_| handle.sync_selection()
        ></div>
    }
}
