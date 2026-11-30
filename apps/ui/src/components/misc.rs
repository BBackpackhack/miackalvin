//! Small presentational pieces: badge, spinner, skeletons, scroll area,
//! divider, empty state, keyboard keys and the logo.

use leptos::prelude::*;

/// Count pill (99+ cap). Renders nothing for 0 unless `dot`.
#[component]
pub fn Badge(
    #[prop(into)] count: Signal<u32>,
    #[prop(optional)] accent: bool,
    #[prop(optional)] label: Option<&'static str>,
) -> impl IntoView {
    move || {
        let n = count.get();
        (n > 0).then(|| {
            let text = if n > 99 { "99+".to_string() } else { n.to_string() };
            let aria = format!("{n} {}", label.unwrap_or("mentions"));
            view! {
                <span class=if accent { "badge badge-accent" } else { "badge" } aria-label=aria>{text}</span>
            }
        })
    }
}

#[component]
pub fn Spinner(
    #[prop(optional)] large: bool,
    #[prop(optional)] label: Option<&'static str>,
) -> impl IntoView {
    view! {
        <span
            class=if large { "spinner spinner-lg" } else { "spinner" }
            role="status"
            aria-label=label.unwrap_or("Loading")
        ></span>
    }
}

/// Placeholder rows for a loading message list.
#[component]
pub fn MessageSkeleton(#[prop(optional)] rows: usize) -> impl IntoView {
    let rows = if rows == 0 { 6 } else { rows };
    let widths = [72, 46, 88, 60, 35, 80, 54, 66];
    (0..rows)
        .map(|i| {
            let w1 = widths[i % widths.len()];
            let w2 = widths[(i + 3) % widths.len()];
            view! {
                <div class="skeleton-message" aria-hidden="true">
                    <div class="skeleton skeleton-circle" style="width:40px;height:40px;flex:none"></div>
                    <div class="lines">
                        <div class="skeleton skeleton-line" style=format!("width:{}%;height:12px", 18 + i % 3 * 6)></div>
                        <div class="skeleton skeleton-line" style=format!("width:{w1}%")></div>
                        {(i % 2 == 0).then(|| view! { <div class="skeleton skeleton-line" style=format!("width:{w2}%")></div> })}
                    </div>
                </div>
            }
        })
        .collect_view()
}

/// Generic skeleton block.
#[component]
pub fn Skeleton(
    #[prop(optional)] width: Option<&'static str>,
    #[prop(optional)] height: Option<&'static str>,
    #[prop(optional)] circle: bool,
) -> impl IntoView {
    view! {
        <div
            class=if circle { "skeleton skeleton-circle" } else { "skeleton" }
            style=format!("width:{};height:{}", width.unwrap_or("100%"), height.unwrap_or("12px"))
            aria-hidden="true"
        ></div>
    }
}

/// Scrollable region with themed scrollbars.
#[component]
pub fn ScrollArea(
    #[prop(optional)] class: &'static str,
    #[prop(optional)] label: Option<&'static str>,
    #[prop(optional)] node_ref: Option<NodeRef<leptos::html::Div>>,
    children: Children,
) -> impl IntoView {
    let node_ref = node_ref.unwrap_or_default();
    view! {
        <div class=format!("scroll-area {class}") node_ref=node_ref aria-label=label>
            {children()}
        </div>
    }
}

#[component]
pub fn Divider(#[prop(optional)] label: Option<String>) -> impl IntoView {
    match label {
        Some(l) => view! { <div class="divider-label" role="separator">{l}</div> }.into_any(),
        None => view! { <hr class="divider"/> }.into_any(),
    }
}

