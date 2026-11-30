//! Modal dialog with focus trap, Escape to close, backdrop click and focus
//! restoration.

use super::icons::IconName;
use super::{IconButton, input::unique_id};
use leptos::prelude::*;
use wasm_bindgen::JsCast;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModalSize {
    Sm,
    #[default]
    Md,
    Lg,
    Xl,
}

const FOCUSABLE: &str = "button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), \
                         textarea:not([disabled]), [tabindex]:not([tabindex='-1'])";

pub(crate) fn focusables(root: &web_sys::Element) -> Vec<web_sys::HtmlElement> {
    let Ok(list) = root.query_selector_all(FOCUSABLE) else {
        return vec![];
    };
    (0..list.length())
        .filter_map(|i| list.item(i))
        .filter_map(|n| n.dyn_into::<web_sys::HtmlElement>().ok())
        .filter(|e| e.offset_parent().is_some())
        .collect()
}

/// Keep Tab / Shift+Tab inside `root`.
pub(crate) fn trap_tab(root: &web_sys::Element, ev: &web_sys::KeyboardEvent) {
    if ev.key() != "Tab" {
        return;
    }
    let items = focusables(root);
    let (Some(first), Some(last)) = (items.first(), items.last()) else {
        ev.prevent_default();
        return;
    };
    let active = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.active_element());
    let active_is = |e: &web_sys::HtmlElement| {
        active
            .as_ref()
            .is_some_and(|a| a == e.unchecked_ref::<web_sys::Element>())
    };
    let inside = active.as_ref().is_some_and(|a| root.contains(Some(a)));
    if ev.shift_key() && (active_is(first) || !inside) {
        ev.prevent_default();
        let _ = last.focus();
    } else if !ev.shift_key() && (active_is(last) || !inside) {
        ev.prevent_default();
        let _ = first.focus();
    }
}

#[component]
pub fn Modal(
    #[prop(into)] on_close: Callback<()>,
    #[prop(optional)] size: ModalSize,
    #[prop(optional, into)] title: Option<String>,
    #[prop(optional, into)] subtitle: Option<String>,
    #[prop(optional)] class: &'static str,
    #[prop(optional)] hide_close: bool,
    /// Don't close when clicking the backdrop (forms with unsaved input).
    #[prop(optional)]
    sticky: bool,
    children: Children,
) -> impl IntoView {
    let node = NodeRef::<leptos::html::Div>::new();
    let title_id = unique_id("dlg");
    let size_cls = match size {
        ModalSize::Sm => "modal modal-sm",
        ModalSize::Md => "modal",
        ModalSize::Lg => "modal modal-lg",
        ModalSize::Xl => "modal modal-xl",
    };
    let cls = format!("{size_cls} {class}");

    // Remember what had focus, focus the first control, restore on close.
    let previous = StoredValue::new_local(
        web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()),
    );
    Effect::new(move |_| {
        if let Some(el) = node.get() {
            let el: web_sys::Element = el.into();
            let items = focusables(&el);
            // Prefer the first text field, else the first control.
            let target = items
                .iter()
                .find(|e| matches!(e.tag_name().as_str(), "INPUT" | "TEXTAREA"))
                .or_else(|| {
                    items
                        .iter()
                        .find(|e| !e.class_list().contains("modal-close"))
                })
                .cloned();
            if let Some(t) = target {
                let _ = t.focus();
            }
        }
    });
    on_cleanup(move || {
        if let Some(Some(p)) = previous.try_get_value() {
            let _ = p.focus();
        }
    });

    let labelled = title.as_ref().map(|_| title_id.clone());
    view! {
        <div
            class="modal-backdrop"
            on:mousedown=move |ev| {
                if !sticky && ev.target() == ev.current_target() {
                    on_close.run(());
                }
            }
        >
            <div
                class=cls
                node_ref=node
                role="dialog"
                aria-modal="true"
                aria-labelledby=labelled
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    if ev.key() == "Escape" {
                        ev.stop_propagation();
                        on_close.run(());
                        return;
                    }
                    if let Some(el) = node.get() {
                        trap_tab(&el.into(), &ev);
                    }
                }
            >
                {title.map(|t| view! {
                    <div class="modal-header">
                        <div class="grow">
                            <h2 id=title_id.clone()>{t}</h2>
                            {subtitle.map(|s| view! { <p class="modal-subtitle">{s}</p> })}
                        </div>
                    </div>
                })}
                {(!hide_close).then(|| view! {
                    <IconButton
                        icon=IconName::X
                        label="Close"
                        no_tooltip=true
                        class="modal-close"
                        on_click=move |_| on_close.run(())
                    />
                })}
                {children()}
            </div>
        </div>
    }
}

/// Simple confirm dialog.
#[component]
pub fn ConfirmDialog(
    title: String,
    body: String,
    confirm_label: String,
    #[prop(optional)] danger: bool,
    #[prop(into)] on_confirm: Callback<()>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    use super::{Button, Variant};
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=title>
            <div class="modal-body"><p class="muted">{body}</p></div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{crate::t!("common.cancel")}</Button>
                <Button
                    variant=if danger { Variant::Danger } else { Variant::Primary }
                    on_click=move |_| {
                        on_confirm.run(());
                        on_close.run(());
                    }
                >
                    {confirm_label}
                </Button>
            </div>
        </Modal>
    }
}
