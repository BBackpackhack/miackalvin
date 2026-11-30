//! Scheduled events: sidebar entry + live banner, list/detail cards with
//! RSVP, and the create/edit dialog (MANAGE_EVENTS / CREATE_EVENTS).

use super::{CI, CIcon, CModal, community, guild_can};
use crate::components::*;
use crate::logic::community_events::{
    countdown, default_start, live_event, parse_local_input, to_local_input, upcoming_count,
    validate_times, visible_events,
};
use crate::logic::dates;
use crate::screens::shell::media;
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_client_core::{UploadData, UploadFile};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{ChannelKind, EventLocation, EventStatus, ScheduledEvent};
use miackalvin_proto::rest::{CreateEventRequest, Patch, UpdateEventRequest, UploadKind};
use miackalvin_proto::{GuildId, Permissions};

fn location_label(ctx: &AppCtx, loc: &EventLocation) -> (IconName, String) {
    match loc {
        EventLocation::Voice { channel_id } => {
            (IconName::Volume, ctx.peek(|s| s.channel_name(*channel_id)))
        }
        EventLocation::Stage { channel_id } => {
            (IconName::Stage, ctx.peek(|s| s.channel_name(*channel_id)))
        }
        EventLocation::External { location } => (IconName::Globe, location.clone()),
    }
}

fn can_create(ctx: &AppCtx, guild: GuildId) -> bool {
    guild_can(
        ctx,
        guild,
        Permissions::CREATE_EVENTS | Permissions::MANAGE_EVENTS,
    )
}

fn can_manage(ctx: &AppCtx, e: &ScheduledEvent) -> bool {
    guild_can(ctx, e.guild_id, Permissions::MANAGE_EVENTS)
        || (guild_can(ctx, e.guild_id, Permissions::CREATE_EVENTS)
            && ctx.peek(|s| s.my_user_id()) == Some(e.creator_id))
}

fn interested(e: &ScheduledEvent) -> bool {
    community()
        .rsvp
        .with(|r| r.get(&e.id).copied())
        .unwrap_or(e.me_interested)
}

/// "Events" row and the live-event banner under the guild header.
#[component]
pub fn SidebarEvents(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let data = Memo::new(move |_| {
        ctx.store(Slices::EVENTS | Slices::GUILDS, |s| {
            s.guild(guild)
                .map(|g| (upcoming_count(&g.events), live_event(&g.events).cloned()))
                .unwrap_or_default()
        })
    });
    view! {
        {move || data.get().1.map(|e| {
            let (icon, place) = location_label(&ctx, &e.location);
            let join = match &e.location {
                EventLocation::Voice { channel_id } | EventLocation::Stage { channel_id } => Some(*channel_id),
                EventLocation::External { .. } => None,
            };
            view! {
                <div class="cm-live-banner" role="status">
                    <div class="row">
                        <span class="cm-live-dot" aria-hidden="true"></span>
                        <span class="cm-live-label">{t!("cm.events.live")}</span>
                    </div>
                    <button class="cm-live-name ellipsis" on:click=move |_| cm.open(CModal::Events { guild })>{e.name.clone()}</button>
                    <div class="row faint cm-live-place"><Icon name=icon class="icon-xs"/><span class="ellipsis">{place}</span></div>
                    {join.map(|ch| view! {
                        <Button size=Size::Sm block=true on_click=move |_| ctx.voice.join(&ctx, Some(guild), ch)>{t!("cm.events.join_voice")}</Button>
                    })}
                </div>
            }
        })}
        <button class="channel-item cm-events-row" on:click=move |_| cm.open(CModal::Events { guild })>
            <CIcon name=CI::Calendar class="icon-sm"/>
            <span class="name">
                {move || match data.get().0 {
                    0 => t!("cm.events.title").to_string(),
                    1 => t!("cm.events.count_one").to_string(),
                    n => t!("cm.events.count", n = n),
                }}
            </span>
        </button>
    }
}

