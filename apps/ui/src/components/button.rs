//! Buttons.

use super::icons::{Icon, IconName};
use leptos::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variant {
    #[default]
    Primary,
    Secondary,
    Ghost,
    Danger,
    DangerGhost,
    Link,
}

impl Variant {
    fn class(self) -> &'static str {
        match self {
            Self::Primary => "btn-primary",
            Self::Secondary => "btn-secondary",
            Self::Ghost => "btn-ghost",
            Self::Danger => "btn-danger",
            Self::DangerGhost => "btn-danger-ghost",
            Self::Link => "btn-link",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Size {
    Sm,
    #[default]
    Md,
    Lg,
}

/// Text button. `loading` shows a spinner and disables it.
#[component]
pub fn Button(
    #[prop(optional)] variant: Variant,
    #[prop(optional)] size: Size,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional, into)] loading: Signal<bool>,
    /// Full width.
    #[prop(optional)]
    block: bool,
    /// `type="submit"` (inside forms).
    #[prop(optional)]
    submit: bool,
    #[prop(optional)] icon: Option<IconName>,
    #[prop(optional)] class: &'static str,
    #[prop(optional, into)] on_click: Option<Callback<web_sys::MouseEvent>>,
    children: Children,
) -> impl IntoView {
    let size_cls = match size {
        Size::Sm => " btn-sm",
        Size::Md => "",
        Size::Lg => " btn-lg",
    };
    let cls = format!(
        "btn {}{}{}{}",
        variant.class(),
        size_cls,
        if block { " btn-block" } else { "" },
        if class.is_empty() {
            String::new()
        } else {
            format!(" {class}")
        }
    );
    view! {
        <button
            type=if submit { "submit" } else { "button" }
            class=cls
            disabled=move || disabled.get() || loading.get()
            aria-busy=move || if loading.get() { "true" } else { "false" }
            on:click=move |ev| {
                if let Some(cb) = on_click {
                    cb.run(ev);
                }
            }
        >
            {move || loading.get().then(|| view! { <span class="spinner" aria-hidden="true"></span> })}
            {icon.map(|i| view! { <Icon name=i class="icon-sm"/> })}
            <span>{children()}</span>
        </button>
    }
}

/// Square icon-only button with an accessible label and optional tooltip.
#[component]
pub fn IconButton(
    icon: IconName,
    /// Accessible name (also used as the tooltip).
    label: &'static str,
    #[prop(optional, into)] active: Signal<bool>,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] danger: bool,
    #[prop(optional)] small: bool,
    #[prop(optional)] large: bool,
    #[prop(optional)] no_tooltip: bool,
    #[prop(optional)] tooltip_pos: Option<&'static str>,
    #[prop(optional)] class: &'static str,
    #[prop(optional, into)] on_click: Option<Callback<web_sys::MouseEvent>>,
) -> impl IntoView {
    let base = format!(
        "icon-btn{}{}{}{}",
        if small { " icon-btn-sm" } else { "" },
        if large { " icon-btn-lg" } else { "" },
        if danger { " danger" } else { "" },
        if class.is_empty() {
            String::new()
        } else {
            format!(" {class}")
        }
    );
    view! {
        <button
            type="button"
            class=move || if active.get() { format!("{base} active") } else { base.clone() }
            aria-label=label
            aria-pressed=move || active.get().then_some("true")
            data-tooltip=(!no_tooltip).then_some(label)
            data-tooltip-pos=tooltip_pos
            disabled=move || disabled.get()
            on:click=move |ev| {
                if let Some(cb) = on_click {
                    cb.run(ev);
                }
            }
        >
            <Icon name=icon class=if small { "icon-sm" } else { "" }/>
        </button>
    }
}
