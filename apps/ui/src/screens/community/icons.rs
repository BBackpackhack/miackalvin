//! Extra line icons used by the community screens (same 24×24 stroke style
//! as `components::icons`, kept here so the shared icon set stays untouched).

use leptos::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CI {
    Calendar,
    Bookmark,
    BookmarkFilled,
    Flag,
    Tag,
    Archive,
    Unlock,
    Send,
    Ban,
    MapPin,
    Clock,
    Filter,
    EyeOff,
}

fn paths(i: CI) -> &'static [&'static str] {
    match i {
        CI::Calendar => &[
            "M5 5h14a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1z",
            "M16 3v4",
            "M8 3v4",
            "M4 10h16",
        ],
        CI::Bookmark | CI::BookmarkFilled => {
            &["M7 4h10a1 1 0 0 1 1 1v15l-6-4-6 4V5a1 1 0 0 1 1-1z"]
        }
        CI::Flag => &["M5 21V4", "M5 4h11l-2 4 2 4H5"],
        CI::Tag => &[
            "M3 12V4a1 1 0 0 1 1-1h8l9 9-9 9z",
            "M8 8m-1.5 0a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0",
        ],
        CI::Archive => &[
            "M3 4h18v4H3z",
            "M5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8",
            "M10 12h4",
        ],
        CI::Unlock => &[
            "M5 11h14a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1v-8a1 1 0 0 1 1-1z",
            "M8 11V7a4 4 0 0 1 7.5-2",
        ],
        CI::Send => &["M4 12l16-8-6 16-2-7z", "M12 13l8-9"],
        CI::Ban => &[
            "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0",
            "M5.7 5.7l12.6 12.6",
        ],
        CI::MapPin => &[
            "M12 21s-7-6.2-7-11a7 7 0 0 1 14 0c0 4.8-7 11-7 11z",
            "M12 10m-2.5 0a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0",
        ],
        CI::Clock => &["M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0", "M12 7v5l3 2"],
        CI::Filter => &["M4 5h16l-6 8v6l-4-2v-4z"],
        CI::EyeOff => &[
            "M3 3l18 18",
            "M10.6 6.1A9.8 9.8 0 0 1 12 6c5 0 9 6 9 6a17 17 0 0 1-2.6 3.2",
            "M6.6 6.6C4.3 8.2 3 12 3 12s4 6 9 6a8.6 8.6 0 0 0 4.4-1.2",
            "M9.9 9.9a3 3 0 0 0 4.2 4.2",
        ],
    }
}

/// A community icon. Decorative unless `label` is given.
#[component]
pub fn CIcon(
    name: CI,
    #[prop(optional)] class: &'static str,
    #[prop(optional)] label: Option<&'static str>,
) -> impl IntoView {
    let cls = if class.is_empty() {
        "icon".to_string()
    } else {
        format!("icon {class}")
    };
    let fill = if name == CI::BookmarkFilled {
        "currentColor"
    } else {
        "none"
    };
    view! {
        <svg
            class=cls
            viewBox="0 0 24 24"
            fill=fill
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden=if label.is_some() { "false" } else { "true" }
            role=label.map(|_| "img")
            aria-label=label
            focusable="false"
        >
            {paths(name).iter().map(|d| view! { <path d=*d></path> }).collect_view()}
        </svg>
    }
}

/// Icon-only button using a community icon (mirrors `IconButton`).
#[component]
pub fn CIconButton(
    icon: CI,
    label: &'static str,
    #[prop(optional, into)] active: Signal<bool>,
    #[prop(optional)] small: bool,
    #[prop(optional)] danger: bool,
    #[prop(optional)] tooltip_pos: Option<&'static str>,
    #[prop(optional, into)] on_click: Option<Callback<web_sys::MouseEvent>>,
) -> impl IntoView {
    let base = format!(
        "icon-btn{}{}",
        if small { " icon-btn-sm" } else { "" },
        if danger { " danger" } else { "" }
    );
    view! {
        <button
            type="button"
            class=move || if active.get() { format!("{base} active") } else { base.clone() }
            aria-label=label
            aria-pressed=move || active.get().then_some("true")
            data-tooltip=label
            data-tooltip-pos=tooltip_pos
            on:click=move |ev| {
                if let Some(cb) = on_click {
                    cb.run(ev);
                }
            }
        >
            <CIcon name=icon class=if small { "icon-sm" } else { "" }/>
        </button>
    }
}