#[component]
pub fn EventsModal(guild: GuildId, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    // Refresh from REST: per-viewer RSVP state is only reliable there.
    if let Some(c) = ctx.client() {
        leptos::task::spawn_local(async move {
            if let Ok(list) = c.http().events(guild).await {
                cm.rsvp.update(|r| {
                    for e in &list {
                        r.insert(e.id, e.me_interested);
                    }
                });
                for e in list {
                    c.store().apply(&Event::EventUpdate(e));
                }
            }
        });
    }
    let events = move || {
        ctx.store(Slices::EVENTS, |s| {
            s.guild(guild)
                .map(|g| visible_events(&g.events))
                .unwrap_or_default()
        })
    };
    let creator = can_create(&ctx, guild);
    view! {
        <Modal on_close=on_close size=ModalSize::Lg title=t!("cm.events.title").to_string()>
            <div class="modal-body cm-events">
                {creator.then(|| view! {
                    <div class="row" style="justify-content:flex-end">
                        <Button icon=IconName::Plus on_click=move |_| cm.open(CModal::EventEditor { guild, event: None })>{t!("cm.events.create")}</Button>
                    </div>
                })}
                {move || {
                    let list = events();
                    if list.is_empty() {
                        return view! { <EmptyState title=t!("cm.events.none").to_string() body=t!("cm.events.none_body") art=EmptyArt::Chat/> }.into_any();
                    }
                    list.into_iter().map(|e| view! { <EventCard event=e/> }).collect_view().into_any()
                }}
            </div>
        </Modal>
    }
}

#[component]
fn EventCard(event: ScheduledEvent) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let e = event.clone();
    let (icon, place) = location_label(&ctx, &e.location);
    let cover = e.cover.as_ref().and_then(|a| media(&a.key));
    let start = dates::full(dates::local(e.start_at));
    let end = e.end_at.map(|t| dates::clock(dates::local(t)));
    let live = e.status == EventStatus::Active;
    let manage = can_manage(&ctx, &e);
    let (gid, eid) = (e.guild_id, e.id);
    let creator = ctx.peek(|s| s.display_name(Some(gid), e.creator_id));
    let rsvp = Memo::new(move |_| {
        ctx.store(Slices::EVENTS, |s| {
            s.guild(gid)
                .and_then(|g| g.events.iter().find(|x| x.id == eid).cloned())
                .map(|x| (interested(&x), x.interested_count))
                .unwrap_or_default()
        })
    });
    let toggle = move |_| {
        let now = rsvp.get_untracked().0;
        ctx.spawn("Couldn't update RSVP", move |c| async move {
            if now {
                c.http().unmark_event_interested(gid, eid).await?;
            } else {
                c.http().mark_event_interested(gid, eid).await?;
            }
            cm.rsvp.update(|r| {
                r.insert(eid, !now);
            });
            Ok(())
        })
    };
    let set_status = move |status: EventStatus| {
        ctx.spawn("Couldn't update event", move |c| async move {
            let ev = c
                .http()
                .update_event(
                    gid,
                    eid,
                    &UpdateEventRequest {
                        status: Some(status),
                        ..Default::default()
                    },
                )
                .await?;
            c.store().apply(&Event::EventUpdate(ev));
            Ok(())
        })
    };
    let delete = move |_| {
        ctx.spawn("Couldn't delete event", move |c| async move {
            c.http().delete_event(gid, eid).await?;
            c.store().apply(&Event::EventDelete {
                guild_id: gid,
                event_id: eid,
            });
            Ok(())
        })
    };
    let now = miackalvin_client_core::platform::now();
    let hint = (!live).then(|| countdown(e.start_at, now));
    let edit_ev = event.clone();
    let join = match &e.location {
        EventLocation::Voice { channel_id } | EventLocation::Stage { channel_id } if live => {
            Some(*channel_id)
        }
        _ => None,
    };
    view! {
        <article class=if live { "cm-event live" } else { "cm-event" }>
            {cover.map(|src| view! { <img class="cm-event-cover" src=src alt="" loading="lazy"/> })}
            <div class="cm-event-body">
                <div class="row cm-event-when">
                    {if live {
                        view! { <span class="cm-live-dot"></span><b class="cm-live-label">{t!("cm.events.live")}</b> }.into_any()
                    } else {
                        view! { <CIcon name=CI::Calendar class="icon-xs"/><span>{start.clone()}{end.map(|e| format!(" – {e}"))}</span> }.into_any()
                    }}
                    {hint.map(|h| view! { <span class="faint">{format!("· {h}")}</span> })}
                </div>
                <h3>{e.name.clone()}</h3>
                <div class="row faint cm-event-place"><Icon name=icon class="icon-xs"/><span>{place}</span></div>
                {(!e.description.trim().is_empty()).then(|| view! { <div class="cm-event-desc">{crate::render::render_markdown(&e.description)}</div> })}
                <div class="row cm-event-foot">
                    <span class="faint"><Icon name=IconName::Users class="icon-xs"/>{move || t!("cm.events.interested_count", n = rsvp.get().1)}</span>
                    <span class="faint">{t!("cm.events.by", name = creator.clone())}</span>
                    <span class="grow"></span>
                    {join.map(|ch| view! {
                        <Button size=Size::Sm on_click=move |_| ctx.voice.join(&ctx, Some(gid), ch)>{t!("cm.events.join_voice")}</Button>
                    })}
                    <Button
                        size=Size::Sm
                        variant=Variant::Secondary
                        icon=IconName::Bell
                        class="cm-rsvp"
                        on_click=toggle
                    >{move || if rsvp.get().0 { t!("cm.events.interested_yes") } else { t!("cm.events.interested") }}</Button>
                    {manage.then(|| {
                        let edit_ev = edit_ev.clone();
                        view! {
                            <IconButton icon=IconName::Pencil label=t!("cm.events.edit") small=true on_click=move |_| cm.open(CModal::EventEditor { guild: gid, event: Some(Box::new(edit_ev.clone())) })/>
                            {if live {
                                view! { <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| set_status(EventStatus::Completed)>{t!("cm.events.end")}</Button> }.into_any()
                            } else {
                                view! {
                                    <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| set_status(EventStatus::Active)>{t!("cm.events.start")}</Button>
                                    <Button size=Size::Sm variant=Variant::DangerGhost on_click=move |_| set_status(EventStatus::Cancelled)>{t!("cm.events.cancel")}</Button>
                                }.into_any()
                            }}
                            <IconButton icon=IconName::Trash label=t!("cm.events.delete") small=true danger=true on_click=delete/>
                        }
                    })}
                </div>
            </div>
        </article>
    }
}

