//! Switch, checkbox and slider controls.

use super::icons::{Icon, IconName};
use leptos::prelude::*;

/// Accessible on/off switch (`role="switch"`).
#[component]
pub fn Switch(
    #[prop(into)] checked: Signal<bool>,
    #[prop(into)] on_toggle: Callback<bool>,
    label: &'static str,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    view! {
        <button
            type="button"
            class="switch"
            role="switch"
            aria-label=label
            aria-checked=move || if checked.get() { "true" } else { "false" }
            disabled=move || disabled.get()
            on:click=move |_| on_toggle.run(!checked.get_untracked())
        ></button>
    }
}

/// A settings row: title + description + trailing switch.
#[component]
pub fn SwitchRow(
    title: &'static str,
    #[prop(optional)] description: Option<&'static str>,
    #[prop(into)] checked: Signal<bool>,
    #[prop(into)] on_toggle: Callback<bool>,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    view! {
        <div class="setting-row">
            <div class="setting-text">
                <div class="setting-title">{title}</div>
                {description.map(|d| view! { <div class="setting-desc">{d}</div> })}
            </div>
            <Switch checked=checked on_toggle=on_toggle label=title disabled=disabled/>
        </div>
    }
}

#[component]
pub fn Checkbox(
    #[prop(into)] checked: Signal<bool>,
    #[prop(into)] on_toggle: Callback<bool>,
    label: String,
) -> impl IntoView {
    view! {
        <label class="checkbox">
            <input
                type="checkbox"
                prop:checked=move || checked.get()
                on:change=move |ev| on_toggle.run(event_target_checked(&ev))
            />
            <span class="box" aria-hidden="true"><Icon name=IconName::Check/></span>
            <span>{label}</span>
        </label>
    }
}

/// Range slider with a value readout.
#[component]
pub fn Slider(
    #[prop(into)] value: Signal<f32>,
    #[prop(into)] on_input: Callback<f32>,
    min: f32,
    max: f32,
    step: f32,
    label: &'static str,
    /// Formats the readout (defaults to the number).
    #[prop(optional)]
    format: Option<fn(f32) -> String>,
) -> impl IntoView {
    let fill = move || {
        let v = value.get();
        let pct = if max > min {
            ((v - min) / (max - min)).clamp(0.0, 1.0) * 100.0
        } else {
            0.0
        };
        format!("--fill:{pct:.1}%")
    };
    let readout = move || {
        let v = value.get();
        match format {
            Some(f) => f(v),
            None => format!("{v}"),
        }
    };
    view! {
        <div class="slider">
            <input
                type="range"
                aria-label=label
                min=min.to_string()
                max=max.to_string()
                step=step.to_string()
                style=fill
                prop:value=move || value.get().to_string()
                on:input=move |ev| {
                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                        on_input.run(v);
                    }
                }
            />
            <span class="slider-value" aria-hidden="true">{readout}</span>
        </div>
    }
}
