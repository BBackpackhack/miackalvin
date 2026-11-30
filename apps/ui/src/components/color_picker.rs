//! Colour picker: native colour well + hex field + preset swatches.
//! Alpha in 8-digit hex values is preserved when the well is used.

use crate::theme::color::Rgba;
use leptos::prelude::*;

#[component]
pub fn ColorPicker(
    #[prop(into)] value: Signal<String>,
    #[prop(into)] on_change: Callback<String>,
    #[prop(optional)] presets: &'static [&'static str],
    #[prop(optional)] label: &'static str,
    /// Hide the swatches row.
    #[prop(optional)]
    compact: bool,
) -> impl IntoView {
    let draft = RwSignal::new(value.get_untracked());
    Effect::new(move |_| draft.set(value.get()));
    let hex6 = move || {
        Rgba::parse(&value.get())
            .map(|c| c.to_hex6())
            .unwrap_or_else(|| "#000000".into())
    };
    let commit = move |raw: String| {
        let t = raw.trim().to_lowercase();
        let t = if t.starts_with('#') {
            t
        } else {
            format!("#{t}")
        };
        if Rgba::parse(&t).is_some() {
            on_change.run(t);
        } else {
            draft.set(value.get_untracked());
        }
    };
    let label = if label.is_empty() { "Colour" } else { label };
    view! {
        <div class="color-picker">
            <div class="color-main">
                <input
                    type="color"
                    class="color-swatch-input"
                    aria-label=label
                    prop:value=hex6
                    on:input=move |ev| {
                        let picked = event_target_value(&ev);
                        // keep the existing alpha channel
                        let alpha = Rgba::parse(&value.get_untracked()).map(|c| c.a).unwrap_or(255);
                        let out = Rgba::parse(&picked).map(|c| c.with_alpha(alpha).to_hex()).unwrap_or(picked);
                        on_change.run(out);
                    }
                />
                <input
                    class="input color-hex"
                    aria-label=format!("{label} hex value")
                    spellcheck="false"
                    maxlength="9"
                    prop:value=move || draft.get()
                    on:input=move |ev| draft.set(event_target_value(&ev))
                    on:change=move |ev| commit(event_target_value(&ev))
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        if ev.key() == "Enter" {
                            commit(draft.get_untracked());
                        }
                    }
                />
            </div>
            {(!compact && !presets.is_empty()).then(|| view! {
                <div class="swatches" role="group" aria-label=format!("{label} presets")>
                    {presets.iter().map(|p| {
                        let p = *p;
                        view! {
                            <button
                                type="button"
                                class="swatch"
                                style=format!("background:{p}")
                                aria-label=p
                                aria-pressed=move || if value.get().eq_ignore_ascii_case(p) { "true" } else { "false" }
                                on:click=move |_| on_change.run(p.to_string())
                            ></button>
                        }
                    }).collect_view()}
                </div>
            })}
        </div>
    }
}
