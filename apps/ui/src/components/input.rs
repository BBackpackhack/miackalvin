//! Text inputs, text areas and selects with labels, hints and errors.

use super::icons::{Icon, IconName};
use leptos::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Unique DOM id for label/aria wiring.
pub fn unique_id(prefix: &str) -> String {
    format!("{prefix}-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed))
}

/// Labelled single-line input bound to a signal.
#[component]
pub fn Input(
    #[prop(into)] value: RwSignal<String>,
    #[prop(optional)] label: Option<&'static str>,
    #[prop(optional, into)] placeholder: Option<String>,
    #[prop(optional)] kind: Option<&'static str>,
    #[prop(optional)] autocomplete: Option<&'static str>,
    #[prop(optional, into)] hint: Option<String>,
    #[prop(optional, into)] error: Signal<Option<String>>,
    #[prop(optional)] icon: Option<IconName>,
    #[prop(optional)] required: bool,
    #[prop(optional)] autofocus: bool,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] maxlength: Option<usize>,
    #[prop(optional)] class: &'static str,
    #[prop(optional)] input_class: &'static str,
    #[prop(optional, into)] on_enter: Option<Callback<()>>,
    #[prop(optional)] node_ref: Option<NodeRef<leptos::html::Input>>,
) -> impl IntoView {
    let id = unique_id("in");
    let hint_id = format!("{id}-hint");
    let err_id = format!("{id}-err");
    let has_hint = hint.is_some();
    let node_ref = node_ref.unwrap_or_default();
    let input_cls = if input_class.is_empty() {
        "input".to_string()
    } else {
        format!("input {input_class}")
    };
    if autofocus {
        Effect::new(move |_| {
            if let Some(el) = node_ref.get() {
                let _ = el.focus();
            }
        });
    }
    let described = {
        let hint_id = hint_id.clone();
        let err_id = err_id.clone();
        move || {
            if error.get().is_some() {
                Some(err_id.clone())
            } else if has_hint {
                Some(hint_id.clone())
            } else {
                None
            }
        }
    };
    view! {
        <div class=move || format!("field {class}{}", if error.get().is_some() { " has-error" } else { "" })>
            {label.map(|l| {
                let id = id.clone();
                view! {
                    <label class="field-label" for=id>
                        {l}
                        {required.then(|| view! { <span class="req" aria-hidden="true">"*"</span> })}
                    </label>
                }
            })}
            <div class="input-wrap">
                {icon.map(|i| view! { <Icon name=i class="icon-sm"/> })}
                <input
                    id=id.clone()
                    node_ref=node_ref
                    class=input_cls
                    type=kind.unwrap_or("text")
                    placeholder=placeholder
                    autocomplete=autocomplete
                    required=required
                    maxlength=maxlength.map(|m| m.to_string())
                    disabled=move || disabled.get()
                    aria-invalid=move || if error.get().is_some() { "true" } else { "false" }
                    aria-describedby=described
                    prop:value=move || value.get()
                    on:input=move |ev| value.set(event_target_value(&ev))
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        if ev.key() == "Enter"
                            && !ev.is_composing()
                            && let Some(cb) = on_enter
                        {
                            ev.prevent_default();
                            cb.run(());
                        }
                    }
                />
            </div>
            {move || match error.get() {
                Some(e) => view! { <div class="field-error" id=err_id.clone() role="alert">{e}</div> }.into_any(),
                None => match hint.clone() {
                    Some(h) => view! { <div class="field-hint" id=hint_id.clone()>{h}</div> }.into_any(),
                    None => ().into_any(),
                },
            }}
        </div>
    }
}

/// Multi-line input; optionally grows with its content.
#[component]
pub fn TextArea(
    #[prop(into)] value: RwSignal<String>,
    #[prop(optional)] label: Option<&'static str>,
    #[prop(optional, into)] placeholder: Option<String>,
    #[prop(optional, into)] hint: Option<String>,
    #[prop(optional)] maxlength: Option<usize>,
    #[prop(optional)] rows: Option<u32>,
    #[prop(optional)] auto_grow: bool,
) -> impl IntoView {
    let id = unique_id("ta");
    let node_ref = NodeRef::<leptos::html::Textarea>::new();
    let grow = move || {
        if auto_grow && let Some(el) = node_ref.get() {
            let style = web_sys::HtmlElement::style(&el);
            let _ = style.set_property("height", "auto");
            let _ = style.set_property("height", &format!("{}px", el.scroll_height() + 2));
        }
    };
    let count = move || value.with(|v| v.chars().count());
    view! {
        <div class="field">
            {label.map(|l| {
                let id = id.clone();
                view! { <label class="field-label" for=id>{l}</label> }
            })}
            <textarea
                id=id
                node_ref=node_ref
                class="textarea"
                rows=rows.unwrap_or(3).to_string()
                placeholder=placeholder
                maxlength=maxlength.map(|m| m.to_string())
                prop:value=move || value.get()
                on:input=move |ev| {
                    value.set(event_target_value(&ev));
                    grow();
                }
            ></textarea>
            <div class="row">
                {hint.map(|h| view! { <div class="field-hint grow">{h}</div> })}
                {maxlength.map(|m| view! {
                    <div class="field-hint" style="margin-left:auto">{move || format!("{}/{m}", count())}</div>
                })}
            </div>
        </div>
    }
}

/// Native `<select>` styled to match.
#[component]
pub fn Select(
    #[prop(into)] value: Signal<String>,
    #[prop(into)] on_change: Callback<String>,
    options: Vec<(String, String)>,
    #[prop(optional)] label: Option<&'static str>,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    let id = unique_id("sel");
    view! {
        <div class="field">
            {label.map(|l| {
                let id = id.clone();
                view! { <label class="field-label" for=id>{l}</label> }
            })}
            <select
                id=id
                class="select"
                disabled=move || disabled.get()
                on:change=move |ev| on_change.run(event_target_value(&ev))
            >
                {options
                    .into_iter()
                    .map(|(v, label)| {
                        let v2 = v.clone();
                        view! { <option value=v selected=move || value.get() == v2>{label}</option> }
                    })
                    .collect_view()}
            </select>
        </div>
    }
}
