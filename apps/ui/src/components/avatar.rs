//! Avatar with initials fallback, status dot, decoration ring slot and
//! animate-on-hover for animated assets.

use crate::logic::format::initials;
use leptos::prelude::*;
use miackalvin_proto::models::Status;

pub fn status_class(s: Status) -> &'static str {
    match s {
        Status::Online => "online",
        Status::Idle => "idle",
        Status::Dnd => "dnd",
        Status::Invisible | Status::Offline => "offline",
    }
}

pub fn status_label(s: Status) -> &'static str {
    match s {
        Status::Online => crate::t!("user.status.online"),
        Status::Idle => crate::t!("user.status.idle"),
        Status::Dnd => crate::t!("user.status.dnd"),
        Status::Invisible => crate::t!("user.status.invisible"),
        Status::Offline => crate::t!("user.status.offline"),
    }
}

#[component]
pub fn Avatar(
    #[prop(into)] name: Signal<String>,
    /// Static image URL.
    #[prop(optional, into)]
    src: Signal<Option<String>>,
    /// Animated variant, played while hovered (respects reduced motion via CSS).
    #[prop(optional, into)]
    animated_src: Signal<Option<String>>,
    #[prop(optional)] size: u32,
    #[prop(optional, into)] status: Signal<Option<Status>>,
    /// Hue for the generated fallback gradient.
    #[prop(optional, into)]
    hue: Signal<u16>,
    /// Decoration ring image URL.
    #[prop(optional, into)]
    decoration: Signal<Option<String>>,
    #[prop(optional, into)] speaking: Signal<bool>,
) -> impl IntoView {
    let size = if size == 0 { 40 } else { size };
    let hovered = RwSignal::new(false);
    let shown_src = move || {
        if hovered.get()
            && let Some(a) = animated_src.get()
        {
            return Some(a);
        }
        src.get()
    };
    view! {
        <div
            class=move || if speaking.get() { "avatar speaking" } else { "avatar" }
            style=move || format!("--size:{size}px;--hue:{}", hue.get())
            on:mouseenter=move |_| hovered.set(true)
            on:mouseleave=move |_| hovered.set(false)
        >
            {move || match shown_src() {
                Some(url) => view! { <img class="avatar-img" src=url alt="" loading="lazy" draggable="false"/> }.into_any(),
                None => view! { <div class="avatar-fallback" aria-hidden="true">{move || initials(&name.get())}</div> }.into_any(),
            }}
            {move || decoration.get().map(|d| view! {
                <div class="avatar-ring" aria-hidden="true"><img src=d alt=""/></div>
            })}
            {move || status.get().map(|s| view! {
                <span class=format!("avatar-status {}", status_class(s)) role="img" aria-label=status_label(s)></span>
            })}
        </div>
    }
}