#[component]
pub fn EventEditor(
    guild: GuildId,
    event: Option<ScheduledEvent>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let editing = StoredValue::new(event.clone());
    let now = miackalvin_client_core::platform::now();
    let init_loc = event.as_ref().map(|e| e.location.clone());
    let name = RwSignal::new(event.as_ref().map(|e| e.name.clone()).unwrap_or_default());
    let description = RwSignal::new(
        event
            .as_ref()
            .map(|e| e.description.clone())
            .unwrap_or_default(),
    );
    let start = RwSignal::new(to_local_input(
        event
            .as_ref()
            .map(|e| e.start_at)
            .unwrap_or_else(|| default_start(now)),
        &chrono::Local,
    ));
    let end = RwSignal::new(
        event
            .as_ref()
            .and_then(|e| e.end_at)
            .map(|t| to_local_input(t, &chrono::Local))
            .unwrap_or_default(),
    );
    let kind = RwSignal::new(
        match &init_loc {
            Some(EventLocation::Stage { .. }) => "stage",
            Some(EventLocation::External { .. }) => "external",
            _ => "voice",
        }
        .to_string(),
    );
    let place = RwSignal::new(match &init_loc {
        Some(EventLocation::External { location }) => location.clone(),
        _ => String::new(),
    });
    let voice_channels: Vec<(String, String, ChannelKind)> = ctx.peek(|s| {
        s.channel_tree(guild)
            .into_iter()
            .flat_map(|g| g.channels)
            .filter(|c| matches!(c.kind, ChannelKind::Voice | ChannelKind::Stage))
            .map(|c| (c.id.to_string(), c.name.clone(), c.kind))
            .collect()
    });
    let channel = RwSignal::new(match &init_loc {
        Some(EventLocation::Voice { channel_id } | EventLocation::Stage { channel_id }) => {
            channel_id.to_string()
        }
        _ => voice_channels
            .first()
            .map(|c| c.0.clone())
            .unwrap_or_default(),
    });
    let voice_channels = StoredValue::new(voice_channels);
    let cover = RwSignal::new_local(None::<web_sys::File>);
    let cover_preview = RwSignal::new(
        event
            .as_ref()
            .and_then(|e| e.cover.as_ref())
            .and_then(|a| media(&a.key)),
    );
    let file_input = NodeRef::<leptos::html::Input>::new();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);

    let submit = move || {
        if busy.get_untracked() {
            return;
        }
        let n = name.get_untracked().trim().to_string();
        if n.is_empty() {
            error.set(Some(t!("cm.events.name_required").into()));
            return;
        }
        let s = parse_local_input(&start.get_untracked(), &chrono::Local);
        let e = parse_local_input(&end.get_untracked(), &chrono::Local);
        let now = miackalvin_client_core::platform::now();
        if let Err(msg) = validate_times(s, e, now, editing.with_value(|e| e.is_none())) {
            error.set(Some(msg.into()));
            return;
        }
        let Some(s) = s else { return };
        let location = match kind.get_untracked().as_str() {
            "external" => {
                let p = place.get_untracked().trim().to_string();
                if p.is_empty() {
                    error.set(Some(t!("cm.events.place_required").into()));
                    return;
                }
                if e.is_none() {
                    error.set(Some(t!("cm.events.end_required").into()));
                    return;
                }
                EventLocation::External { location: p }
            }
            k => match channel.get_untracked().parse() {
                Ok(id) if k == "stage" => EventLocation::Stage { channel_id: id },
                Ok(id) => EventLocation::Voice { channel_id: id },
                Err(_) => {
                    error.set(Some(t!("cm.events.channel_required").into()));
                    return;
                }
            },
        };
        busy.set(true);
        error.set(None);
        let desc = description.get_untracked();
        let file = cover.get_untracked();
        let editing = editing.get_value();
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            let mut cover_id = None;
            if let Some(f) = file {
                #[cfg(target_arch = "wasm32")]
                let data = UploadData::Blob(f.clone().into());
                #[cfg(not(target_arch = "wasm32"))]
                let data = UploadData::Bytes(vec![]);
                match c
                    .http()
                    .upload(
                        UploadKind::EventCover,
                        UploadFile {
                            filename: f.name(),
                            content_type: f.type_(),
                            data,
                        },
                    )
                    .await
                {
                    Ok(u) => cover_id = Some(u.upload_id.to_string()),
                    Err(err) => ctx
                        .toaster
                        .warning(t!("cm.events.cover_failed"), err.user_message()),
                }
            }
            let r = match &editing {
                None => {
                    c.http()
                        .create_event(
                            guild,
                            &CreateEventRequest {
                                name: n,
                                description: desc,
                                location,
                                start_at: s,
                                end_at: e,
                                cover: cover_id,
                            },
                        )
                        .await
                }
                Some(ev) => {
                    c.http()
                        .update_event(
                            guild,
                            ev.id,
                            &UpdateEventRequest {
                                name: Some(n),
                                description: Some(desc),
                                location: Some(location),
                                start_at: Some(s),
                                end_at: match e {
                                    Some(t) => Patch::Set(t),
                                    None if ev.end_at.is_some() => Patch::Clear,
                                    None => Patch::Keep,
                                },
                                cover: cover_id.map(Patch::Set).unwrap_or(Patch::Keep),
                                ..Default::default()
                            },
                        )
                        .await
                }
            };
            busy.set(false);
            match r {
                Ok(ev) => {
                    c.store().apply(&Event::EventUpdate(ev.clone()));
                    cm.rsvp.update(|m| {
                        m.entry(ev.id).or_insert(ev.me_interested);
                    });
                    ctx.toaster.success(t!("cm.events.saved"));
                    cm.open(CModal::Events { guild });
                }
                Err(err) => error.set(Some(err.user_message())),
            }
        });
    };
    let title = if event.is_some() {
        t!("cm.events.edit")
    } else {
        t!("cm.events.create")
    };
    view! {
        <Modal on_close=on_close sticky=true title=title.to_string()>
            <form class="modal-body cm-event-form" on:submit=move |ev| { ev.prevent_default(); submit(); }>
                <button type="button" class="cm-cover-upload" aria-label=t!("cm.events.cover") on:click=move |_| { if let Some(i) = file_input.get_untracked() { i.click(); } }>
                    {move || match cover_preview.get() {
                        Some(p) => view! { <img src=p alt=""/> }.into_any(),
                        None => view! { <span class="row"><Icon name=IconName::Image/>{t!("cm.events.cover")}</span> }.into_any(),
                    }}
                </button>
                <input type="file" accept="image/*" style="display:none" node_ref=file_input on:change=move |ev| {
                    let input: web_sys::HtmlInputElement = event_target(&ev);
                    if let Some(f) = input.files().and_then(|l| l.get(0)) {
                        cover_preview.set(crate::platform::object_url(&f));
                        cover.set(Some(f));
                    }
                }/>
                <Input value=name label=t!("cm.events.name") required=true autofocus=true maxlength=100usize/>
                <div class="field">
                    <span class="field-label">{t!("cm.events.where")}</span>
                    <div class="cm-segment" role="radiogroup">
                        {[("voice", IconName::Volume, t!("cm.events.voice")), ("stage", IconName::Stage, t!("cm.events.stage")), ("external", IconName::Globe, t!("cm.events.external"))]
                            .into_iter().map(|(id, icon, label)| view! {
                                <button type="button" role="radio"
                                    class=move || if kind.get() == id { "active" } else { "" }
                                    aria-checked=move || if kind.get() == id { "true" } else { "false" }
                                    on:click=move |_| {
                                        kind.set(id.to_string());
                                        if id != "external" {
                                            let want = if id == "stage" { ChannelKind::Stage } else { ChannelKind::Voice };
                                            if let Some(first) = voice_channels.with_value(|v| v.iter().find(|c| c.2 == want).map(|c| c.0.clone())) {
                                                channel.set(first);
                                            }
                                        }
                                    }
                                ><Icon name=icon class="icon-sm"/>{label}</button>
                            }).collect_view()}
                    </div>
                </div>
                {move || if kind.get() == "external" {
                    view! { <Input value=place label=t!("cm.events.place") placeholder=t!("cm.events.place_placeholder") maxlength=100usize/> }.into_any()
                } else {
                    let want = if kind.get() == "stage" { ChannelKind::Stage } else { ChannelKind::Voice };
                    let opts: Vec<(String, String)> = voice_channels.with_value(|v| v.iter().filter(|c| c.2 == want).map(|c| (c.0.clone(), c.1.clone())).collect());
                    if opts.is_empty() {
                        view! { <p class="field-hint">{t!("cm.events.no_channels")}</p> }.into_any()
                    } else {
                        view! { <Select label=t!("cm.events.channel") value=channel on_change=move |v: String| channel.set(v) options=opts/> }.into_any()
                    }
                }}
                <div class="cm-two">
                    <div class="field">
                        <label class="field-label" for="cm-ev-start">{t!("cm.events.starts")}</label>
                        <input id="cm-ev-start" class="input" type="datetime-local" prop:value=move || start.get() on:input=move |ev| start.set(event_target_value(&ev))/>
                    </div>
                    <div class="field">
                        <label class="field-label" for="cm-ev-end">{t!("cm.events.ends")}</label>
                        <input id="cm-ev-end" class="input" type="datetime-local" prop:value=move || end.get() on:input=move |ev| end.set(event_target_value(&ev))/>
                    </div>
                </div>
                <p class="field-hint">{t!("cm.events.tz_hint")}</p>
                <TextArea value=description label=t!("cm.events.description") maxlength=1000 rows=3/>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </form>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| cm.open(CModal::Events { guild })>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=move |_| submit()>{t!("common.save")}</Button>
            </div>
        </Modal>
    }
}
