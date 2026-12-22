//! The signed-in app shell: guild rail | sidebar | main | member list,
//! plus every overlay (modals, settings, palette, popouts, lightbox).

mod banner;
mod home;
mod members;
mod rail;
mod sidebar;
mod user_panel;

use crate::components::*;
use crate::screens::modals::OverlayHost;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;

pub use home::FriendsHome;
pub use sidebar::channel_icon;

/// Media URL for an asset key on the active instance.
pub fn media(key: &str) -> Option<String> {
    use_app().client().map(|c| c.http().media_url(key))
}

#[component]
pub fn Shell() -> impl IntoView {
    let ctx = use_app();
    let ready = move || ctx.store(Slices::ME, |s| s.is_ready());
    let members_visible = move || {
        ctx.ui.guild.get().is_some() && ctx.ui.channel.get().is_some() && ctx.ui.members_open.get()
    };
    view! {
        <a class="skip-link" href="#chat-main">{t!("a11y.skip_to_chat")}</a>
        <div
            class=move || if ctx.ui.nav_open.get() { "shell nav-open" } else { "shell" }
            on:touchstart=move |ev| swipe::start(&ev)
            on:touchend=move |ev| swipe::end(ctx, &ev)
        >
            <div class="shell-top">
                <banner::ConnectionBanner/>
                // e2ee: unlock / approve / back up prompts for this device
                <crate::screens::e2ee::DeviceSetupBanner/>
            </div>
            <Show when=ready fallback=|| view! { <ShellLoading/> }>
                <rail::GuildRail/>
                <aside class="sidebar" aria-label=t!("a11y.channels")>
                    {move || match ctx.ui.guild.get() {
                        Some(g) => view! { <sidebar::GuildSidebar guild=g/> }.into_any(),
                        None => view! { <sidebar::DmSidebar/> }.into_any(),
                    }}
                    <user_panel::UserPanel/>
                </aside>
                <main class="main" id="chat-main" tabindex="-1">
                    {move || match (ctx.ui.guild.get(), ctx.ui.channel.get()) {
                        // community: discovery page takes over the main area
                        _ if crate::screens::community::main_override() => view! { <crate::screens::community::MainOverride/> }.into_any(),
                        // voice: voice/stage channels open the call view; DM calls dock above the chat
                        (_, Some(c)) if crate::screens::voice::is_call_channel(&ctx, c) => view! { <crate::screens::voice::CallView channel=c/> }.into_any(),
                        (_, Some(c)) if crate::screens::voice::is_private_channel(&ctx, c) => view! { <crate::screens::voice::DmCallView channel=c/> }.into_any(),
                        // community: chat/forum + thread/search side panel
                        (_, Some(c)) => view! { <crate::screens::community::ChatArea channel=c/> }.into_any(),
                        (None, None) => view! { <FriendsHome/> }.into_any(),
                        (Some(_), None) => view! {
                            <div class="chat" style="display:grid;place-items:center">
                                <EmptyState title=t!("chat.select_channel").to_string() body=t!("chat.select_channel.body")/>
                            </div>
                        }.into_any(),
                    }}
                </main>
                <Show when=members_visible>
                    {move || ctx.ui.guild.get().map(|g| view! { <members::MemberList guild=g/> })}
                    // narrow screens: the member list overlays the chat; tap outside closes it
                    <div class="members-scrim" on:click=move |_| ctx.ui.members_open.set(false)></div>
                </Show>
                <Show when=move || ctx.ui.nav_open.get()>
                    <div class="nav-scrim" on:click=move |_| ctx.ui.nav_open.set(false)></div>
                </Show>
            </Show>
        </div>
        <OverlayHost/>
        // community: dialogs, inbox popover, onboarding
        <crate::screens::community::CommunityOverlays/>
    }
}

#[component]
fn ShellLoading() -> impl IntoView {
    view! {
        <nav class="rail" aria-hidden="true">
            {(0..5).map(|_| view! { <div class="skeleton skeleton-circle" style="width:48px;height:48px;flex:none"></div> }).collect_view()}
        </nav>
        <aside class="sidebar" aria-hidden="true">
            <div class="sidebar-header"><Skeleton width="60%" height="14px"/></div>
            <div class="col" style="padding:16px">
                {(0..8).map(|i| view! { <Skeleton width=["70%", "55%", "80%", "62%"][i % 4] height="12px"/> }).collect_view()}
            </div>
        </aside>
        <main class="main" role="status" aria-label=t!("app.loading")>
            <div class="main-header"><Skeleton width="160px" height="14px"/></div>
            <div style="flex:1;display:flex;flex-direction:column;justify-content:flex-end;padding-bottom:16px">
                <MessageSkeleton rows=7/>
            </div>
        </main>
    }
}

/// Phone gestures: swipe right to open the server/channel drawer, left to
/// close it (or the member list).
mod swipe {
    use crate::state::AppCtx;
    use leptos::prelude::*;
    use std::cell::Cell;

    thread_local! {
        static START: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
    }

    fn point(ev: &web_sys::TouchEvent, changed: bool) -> Option<(f64, f64)> {
        let list = if changed {
            ev.changed_touches()
        } else {
            ev.touches()
        };
        let t = list.get(0)?;
        Some((t.client_x() as f64, t.client_y() as f64))
    }

    pub fn start(ev: &web_sys::TouchEvent) {
        START.with(|s| {
            s.set(if ev.touches().length() == 1 {
                point(ev, false)
            } else {
                None
            })
        });
    }

    pub fn end(ctx: AppCtx, ev: &web_sys::TouchEvent) {
        let Some((x0, y0)) = START.with(|s| s.take()) else {
            return;
        };
        let Some((x1, y1)) = point(ev, true) else {
            return;
        };
        if !crate::platform::is_narrow() {
            return;
        }
        let (dx, dy) = (x1 - x0, y1 - y0);
        // mostly horizontal, and far enough to be deliberate
        if dx.abs() < 60.0 || dx.abs() < dy.abs() * 1.5 {
            return;
        }
        // don't steal horizontal scrolls (code blocks, tab strips, pickers)
        if ev
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
            .and_then(|e| {
                e.closest("pre, .tabs, .xp-picker, .popover, .modal, [data-no-swipe]")
                    .ok()
                    .flatten()
            })
            .is_some()
        {
            return;
        }
        if dx > 0.0 {
            if ctx.ui.members_open.get_untracked() {
                ctx.ui.members_open.set(false);
            } else if !ctx.ui.nav_open.get_untracked() {
                ctx.ui.nav_open.set(true);
            }
        } else if ctx.ui.nav_open.get_untracked() {
            ctx.ui.nav_open.set(false);
        } else if ctx.ui.guild.get_untracked().is_some() && ctx.ui.channel.get_untracked().is_some()
        {
            ctx.ui.members_open.set(true);
        }
    }
}
