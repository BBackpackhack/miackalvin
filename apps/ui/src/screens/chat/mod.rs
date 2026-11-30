//! Chat view: header, message list, composer, typing indicator, pins.

mod composer;
mod list;
mod message;

use crate::components::*;
use crate::screens::sidebar_icon;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::ChannelId;

// community: the thread panel reuses the message list and composer.
pub use composer::Composer;
pub use list::MessageList;
pub use message::MessageView;

#[component]
pub fn ChatView(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let dragging = RwSignal::new(false);
    let drop_files = RwSignal::new_local(Vec::<web_sys::File>::new());
    let exists = move || ctx.store(Slices::CHANNELS, |s| s.channel(channel).is_some());
    view! {
        <Show
            when=exists
            fallback=|| view! { <div class="chat" style="display:grid;place-items:center"><Spinner large=true/></div> }
        >
            <section
                class="chat"
                aria-label=t!("a11y.messages")
                on:dragover=move |ev: web_sys::DragEvent| {
                    ev.prevent_default();
                    if ctx.peek(|s| s.can(channel, miackalvin_proto::Permissions::ATTACH_FILES)) {
                        dragging.set(true);
                    }
                }
                on:dragleave=move |ev: web_sys::DragEvent| {
                    if ev.related_target().is_none() {
                        dragging.set(false);
                    }
                }
                on:drop=move |ev: web_sys::DragEvent| {
                    ev.prevent_default();
                    dragging.set(false);
                    if let Some(list) = ev.data_transfer().and_then(|d| d.files()) {
                        let files: Vec<web_sys::File> = (0..list.length()).filter_map(|i| list.get(i)).collect();
                        if !files.is_empty() {
                            drop_files.set(files);
                        }
                    }
                }
            >
                <ChatHeader channel=channel/>
                <div style="position:relative;display:flex;flex-direction:column;flex:1;min-height:0">
                    <list::MessageList channel=channel/>
                    <Show when=move || ctx.ui.pins_open.get()>
                        // community: pins popout (list, jump, unpin)
                        <crate::screens::community::pins::PinsPopout channel=channel/>
                    </Show>
                </div>
                // e2ee: setup / waiting-for-keys state and key-change notices
                <crate::screens::e2ee::E2eeChannelBanner channel=channel/>
                <composer::Composer channel=channel dropped=drop_files/>
                <TypingIndicator channel=channel/>
                <Show when=move || dragging.get()>
                    <div class="drop-overlay">
                        <div class="drop-card">
                            <Icon name=IconName::Upload class="icon-lg"/>
                            <h3 style="margin-top:8px">{t!("chat.attach")}</h3>
                        </div>
                    </div>
                </Show>
            </section>
        </Show>
    }
}

#[component]
fn ChatHeader(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let info = move || {
        ctx.store(Slices::CHANNELS | Slices::USERS, |s| {
            s.channel(channel).map(|c| {
                (
                    s.channel_name(channel),
                    c.topic.clone(),
                    sidebar_icon(c),
                    c.guild_id.is_some(),
                    c.e2ee,
                )
            })
        })
    };
    view! {
        <header class="main-header">
            <IconButton icon=IconName::Menu label="Open navigation" class="mobile-only" on_click=move |_| ctx.ui.nav_open.set(true)/>
            {move || info().map(|(name, topic, icon, in_guild, e2ee)| { let topic_title = topic.clone(); view! {
                <div class="channel-title">
                    <Icon name=icon/>
                    <h1>{name}</h1>
                    // e2ee: lock badge with explanation (+ peer's trust shield in DMs)
                    {e2ee.then(|| view! { <crate::screens::e2ee::E2eeHeaderBadge channel=channel/> })}
                </div>
                <div class="topic" title=topic_title>{topic.unwrap_or_default()}</div>
                <div class="spacer"></div>
                // voice: start a voice / video call from DMs
                {(!in_guild).then(|| view! { <crate::screens::voice::DmCallButtons channel=channel/> })}
                <IconButton icon=IconName::Pin label=t!("chat.pins") active=ctx.ui.pins_open tooltip_pos="bottom" on_click=move |_| ctx.ui.pins_open.update(|v| *v = !*v)/>
                {in_guild.then(|| view! {
                    <IconButton icon=IconName::Users label=t!("chat.members") active=ctx.ui.members_open tooltip_pos="bottom" on_click=move |_| ctx.ui.members_open.update(|v| *v = !*v)/>
                })}
            }})}
            // community: threads / follow / group members, search box, inbox
            <crate::screens::community::HeaderTools channel=channel/>
        </header>
    }
}

#[component]
fn TypingIndicator(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let text = move || {
        ctx.clock.track();
        ctx.store(Slices::TYPING | Slices::MEMBERS | Slices::USERS, |s| {
            let guild = s.channel(channel).and_then(|c| c.guild_id);
            let names: Vec<String> = s
                .typing_users(channel, miackalvin_client_core::platform::now())
                .into_iter()
                .map(|u| s.display_name(guild, u))
                .collect();
            match names.as_slice() {
                [] => None,
                [a] => Some(t!("chat.typing.one", name = a)),
                [a, b] => Some(t!("chat.typing.two", a = a, b = b)),
                _ => Some(t!("chat.typing.many").to_string()),
            }
        })
    };
    view! {
        <div class="typing-line" aria-live="polite">
            {move || text().map(|t| view! {
                <span class="typing-dots" aria-hidden="true"><i></i><i></i><i></i></span>
                <span>{t}</span>
            })}
        </div>
    }
}