/// Illustration + title + body + optional action.
#[component]
pub fn EmptyState(
    title: String,
    #[prop(optional, into)] body: Option<String>,
    #[prop(optional)] art: EmptyArt,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    view! {
        <div class="empty-state">
            <EmptyIllustration art=art/>
            <h3>{title}</h3>
            {body.map(|b| view! { <p>{b}</p> })}
            {children.map(|c| c())}
        </div>
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmptyArt {
    #[default]
    Chat,
    Friends,
    Search,
    Pins,
}

/// Original line illustrations (accent coloured).
#[component]
pub fn EmptyIllustration(art: EmptyArt) -> impl IntoView {
    let body = match art {
        EmptyArt::Chat => view! {
            <g>
                <rect x="26" y="22" width="96" height="58" rx="16" fill="currentColor" opacity="0.14"/>
                <rect x="26" y="22" width="96" height="58" rx="16" fill="none" stroke="currentColor" stroke-width="3"/>
                <path d="M46 80l-8 16 22-16" fill="none" stroke="currentColor" stroke-width="3" stroke-linejoin="round"/>
                <circle cx="56" cy="51" r="5" fill="currentColor"/>
                <circle cx="74" cy="51" r="5" fill="currentColor" opacity="0.7"/>
                <circle cx="92" cy="51" r="5" fill="currentColor" opacity="0.4"/>
                <rect x="96" y="58" width="62" height="42" rx="14" fill="currentColor" opacity="0.28"/>
                <path d="M146 100l6 14-18-14" fill="currentColor" opacity="0.28"/>
                <path d="M150 20l4 8 8 4-8 4-4 8-4-8-8-4 8-4z" fill="currentColor" opacity="0.8"/>
            </g>
        }
        .into_any(),
        EmptyArt::Friends => view! {
            <g fill="none" stroke="currentColor" stroke-width="3">
                <circle cx="66" cy="46" r="18" fill="currentColor" fill-opacity="0.15"/>
                <path d="M34 108c4-20 18-30 32-30s28 10 32 30" stroke-linecap="round"/>
                <circle cx="122" cy="52" r="14" opacity="0.6"/>
                <path d="M100 108c3-15 12-22 22-22s19 7 22 22" opacity="0.6" stroke-linecap="round"/>
                <path d="M150 22l3 6 6 3-6 3-3 6-3-6-6-3 6-3z" fill="currentColor" stroke="none"/>
            </g>
        }
        .into_any(),
        EmptyArt::Search => view! {
            <g fill="none" stroke="currentColor" stroke-width="3">
                <circle cx="80" cy="58" r="30" fill="currentColor" fill-opacity="0.12"/>
                <path d="M102 80l26 26" stroke-linecap="round" stroke-width="6"/>
                <path d="M66 52a16 16 0 0 1 16-12" stroke-linecap="round" opacity="0.6"/>
            </g>
        }
        .into_any(),
        EmptyArt::Pins => view! {
            <g fill="none" stroke="currentColor" stroke-width="3" stroke-linejoin="round">
                <path d="M70 20h40l-6 34 22 22v10H54V76l22-22z" fill="currentColor" fill-opacity="0.14"/>
                <path d="M90 86v30" stroke-linecap="round"/>
            </g>
        }
        .into_any(),
    };
    view! {
        <svg class="empty-art" viewBox="0 0 180 130" aria-hidden="true">{body}</svg>
    }
}

/// Keyboard key cap(s): `<Keys keys=&["Ctrl", "K"]/>`.
#[component]
pub fn Keys(keys: &'static [&'static str]) -> impl IntoView {
    view! {
        <span class="keys" style="display:inline-flex;gap:4px">
            {keys.iter().map(|k| view! { <kbd>{*k}</kbd> }).collect_view()}
        </span>
    }
}

/// The Miackalvin mark: two interlocking speech arcs forming an "M" over a
/// gradient tile.
#[component]
pub fn LogoMark(#[prop(optional)] size: u32) -> impl IntoView {
    let size = if size == 0 { 40 } else { size };
    view! {
        <svg class="logo-mark" width=size.to_string() height=size.to_string() viewBox="0 0 48 48" role="img" aria-label="Miackalvin">
            <defs>
                <linearGradient id="mk-logo-g" x1="0" y1="0" x2="1" y2="1">
                    <stop offset="0" style="stop-color:var(--accent)"/>
                    <stop offset="1" style="stop-color:#3fc8c0"/>
                </linearGradient>
            </defs>
            <rect x="2" y="2" width="44" height="44" rx="14" fill="url(#mk-logo-g)"/>
            <path
                d="M13 33V19.5a5.5 5.5 0 0 1 11 0V27m0-7.5a5.5 5.5 0 0 1 11 0V33"
                fill="none"
                stroke="#fff"
                stroke-width="4"
                stroke-linecap="round"
                stroke-linejoin="round"
            />
            <circle cx="35" cy="37" r="2.6" fill="#fff" opacity="0.9"/>
        </svg>
    }
}

#[component]
pub fn Logo(#[prop(optional)] size: u32) -> impl IntoView {
    view! {
        <span class="row" style="gap:10px">
            <LogoMark size=size/>
            <span class="logo-word">"Miackalvin"</span>
        </span>
    }
}
