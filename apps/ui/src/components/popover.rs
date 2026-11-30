//! Floating surfaces: popovers anchored at a point, context menus and
//! tooltips.

use super::icons::{Icon, IconName};
use leptos::prelude::*;

/// Clamp a popover of roughly `w`×`h` at (`x`, `y`) inside the viewport.
pub fn place(x: f64, y: f64, w: f64, h: f64) -> (f64, f64) {
    let (vw, vh) = web_sys::window()
        .map(|win| {
            (
                win.inner_width()
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(1280.0),
                win.inner_height()
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(800.0),
            )
        })
        .unwrap_or((1280.0, 800.0));
    let nx = x.min(vw - w - 8.0).max(8.0);
    let ny = if y + h + 8.0 > vh {
        (y - h).max(8.0)
    } else {
        y
    };
    (nx, ny)
}

/// A floating panel at viewport coordinates that closes on outside click
/// or Escape.
#[component]
pub fn Popover(
    x: f64,
    y: f64,
    #[prop(optional)] width: Option<f64>,
    #[prop(optional)] height_hint: Option<f64>,
    #[prop(into)] on_close: Callback<()>,
    #[prop(optional)] class: &'static str,
    children: Children,
) -> impl IntoView {
    let (px, py) = place(x, y, width.unwrap_or(220.0), height_hint.unwrap_or(240.0));
    let node = NodeRef::<leptos::html::Div>::new();
    let down = window_event_listener(leptos::ev::mousedown, move |ev| {
        let target = ev.target();
        let inside = node.get_untracked().is_some_and(|el| {
            target
                .as_ref()
                .and_then(|t| wasm_bindgen::JsCast::dyn_ref::<web_sys::Node>(t))
                .is_some_and(|t| el.contains(Some(t)))
        });
        if !inside {
            on_close.run(());
        }
    });
    let key = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" {
            on_close.run(());
        }
    });
    on_cleanup(move || {
        down.remove();
        key.remove();
    });
    let style = format!(
        "left:{px}px;top:{py}px;{}",
        width.map(|w| format!("width:{w}px;")).unwrap_or_default()
    );
    view! {
        <div class=format!("popover {class}") style=style node_ref=node role="dialog">
            {children()}
        </div>
    }
}

/// An entry of a context menu.
#[derive(Clone)]
pub enum MenuEntry {
    Item {
        label: String,
        icon: Option<IconName>,
        hint: Option<String>,
        danger: bool,
        action: Callback<()>,
    },
    Separator,
}

impl MenuEntry {
    pub fn item(
        label: impl Into<String>,
        icon: IconName,
        action: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::Item {
            label: label.into(),
            icon: Some(icon),
            hint: None,
            danger: false,
            action: Callback::new(move |_| action()),
        }
    }
    pub fn danger(
        label: impl Into<String>,
        icon: IconName,
        action: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::Item {
            label: label.into(),
            icon: Some(icon),
            hint: None,
            danger: true,
            action: Callback::new(move |_| action()),
        }
    }
}

/// Global context menu state (one at a time), rendered by [`ContextMenuHost`].
#[derive(Clone)]
pub struct ContextMenuState {
    pub x: f64,
    pub y: f64,
    pub entries: Vec<MenuEntry>,
}

/// Keyboard-navigable menu (↑/↓, Enter, Esc).
#[component]
pub fn Menu(entries: Vec<MenuEntry>, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let count = entries
        .iter()
        .filter(|e| matches!(e, MenuEntry::Item { .. }))
        .count();
    let focused = RwSignal::new(0usize);
    let actions: Vec<Callback<()>> = entries
        .iter()
        .filter_map(|e| match e {
            MenuEntry::Item { action, .. } => Some(*action),
            MenuEntry::Separator => None,
        })
        .collect();
    let actions = StoredValue::new(actions);
    let menu_ref = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some(el) = menu_ref.get() {
            let _ = el.focus();
        }
    });
    let mut idx = 0usize;
    let items = entries
        .into_iter()
        .map(|e| match e {
            MenuEntry::Separator => view! { <div class="menu-sep" role="separator"></div> }.into_any(),
            MenuEntry::Item {
                label,
                icon,
                hint,
                danger,
                action,
            } => {
                let i = idx;
                idx += 1;
                view! {
                    <button
                        type="button"
                        role="menuitem"
                        class=move || format!("menu-item{}{}", if danger { " danger" } else { "" }, if focused.get() == i { " focused" } else { "" })
                        on:mouseenter=move |_| focused.set(i)
                        on:click=move |_| {
                            action.run(());
                            on_close.run(());
                        }
                    >
                        {icon.map(|ic| view! { <Icon name=ic class="icon-sm"/> })}
                        <span>{label}</span>
                        {hint.map(|h| view! { <span class="menu-hint">{h}</span> })}
                    </button>
                }
                .into_any()
            }
        })
        .collect_view();
    view! {
        <div
            class="menu"
            role="menu"
            tabindex="-1"
            node_ref=menu_ref
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if count == 0 {
                    return;
                }
                match ev.key().as_str() {
                    "ArrowDown" => {
                        ev.prevent_default();
                        focused.update(|f| *f = (*f + 1) % count);
                    }
                    "ArrowUp" => {
                        ev.prevent_default();
                        focused.update(|f| *f = (*f + count - 1) % count);
                    }
                    "Enter" | " " => {
                        ev.prevent_default();
                        let i = focused.get_untracked();
                        if let Some(a) = actions.with_value(|a| a.get(i).copied()) {
                            a.run(());
                            on_close.run(());
                        }
                    }
                    _ => {}
                }
            }
        >
            {items}
        </div>
    }
}

/// Renders the active context menu from `state`.
#[component]
pub fn ContextMenuHost(state: RwSignal<Option<ContextMenuState>>) -> impl IntoView {
    move || {
        state.get().map(|s| {
            let close = Callback::new(move |_| state.set(None));
            let h = s.entries.len() as f64 * 36.0 + 12.0;
            view! {
                <Popover x=s.x y=s.y width=220.0 height_hint=h on_close=close>
                    <Menu entries=s.entries on_close=close/>
                </Popover>
            }
        })
    }
}

/// Wrap any content with a hover/focus tooltip (pure CSS).
#[component]
pub fn Tooltip(
    text: String,
    #[prop(optional)] position: Option<&'static str>,
    children: Children,
) -> impl IntoView {
    view! {
        <span data-tooltip=text data-tooltip-pos=position style="display:inline-flex">
            {children()}
        </span>
    }
}
