//! Floating formatting toolbar over a selection, and the code block
//! language bar.

use super::editor::EditorHandle;
use crate::logic::composer::edit::{self, CODE_LANGS};
use crate::screens::pickers::{XButton, XIconName};
use crate::t;
use leptos::prelude::*;

const ACTIONS: &[(XIconName, &str, &str)] = &[
    (XIconName::Bold, "composer.fmt.bold", "**"),
    (XIconName::Italic, "composer.fmt.italic", "*"),
    (XIconName::Underline, "composer.fmt.underline", "__"),
    (XIconName::Strike, "composer.fmt.strike", "~~"),
    (XIconName::Spoiler, "composer.fmt.spoiler", "||"),
    (XIconName::Code, "composer.fmt.code", "`"),
];

fn label(key: &str) -> &'static str {
    match key {
        "composer.fmt.bold" => t!("composer.fmt.bold"),
        "composer.fmt.italic" => t!("composer.fmt.italic"),
        "composer.fmt.underline" => t!("composer.fmt.underline"),
        "composer.fmt.strike" => t!("composer.fmt.strike"),
        "composer.fmt.spoiler" => t!("composer.fmt.spoiler"),
        _ => t!("composer.fmt.code"),
    }
}

#[component]
pub fn FormatToolbar(ed: EditorHandle) -> impl IntoView {
    let link_mode = RwSignal::new(false);
    let link_url = RwSignal::new(String::new());
    let saved_sel = StoredValue::new((0usize, 0usize));
    let last_pos = StoredValue::new((0.0f64, 0.0f64));
    let link_input = NodeRef::<leptos::html::Input>::new();
    let pos = move || -> Option<(f64, f64)> {
        ed.sel.track();
        ed.text.track();
        if link_mode.get() {
            return Some(last_pos.get_value());
        }
        if !ed.focused.get() {
            return None;
        }
        let r = ed.selection_rect()?;
        let p = (r.left() + r.width() / 2.0, r.top());
        last_pos.set_value(p);
        Some(p)
    };
    let apply_link = move || {
        let url = link_url.get_untracked().trim().to_string();
        link_mode.set(false);
        link_url.set(String::new());
        let (a, b) = saved_sel.get_value();
        let ok = (url.starts_with("https://") || url.starts_with("http://"))
            && !url.contains(char::is_whitespace)
            && !url.contains(')');
        if ok {
            ed.apply(edit::link(&ed.get(), a, b, &url));
        } else {
            ed.focus();
        }
    };
    view! {
        {move || pos().map(|(x, y)| {
            let style = format!("left:{x:.0}px;top:{y:.0}px");
            view! {
                <div class="xc-toolbar" style=style role="toolbar" aria-label=t!("composer.fmt.toolbar")
                    on:mousedown=|ev: web_sys::MouseEvent| {
                        let is_input = ev.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlInputElement>(t).ok()).is_some();
                        if !is_input { ev.prevent_default(); }
                    }
                >
                    <Show when=move || !link_mode.get() fallback=move || view! {
                        <input
                            node_ref=link_input
                            class="xc-link-input"
                            type="url"
                            placeholder="https://"
                            aria-label=t!("composer.fmt.link_url")
                            prop:value=move || link_url.get()
                            on:input=move |ev| link_url.set(event_target_value(&ev))
                            on:keydown=move |ev: web_sys::KeyboardEvent| match ev.key().as_str() {
                                "Enter" => { ev.prevent_default(); apply_link(); }
                                "Escape" => { ev.prevent_default(); ev.stop_propagation(); link_mode.set(false); ed.focus(); }
                                _ => {}
                            }
                            on:blur=move |_| link_mode.set(false)
                        />
                        <XButton icon=XIconName::Check label=t!("composer.fmt.link_apply") small=true keep_focus=true on_click=move |_| apply_link()/>
                    }>
                        {ACTIONS.iter().map(|(icon, key, delim)| {
                            let delim = *delim;
                            let active = Signal::derive(move || {
                                let (a, b) = { let s = ed.sel.get(); (s.0.min(s.1), s.0.max(s.1)) };
                                ed.text.with(|t| edit::is_wrapped(t, a, b, delim))
                            });
                            view! {
                                <XButton icon=*icon label=label(key) small=true keep_focus=true active=active
                                    on_click=move |_| ed.toggle(delim)/>
                            }
                        }).collect_view()}
                        <span class="xc-toolbar-sep" aria-hidden="true"></span>
                        <XButton icon=XIconName::Link label=t!("composer.fmt.link") small=true keep_focus=true
                            on_click=move |_| {
                                saved_sel.set_value(ed.selection());
                                link_mode.set(true);
                                request_animation_frame(move || if let Some(i) = link_input.get_untracked() { let _ = i.focus(); });
                            }/>
                        <XButton icon=XIconName::Quote label=t!("composer.fmt.quote") small=true keep_focus=true
                            on_click=move |_| ed.toggle_prefix("> ")/>
                    </Show>
                </div>
            }
        })}
    }
}

/// Language picker shown while the caret is inside a fenced code block.
#[component]
pub fn CodeLangBar(ed: EditorHandle) -> impl IntoView {
    let block = move || {
        let caret = ed.sel.get().1;
        ed.text.with(|t| edit::code_block_at(t, caret))
    };
    view! {
        {move || block().map(|b| {
            let cur = b.lang.clone();
            let known = CODE_LANGS.iter().any(|(id, _)| *id == cur);
            view! {
                <div class="xc-langbar">
                    <span class="faint">{t!("composer.code.block")}</span>
                    <label class="xc-langbar-pick">
                        <span>{t!("composer.code.language")}</span>
                        <select class="select" aria-label=t!("composer.code.language")
                            on:change=move |ev| {
                                let lang = event_target_value(&ev);
                                let text = ed.get();
                                if let Some(b) = edit::code_block_at(&text, ed.caret()) {
                                    ed.apply(edit::set_code_lang(&text, &b, &lang, ed.caret()));
                                }
                            }
                        >
                            {(!known).then(|| view! { <option value=cur.clone() selected=true>{cur.clone()}</option> })}
                            {CODE_LANGS.iter().map(|(id, name)| view! {
                                <option value=*id selected=*id == b.lang>{*name}</option>
                            }).collect_view()}
                        </select>
                    </label>
                </div>
            }
        })}
    }
}
