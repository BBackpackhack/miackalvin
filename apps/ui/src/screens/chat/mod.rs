//! Chat view: header, message list, composer, typing indicator, pins.

mod composer;
mod list;
mod message;

use crate::components::*;
use crate::screens::shell::media;
use crate::screens::sidebar_icon;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::ChannelId;
use miackalvin_proto::models::Message;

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
                        <PinsPanel channel=channel/>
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
    let search = RwSignal::new(String::new());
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
            <label class="header-search">
                <input
                    placeholder=t!("chat.search")
                    aria-label=t!("chat.search")
                    prop:value=move || search.get()
                    on:input=move |ev| search.set(event_target_value(&ev))
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        if ev.key() == "Enter" {
                            ctx.toaster.info(format!("Search: {}", t!("common.coming_soon")));
                        }
                    }
                />
                <Icon name=IconName::Search class="icon-sm"/>
            </label>
            <IconButton icon=IconName::Inbox label="Inbox" tooltip_pos="bottom" on_click=move |_| ctx.toaster.info(t!("common.coming_soon"))/>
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

#[component]
fn PinsPanel(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let pins = RwSignal::new(None::<Result<Vec<Message>, String>>);
    if let Some(c) = ctx.client() {
        leptos::task::spawn_local(async move {
            pins.set(Some(
                c.http().pins(channel).await.map_err(|e| e.user_message()),
            ));
        });
    }
    view! {
        <div class="side-panel" role="dialog" aria-label=t!("chat.pins")>
            <header>
                <Icon name=IconName::Pin class="icon-sm"/>
                <h3 style="margin-left:8px">{t!("chat.pins")}</h3>
                <IconButton icon=IconName::X label=t!("common.close") small=true on_click=move |_| ctx.ui.pins_open.set(false)/>
            </header>
            <div class="panel-body">
                {move || match pins.get() {
                    None => view! { <div class="history-loading"><Spinner/></div> }.into_any(),
                    Some(Ok(list)) if !list.is_empty() => list.into_iter().map(|m| {
                        let author = m.author.shown_name().to_string();
                        let avatar = m.author.avatar.as_ref().and_then(|a| media(&a.key));
                        let hue = crate::logic::format::hue_of(&m.author.id.0);
                        let content = m.content.clone();
                        view! {
                            <div class="pin-card">
                                <div class="row"><Avatar name=author.clone() src=avatar size=24 hue=hue/><strong>{author}</strong></div>
                                <div class="message-content" style="margin-top:6px">{crate::render::render_markdown(&content)}</div>
                            </div>
                        }
                    }).collect_view().into_any(),
                    Some(_) => view! { <EmptyState title=t!("chat.no_pins").to_string() art=EmptyArt::Pins/> }.into_any(),
                }}
            </div>
        </div>
    }
}
