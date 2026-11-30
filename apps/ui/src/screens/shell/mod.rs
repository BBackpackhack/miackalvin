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
        <div class=move || if ctx.ui.nav_open.get() { "shell nav-open" } else { "shell" }>
            <banner::ConnectionBanner/>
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
