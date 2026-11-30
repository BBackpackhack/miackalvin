//! Icons used by the composer and the expression pickers (24×24, 2px
//! strokes, `currentColor` — same style as `components::icons`, kept here so
//! this workstream doesn't grow the shared icon enum).

use leptos::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum XIconName {
    Bold,
    Italic,
    Underline,
    Strike,
    Spoiler,
    Code,
    Link,
    Quote,
    Gif,
    Sticker,
    Smile,
    Clock,
    Star,
    Send,
    Play,
    Pause,
    Stop,
    Mic,
    PlusCircle,
    Trash,
    Poll,
    Upload,
    Search,
    X,
    Lock,
    Pencil,
    Eye,
    Slash,
    Check,
    Plus,
}

fn paths(name: XIconName) -> &'static [&'static str] {
    use XIconName::*;
    match name {
        Bold => &[
            "M7 5h6a3.5 3.5 0 0 1 0 7H7z",
            "M7 12h7a3.5 3.5 0 0 1 0 7H7z",
        ],
        Italic => &["M10 5h8", "M6 19h8", "M14 5l-4 14"],
        Underline => &["M7 4v7a5 5 0 0 0 10 0V4", "M5 20h14"],
        Strike => &[
            "M5 12h14",
            "M16.5 7.5A4.5 3.5 0 0 0 12 5c-2.5 0-4.5 1.3-4.5 3.3 0 1.4.8 2.2 2 2.7",
            "M8 16.5c.6 1.6 2.2 2.5 4 2.5 2.6 0 4.5-1.4 4.5-3.4 0-.9-.3-1.6-.9-2.1",
        ],
        Spoiler => &[
            "M3 3l18 18",
            "M10.6 10.6a2 2 0 0 0 2.8 2.8",
            "M9.9 5.2A9.5 9.5 0 0 1 12 5c5 0 8.5 4.5 9.5 7a13 13 0 0 1-2.4 3.4",
            "M6.6 6.6C4.4 8 3 10.2 2.5 12c1 2.5 4.5 7 9.5 7a9.6 9.6 0 0 0 5.4-1.6",
        ],
        Code => &["M8 8l-4 4 4 4", "M16 8l4 4-4 4", "M13.5 5l-3 14"],
        Link => &[
            "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1",
            "M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1",
        ],
        Quote => &["M5 5v14", "M9 7h10", "M9 12h10", "M9 17h6"],
        Gif => &[
            "M4 5h16a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1z",
            "M10 10H8.6a1 1 0 0 0-1 1v2a1 1 0 0 0 1 1H10v-2H9.2",
            "M12.6 10v4",
            "M15.2 14v-4h2.4",
            "M15.2 12h2",
        ],
        Sticker => &[
            "M5 4h14a1 1 0 0 1 1 1v9l-6 6H5a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1z",
            "M14 20v-5a1 1 0 0 1 1-1h5",
            "M9 9.5h.01",
            "M14.5 9.5h.01",
            "M8.8 13.5c1.4 1.1 2.8 1.2 4.2.4",
        ],
        Smile => &[
            "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0",
            "M8.5 14.5c1.8 2 5.2 2 7 0",
            "M9 9.5h.01",
            "M15 9.5h.01",
        ],
        Clock => &["M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0", "M12 7v5l3 2"],
        Star => &["M12 3.5l2.6 5.3 5.9.9-4.3 4.1 1 5.8L12 16.9l-5.2 2.7 1-5.8L3.5 9.7l5.9-.9z"],
        Send => &["M4 12l16-8-6 16-2.5-6.5z", "M11.5 13.5L20 4"],
        Play => &["M7 5v14l12-7z"],
        Pause => &["M8 5v14", "M16 5v14"],
        Stop => &["M7 7h10v10H7z"],
        Mic => &[
            "M12 3a3 3 0 0 1 3 3v6a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3z",
            "M19 11a7 7 0 0 1-14 0",
            "M12 18v3",
        ],
        PlusCircle => &[
            "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0-18 0",
            "M12 8v8",
            "M8 12h8",
        ],
        Trash => &[
            "M4 7h16",
            "M10 11v6",
            "M14 11v6",
            "M6 7l1 13h10l1-13",
            "M9 7V4h6v3",
        ],
        Poll => &["M5 20V11", "M11 20V4", "M17 20v-7", "M3 20h18"],
        Upload => &["M12 16V4", "M7 9l5-5 5 5", "M5 20h14"],
        Search => &["M11 11m-7 0a7 7 0 1 0 14 0a7 7 0 1 0-14 0", "M20 20l-4-4"],
        X => &["M6 6l12 12", "M18 6L6 18"],
        Lock => &["M6 11h12v9H6z", "M8.5 11V8a3.5 3.5 0 0 1 7 0v3"],
        Pencil => &["M4 20h4L19 9l-4-4L4 16z", "M13.5 6.5l4 4"],
        Eye => &[
            "M2.5 12C4 8.5 7.5 5 12 5s8 3.5 9.5 7c-1.5 3.5-5 7-9.5 7s-8-3.5-9.5-7z",
            "M12 12m-2.5 0a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0",
        ],
        Slash => &["M15 4L9 20"],
        Check => &["M5 12.5l4.5 4.5L19 7"],
        Plus => &["M12 5v14", "M5 12h14"],
    }
}

#[component]
pub fn XIcon(name: XIconName, #[prop(optional)] class: &'static str) -> impl IntoView {
    let cls = if class.is_empty() {
        "icon".to_string()
    } else {
        format!("icon {class}")
    };
    view! {
        <svg
            class=cls
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
            focusable="false"
        >
            {paths(name).iter().map(|d| view! { <path d=*d></path> }).collect_view()}
        </svg>
    }
}

/// Icon-only button with tooltip (`.icon-btn` styling from the design system).
#[component]
pub fn XButton(
    icon: XIconName,
    label: &'static str,
    #[prop(optional, into)] active: Signal<bool>,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] small: bool,
    #[prop(optional)] class: &'static str,
    #[prop(optional)] tooltip_pos: Option<&'static str>,
    #[prop(optional)] no_tooltip: bool,
    /// Keep focus/selection where it is (toolbar buttons).
    #[prop(optional)]
    keep_focus: bool,
    #[prop(optional, into)] on_click: Option<Callback<web_sys::MouseEvent>>,
) -> impl IntoView {
    let base = format!(
        "icon-btn{}{}",
        if small { " icon-btn-sm" } else { "" },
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
            on:mousedown=move |ev: web_sys::MouseEvent| if keep_focus { ev.prevent_default() }
            on:click=move |ev| {
                if let Some(cb) = on_click {
                    cb.run(ev);
                }
            }
        >
            <XIcon name=icon/>
        </button>
    }
}
