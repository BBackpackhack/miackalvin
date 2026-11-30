//! Stage channels: speakers on stage, raised hands (for moderators) and
//! the audience. Raising a hand is `PATCH voice-states/@me
//! {request_to_speak}`; moderators invite (`suppress: false`) or move
//! people back to the audience (`suppress: true`).

use crate::components::*;
use crate::logic::format::hue_of;
use crate::screens::shell::media;
use crate::state::use_app;
use crate::t;
use crate::voice::ParticipantMenu;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::{ChannelId, Permissions, UserId};

#[derive(Clone, Debug, PartialEq)]
struct Person {
    id: UserId,
    name: String,
    avatar: Option<String>,
    muted: bool,
    suppressed: bool,
    hand: bool,
    video: bool,
}

#[component]
pub fn StageView(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let guild = ctx.peek(|s| s.channel(channel).and_then(|c| c.guild_id));
    let people = Memo::new(move |_| {
        ctx.store(Slices::VOICE | Slices::MEMBERS | Slices::USERS, |s| {
            s.voice_participants(channel)
                .iter()
                .map(|v| Person {
                    id: v.user_id,
                    name: s.display_name(guild, v.user_id),
                    avatar: s
                        .user(v.user_id)
                        .and_then(|u| u.avatar.as_ref().map(|a| a.key.clone())),
                    muted: v.self_mute || v.mute,
                    suppressed: v.suppress,
                    hand: v.request_to_speak_at.is_some(),
                    video: v.video,
                })
                .collect::<Vec<_>>()
        })
    });
    let topic = move || {
        ctx.store(Slices::CHANNELS, |s| {
            s.channel(channel).and_then(|c| c.topic.clone())
        })
    };
    let name = move || ctx.store(Slices::CHANNELS, |s| s.channel_name(channel));
    let moderator = Memo::new(move |_| {
        ctx.store(Slices::CHANNELS | Slices::ROLES | Slices::GUILDS, |s| {
            s.can(channel, Permissions::MUTE_MEMBERS)
        })
    });
    let speakers = move || {
        people
            .get()
            .into_iter()
            .filter(|p| !p.suppressed)
            .collect::<Vec<_>>()
    };
    let hands = move || {
        people
            .get()
            .into_iter()
            .filter(|p| p.suppressed && p.hand)
            .collect::<Vec<_>>()
    };
    let audience = move || {
        people
            .get()
            .into_iter()
            .filter(|p| p.suppressed)
            .collect::<Vec<_>>()
    };
    let menu = move |user: UserId, ev: web_sys::MouseEvent| {
        ev.prevent_default();
        ctx.voice.menu.set(Some(ParticipantMenu {
            user,
            channel,
            x: f64::from(ev.client_x()),
            y: f64::from(ev.client_y()),
        }));
    };
    view! {
        <div class="stage">
            <header class="stage-topic">
                <span class="stage-live"><Icon name=IconName::Stage class="icon-sm"/>{t!("voice.stage.live")}</span>
                <h2>{move || topic().unwrap_or_else(name)}</h2>
                <p class="muted">{move || t!("voice.stage.counts", speakers = speakers().len(), listeners = audience().len())}</p>
            </header>
            <section aria-label=t!("voice.stage.speakers")>
                <h3 class="stage-heading">{t!("voice.stage.speakers")}</h3>
                <div class="stage-speakers" role="list">
                    {move || {
                        let list = speakers();
                        if list.is_empty() {
                            return view! { <p class="faint">{t!("voice.stage.no_speakers")}</p> }.into_any();
                        }
                        list.into_iter().map(|p| {
                            let id = p.id;
                            let speaking = Signal::derive(move || {
                                if ctx.peek(|s| s.my_user_id()) == Some(id) {
                                    ctx.voice.local_speaking.get()
                                } else {
                                    ctx.voice.speaking.with(|s| s.contains(&id))
                                }
                            });
                            view! {
                                <div class="stage-speaker" role="listitem" on:contextmenu=move |ev| menu(id, ev)>
                                    <Avatar name=p.name.clone() src=p.avatar.and_then(|k| media(&k)) size=88 hue=hue_of(&id.0) speaking=speaking/>
                                    <span class="stage-name">
                                        {p.muted.then(|| view! { <Icon name=IconName::MicOff class="icon-xs"/> })}
                                        {p.video.then(|| view! { <Icon name=IconName::Video class="icon-xs"/> })}
                                        <span class="ellipsis">{p.name}</span>
                                    </span>
                                    <Show when=move || moderator.get()>
                                        {guild.map(|g| view! {
                                            <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| ctx.voice.set_suppress(&ctx, g, Some(id), true)>{t!("voice.stage.to_audience_short")}</Button>
                                        })}
                                    </Show>
                                </div>
                            }
                        }).collect_view().into_any()
                    }}
                </div>
            </section>
            <Show when=move || moderator.get() && !hands().is_empty()>
                <section aria-label=t!("voice.stage.hands")>
                    <h3 class="stage-heading">{move || t!("voice.stage.hands_count", n = hands().len())}</h3>
                    <ul class="stage-hands" role="list">
                        {move || hands().into_iter().map(|p| {
                            let id = p.id;
                            view! {
                                <li class="stage-hand">
                                    <Avatar name=p.name.clone() src=p.avatar.and_then(|k| media(&k)) size=32 hue=hue_of(&id.0)/>
                                    <span class="grow ellipsis">{p.name}</span>
                                    {guild.map(|g| view! {
                                        <Button size=Size::Sm icon=IconName::Mic on_click=move |_| ctx.voice.set_suppress(&ctx, g, Some(id), false)>{t!("voice.stage.invite")}</Button>
                                    })}
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                </section>
            </Show>
            <section aria-label=t!("voice.stage.audience")>
                <h3 class="stage-heading">{move || t!("voice.stage.audience_count", n = audience().len())}</h3>
                <div class="stage-audience" role="list">
                    {move || audience().into_iter().map(|p| {
                        let id = p.id;
                        view! {
                            <div class="stage-listener" role="listitem" on:contextmenu=move |ev| menu(id, ev)>
                                <Avatar name=p.name.clone() src=p.avatar.and_then(|k| media(&k)) size=48 hue=hue_of(&id.0)/>
                                {p.hand.then(|| view! { <span class="hand" aria-label=t!("voice.stage.hand_raised")><Icon name=IconName::Wave class="icon-xs"/></span> })}
                                <span class="ellipsis">{p.name}</span>
                            </div>
                        }
                    }).collect_view()}
                </div>
            </section>
        </div>
    }
}
