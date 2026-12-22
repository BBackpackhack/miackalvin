//! Channel (and category) settings: overview (name, topic, slow mode, NSFW,
//! bitrate, user limit, forum tags), permission overwrites (per role / per
//! member, tri-state, add targets, sync with category), webhooks and delete.

use super::tags::{TagEditor, TagRow, tags_from, tags_to_new, tags_value};
use crate::components::*;
use crate::logic::admin::{SLOWMODE_PRESETS, fmt_duration};
use crate::logic::admin_perms::{self, overwrite_diff, overwrites_synced};
use crate::logic::format::hue_of;
use crate::screens::admin::kit::{SaveBar, TriGrid, guild_roles, media, my_actor, role_color};
use crate::screens::guild_settings::WebhookManager;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{Channel, ChannelKind, Member};
use miackalvin_proto::permissions::{OverwriteTarget, PermissionOverwrite, Permissions};
use miackalvin_proto::rest::{MembersQuery, Patch, SetOverwriteRequest, UpdateChannelRequest};
use miackalvin_proto::{ChannelId, GuildId, limits, validate};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sec {
    Overview,
    Permissions,
    Webhooks,
}

#[component]
pub fn ChannelSettingsModal(
    channel: ChannelId,
    section: &'static str,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let ch = move || ctx.store(Slices::CHANNELS, |s| s.channel(channel).cloned());
    let perms = move || {
        ctx.store(
            Slices::CHANNELS | Slices::ROLES | Slices::GUILDS | Slices::ME,
            |s| s.channel_permissions(channel),
        )
    };
    let initial = match section {
        "permissions" => Sec::Permissions,
        "webhooks" => Sec::Webhooks,
        _ => Sec::Overview,
    };
    let sec = RwSignal::new(initial);
    let confirm_delete = RwSignal::new(section == "delete");
    // Close if the channel disappears.
    Effect::new(move |_| {
        if ch().is_none() {
            on_close.run(());
        }
    });
    let Some(c0) = ch() else {
        return ().into_any();
    };
    let Some(guild) = c0.guild_id else {
        return ().into_any();
    };
    let is_category = c0.kind == ChannelKind::Category;
    let text_like = matches!(
        c0.kind,
        ChannelKind::Text
            | ChannelKind::Announcement
            | ChannelKind::Forum
            | ChannelKind::Voice
            | ChannelKind::Stage
    );
    let e2ee = c0.e2ee;
    let allowed = move |s: Sec| {
        let p = perms();
        match s {
            Sec::Overview => p.contains(Permissions::MANAGE_CHANNELS),
            Sec::Permissions => p.contains(Permissions::MANAGE_ROLES),
            // Webhooks can't post into E2EE channels.
            Sec::Webhooks => {
                text_like && !is_category && !e2ee && p.contains(Permissions::MANAGE_WEBHOOKS)
            }
        }
    };
    // Memoised so channel updates don't re-mount the open section.
    let shown_memo = Memo::new(move |_| {
        let s = sec.get();
        if allowed(s) {
            Some(s)
        } else {
            [Sec::Overview, Sec::Permissions, Sec::Webhooks]
                .into_iter()
                .find(|s| allowed(*s))
        }
    });
    let shown = move || shown_memo.get();
    let nav = move |s: Sec, label: &'static str, icon: IconName| {
        view! {
            <Show when=move || allowed(s)>
                <button aria-current=move || (shown() == Some(s)).then_some("page") on:click=move |_| sec.set(s)>
                    <Icon name=icon class="icon-sm"/>{label}
                </button>
            </Show>
        }
    };
    let delete = move |_| {
        ctx.spawn("Couldn't delete channel", move |c| async move {
            c.http().delete_channel(channel).await?;
            c.store().apply(&Event::ChannelDelete {
                channel_id: channel,
                guild_id: Some(guild),
            });
            on_close.run(());
            Ok(())
        });
    };
    let node = NodeRef::<leptos::html::Div>::new();
    let show_menu = crate::components::settings_shell::start_on_menu(section != "overview");
    let page_title = Signal::derive(move || {
        match shown() {
            Some(Sec::Overview) => t!("gs.overview"),
            Some(Sec::Permissions) => t!("cs.permissions"),
            Some(Sec::Webhooks) => t!("gs.webhooks"),
            None => t!("cs.title"),
        }
        .to_string()
    });
    view! {
        <div class=crate::components::settings_shell::settings_class("settings admin-settings", show_menu) role="dialog" aria-modal="true" aria-label=t!("cs.title") node_ref=node
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if let Some(el) = node.get() {
                    crate::components::modal::trap_tab(&el.into(), &ev);
                }
            }>
            <div class="settings-nav">
                <SettingsMenuBar title=t!("cs.title").to_string() on_close=move |_| on_close.run(())/>
                <nav aria-label=t!("cs.title") on:click=crate::components::settings_shell::nav_click(show_menu)>
                    <h4 class="ellipsis">{move || ch().map(|c| if is_category { c.name.to_uppercase() } else { format!("# {}", c.name) }).unwrap_or_default()}</h4>
                    {nav(Sec::Overview, t!("gs.overview"), IconName::Settings)}
                    {nav(Sec::Permissions, t!("cs.permissions"), IconName::Shield)}
                    {nav(Sec::Webhooks, t!("gs.webhooks"), IconName::External)}
                    <div class="divider"></div>
                    <Show when=move || perms().contains(Permissions::MANAGE_CHANNELS)>
                        <button class="danger" data-keep-menu="" on:click=move |_| confirm_delete.set(true)>
                            <Icon name=IconName::Trash class="icon-sm"/>{if is_category { t!("cs.delete_category") } else { t!("cs.delete_channel") }}
                        </button>
                    </Show>
                </nav>
            </div>
            <SettingsPageBar show_menu=show_menu title=page_title on_close=move |_| on_close.run(())/>
            <div class="settings-content">
                {move || match shown() {
                    None => view! { <EmptyState title=t!("gs.no_access").to_string() body=t!("gs.no_access.body")/> }.into_any(),
                    Some(Sec::Overview) => view! { <Overview channel=channel/> }.into_any(),
                    Some(Sec::Permissions) => view! { <Overwrites guild=guild channel=channel/> }.into_any(),
                    Some(Sec::Webhooks) => view! { <h1>{t!("gs.webhooks")}</h1><WebhookManager guild=guild channel=Some(channel)/> }.into_any(),
                }}
            </div>
            <div class="settings-close">
                <IconButton icon=IconName::X label=t!("settings.close") no_tooltip=true on_click=move |_| on_close.run(())/>
                <span class="kbd-hint">"ESC"</span>
            </div>
            <Show when=move || confirm_delete.get()>
                <ConfirmDialog title=if is_category { t!("cs.delete_category").to_string() } else { t!("cs.delete_channel").to_string() }
                    body=format!("Delete “{}”? This can't be undone.{}", c0.name, if is_category { " Channels inside move out of the category." } else { " All messages are removed." })
                    confirm_label=t!("admin.delete").to_string() danger=true
                    on_confirm=Callback::new(delete) on_close=Callback::new(move |_| confirm_delete.set(false))/>
            </Show>
        </div>
    }
    .into_any()
}

#[derive(Clone, Debug, PartialEq)]
struct Draft {
    name: String,
    topic: String,
    slowmode: u32,
    nsfw: bool,
    bitrate: u32,
    user_limit: u32,
}

fn draft_of(c: &Channel) -> Draft {
    Draft {
        name: c.name.clone(),
        topic: c.topic.clone().unwrap_or_default(),
        slowmode: c.slowmode_secs,
        nsfw: c.nsfw,
        bitrate: c.bitrate.unwrap_or(64_000),
        user_limit: c.user_limit.unwrap_or(0),
    }
}

#[component]
fn Overview(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let ch = move || ctx.store(Slices::CHANNELS, |s| s.channel(channel).cloned());
    let Some(c0) = ch() else { return ().into_any() };
    let kind = c0.kind;
    let base = StoredValue::new(draft_of(&c0));
    let draft = RwSignal::new(draft_of(&c0));
    let name = RwSignal::new(c0.name.clone());
    let topic = RwSignal::new(c0.topic.clone().unwrap_or_default());
    let tags = RwSignal::new(tags_from(&c0.available_tags));
    let tags_base =
        StoredValue::new(tags.with_untracked(|v| v.iter().map(r_snapshot).collect::<Vec<_>>()));
    Effect::new(move |_| {
        let (n, tp) = (name.get(), topic.get());
        draft.update(|d| {
            d.name = n;
            d.topic = tp;
        });
    });
    let busy = RwSignal::new(false);
    let dirty = Signal::derive(move || {
        draft.get() != base.get_value() || tags.with(|v| tags_value(v)) != tags_base.get_value()
    });
    let reset = move |_| {
        let b = base.get_value();
        name.set(b.name.clone());
        topic.set(b.topic.clone());
        draft.set(b);
        if let Some(c) = ctx.peek(|s| s.channel(channel).cloned()) {
            tags.set(tags_from(&c.available_tags));
        }
    };
    let save = move |_| {
        let d = draft.get_untracked();
        let o = base.get_value();
        let nm = match kind {
            ChannelKind::Text | ChannelKind::Announcement | ChannelKind::Forum => {
                validate::normalize_channel_name(&d.name)
            }
            _ => d.name.trim().to_string(),
        };
        if let Err(e) = validate::display_text(&nm, 1, limits::CHANNEL_NAME_MAX) {
            ctx.toaster.error(t!("cs.invalid"), format!("Name {e}."));
            return;
        }
        let voice = matches!(kind, ChannelKind::Voice | ChannelKind::Stage);
        let tags_changed = tags.with_untracked(|v| v.iter().map(r_snapshot).collect::<Vec<_>>())
            != tags_base.get_value();
        let req = UpdateChannelRequest {
            name: (nm != o.name).then_some(nm),
            topic: if d.topic.trim() == o.topic.trim() {
                Patch::Keep
            } else if d.topic.trim().is_empty() {
                Patch::Clear
            } else {
                Patch::Set(d.topic.trim().to_string())
            },
            slowmode_secs: (d.slowmode != o.slowmode).then_some(d.slowmode),
            nsfw: (d.nsfw != o.nsfw).then_some(d.nsfw),
            bitrate: (voice && d.bitrate != o.bitrate).then_some(d.bitrate),
            user_limit: if !voice || d.user_limit == o.user_limit {
                Patch::Keep
            } else if d.user_limit == 0 {
                Patch::Clear
            } else {
                Patch::Set(d.user_limit)
            },
            available_tags: (kind == ChannelKind::Forum && tags_changed)
                .then(|| tags_to_new(&tags.get_untracked())),
            ..Default::default()
        };
        busy.set(true);
        ctx.spawn("Couldn't save channel", move |c| async move {
            let r = c.http().update_channel(channel, &req).await;
            busy.set(false);
            let updated = r?;
            c.store().apply(&Event::ChannelUpdate(updated.clone()));
            let fresh = draft_of(&updated);
            name.set(fresh.name.clone());
            base.set_value(fresh.clone());
            draft.set(fresh);
            tags.set(tags_from(&updated.available_tags));
            tags_base.set_value(tags.with_untracked(|v| v.iter().map(r_snapshot).collect()));
            ctx.toaster.success(t!("admin.saved"));
            Ok(())
        });
    };
    let is_category = kind == ChannelKind::Category;
    let voice = matches!(kind, ChannelKind::Voice | ChannelKind::Stage);
    view! {
        <h1>{t!("gs.overview")}</h1>
        <div class="settings-section">
            <Input value=name label=if is_category { t!("cs.category_name") } else { t!("cs.channel_name") } maxlength=limits::CHANNEL_NAME_MAX required=true/>
            {c0.e2ee.then(|| view! { <div class="notice"><Icon name=IconName::Lock class="icon-sm"/>{t!("cs.e2ee.on")}</div> })}
        </div>
        {(!is_category).then(|| view! {
            <div class="settings-section">
                <TextArea value=topic label=t!("cs.topic") maxlength=limits::CHANNEL_TOPIC_MAX rows=3 auto_grow=true/>
            </div>
            <div class="settings-section">
                <h3>{t!("cs.slowmode")}</h3>
                <p>{t!("cs.slowmode.body")}</p>
                <Select value=Signal::derive(move || draft.with(|d| d.slowmode.to_string()))
                    options=SLOWMODE_PRESETS.iter().map(|s| (s.to_string(), if *s == 0 { "Off".to_string() } else { fmt_duration(*s as u64) })).collect()
                    on_change=move |v: String| draft.update(|d| d.slowmode = v.parse().unwrap_or(0))/>
                <SwitchRow title=t!("cs.nsfw") description=t!("cs.nsfw.body")
                    checked=Signal::derive(move || draft.with(|d| d.nsfw)) on_toggle=move |v| draft.update(|d| d.nsfw = v)/>
            </div>
        })}
        {voice.then(|| view! {
            <div class="settings-section">
                <h3>{t!("cs.bitrate")}</h3>
                <Slider value=Signal::derive(move || draft.with(|d| d.bitrate as f32 / 1000.0)) min=8.0 max=384.0 step=8.0 label=t!("cs.bitrate")
                    format=|v| format!("{v:.0} kbps") on_input=move |v: f32| draft.update(|d| d.bitrate = (v * 1000.0) as u32)/>
                <h3>{t!("cs.user_limit")}</h3>
                <Slider value=Signal::derive(move || draft.with(|d| d.user_limit as f32)) min=0.0 max=99.0 step=1.0 label=t!("cs.user_limit")
                    format=|v| if v == 0.0 { "No limit".to_string() } else { format!("{v:.0} users") } on_input=move |v: f32| draft.update(|d| d.user_limit = v as u32)/>
            </div>
        })}
        {(kind == ChannelKind::Forum).then(|| view! { <div class="settings-section"><TagEditor tags=tags/></div> })}
        <SaveBar dirty=dirty busy=busy on_reset=Callback::new(reset) on_save=Callback::new(save)/>
    }
    .into_any()
}

fn r_snapshot(r: &TagRow) -> (String, String, bool) {
    tags_value(std::slice::from_ref(r)).remove(0)
}

// ── permission overwrites ───────────────────────────────────────────────

#[component]
fn Overwrites(guild: GuildId, channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let ch = move || ctx.store(Slices::CHANNELS, |s| s.channel(channel).cloned());
    let saved = Signal::derive(move || ch().map(|c| c.overwrites).unwrap_or_default());
    let working = RwSignal::new(saved.get_untracked());
    // Pick up remote changes while nothing is edited locally.
    let last_saved = StoredValue::new(saved.get_untracked());
    Effect::new(move |_| {
        let s = saved.get();
        if overwrite_diff(&last_saved.get_value(), &working.get_untracked()) == (vec![], vec![]) {
            working.set(s.clone());
        }
        last_saved.set_value(s);
    });
    let selected = RwSignal::new(OverwriteTarget::Role(guild.everyone_role()));
    let actor = Signal::derive(move || my_actor(ctx, guild));
    let chan_perms = Signal::derive(move || {
        ctx.store(
            Slices::CHANNELS | Slices::ROLES | Slices::GUILDS | Slices::ME,
            |s| s.channel_permissions(channel),
        )
    });
    let roles = Signal::derive(move || guild_roles(ctx, guild));
    let busy = RwSignal::new(false);
    let member_q = RwSignal::new(String::new());
    let member_hits = RwSignal::new(Vec::<Member>::new());
    let dirty = Signal::derive(move || {
        let (p, d) = overwrite_diff(&saved.get(), &working.get());
        !p.is_empty() || !d.is_empty()
    });
    let category = Signal::derive(move || {
        let c = ch()?;
        let p = c.parent_id?;
        ctx.store(Slices::CHANNELS, |s| s.channel(p).cloned())
    });
    let synced = Signal::derive(move || {
        category
            .get()
            .map(|cat| overwrites_synced(&working.get(), &cat.overwrites))
    });

    let get = move |t: OverwriteTarget| {
        working.with(|v| {
            v.iter()
                .find(|o| o.target == t)
                .map(|o| (o.allow, o.deny))
                .unwrap_or_default()
        })
    };
    let set = move |t: OverwriteTarget, allow: Permissions, deny: Permissions| {
        working.update(|v| match v.iter_mut().find(|o| o.target == t) {
            Some(o) => {
                o.allow = allow;
                o.deny = deny;
            }
            None => v.push(PermissionOverwrite {
                target: t,
                allow,
                deny,
            }),
        })
    };
    let add_target = move |t: OverwriteTarget| {
        if working.with_untracked(|v| !v.iter().any(|o| o.target == t)) {
            working.update(|v| {
                v.push(PermissionOverwrite {
                    target: t,
                    allow: Permissions::empty(),
                    deny: Permissions::empty(),
                })
            });
        }
        selected.set(t);
    };
    let remove_target = move |t: OverwriteTarget| {
        working.update(|v| v.retain(|o| o.target != t));
        selected.set(OverwriteTarget::Role(guild.everyone_role()));
    };
    let target_label = move |t: OverwriteTarget| -> (String, String) {
        match t {
            OverwriteTarget::Role(r) => roles
                .get()
                .into_iter()
                .find(|x| x.id == r)
                .map(|x| (x.name.clone(), role_color(&x)))
                .unwrap_or_else(|| ("deleted role".into(), "var(--text-faint)".into())),
            OverwriteTarget::Member(u) => (
                ctx.store(Slices::MEMBERS | Slices::USERS, |s| {
                    s.display_name(Some(guild), u)
                }),
                String::new(),
            ),
        }
    };
    let save = move |_| {
        let (put, del) = overwrite_diff(&saved.get_untracked(), &working.get_untracked());
        busy.set(true);
        ctx.spawn("Couldn't save permissions", move |c| async move {
            let res: miackalvin_client_core::Result<()> = async {
                for o in &put {
                    c.http()
                        .set_overwrite(
                            channel,
                            o.target,
                            &SetOverwriteRequest {
                                allow: o.allow,
                                deny: o.deny,
                            },
                        )
                        .await?;
                }
                for t in &del {
                    c.http().delete_overwrite(channel, *t).await?;
                }
                Ok(())
            }
            .await;
            if let Ok(fresh) = c.http().channel(channel).await {
                c.store().apply(&Event::ChannelUpdate(fresh.clone()));
                working.set(fresh.overwrites);
            }
            busy.set(false);
            res?;
            ctx.toaster.success(t!("admin.saved"));
            Ok(())
        });
    };
    let reset = move |_| working.set(saved.get_untracked());
    let search_members = move || {
        let q = member_q.get_untracked();
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            if let Ok(v) = c
                .http()
                .guild_members(
                    guild,
                    &MembersQuery {
                        after: None,
                        limit: Some(8),
                        query: Some(q.trim().to_string()),
                    },
                )
                .await
            {
                let _ = member_hits.try_set(v);
            }
        });
    };
    let lock = Callback::new(move |flag: Permissions| -> Option<&'static str> {
        let a = actor.get()?;
        admin_perms::overwrite_lock(&a, chan_perms.get(), flag)
    });

    view! {
        <h1>{t!("cs.permissions")}</h1>
        <p class="muted gs-lead">{t!("cs.permissions.body")}</p>
        {move || category.get().map(|cat| {
            let s = synced.get().unwrap_or(true);
            let cat_ows = cat.overwrites.clone();
            view! {
                <div class=if s { "notice ok" } else { "notice warn" }>
                    <Icon name=if s { IconName::CheckCircle } else { IconName::Alert } class="icon-sm"/>
                    <span class="grow">{if s { format!("Synced with {}", cat.name) } else { format!("Not synced with {}", cat.name) }}</span>
                    {(!s).then(|| view! { <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| working.set(cat_ows.clone())>{t!("cs.sync")}</Button> })}
                </div>
            }
        })}
        <div class="ow-layout">
            <div class="ow-targets">
                <h4>{t!("cs.roles_members")}</h4>
                <ul role="listbox" aria-label=t!("cs.roles_members")>
                    {move || {
                        let mut targets: Vec<OverwriteTarget> = vec![OverwriteTarget::Role(guild.everyone_role())];
                        // Roles in hierarchy order, then members.
                        let ows = working.get();
                        for r in roles.get() {
                            let t = OverwriteTarget::Role(r.id);
                            if !targets.contains(&t) && ows.iter().any(|o| o.target == t) {
                                targets.push(t);
                            }
                        }
                        for o in &ows {
                            if matches!(o.target, OverwriteTarget::Member(_)) && !targets.contains(&o.target) {
                                targets.push(o.target);
                            }
                        }
                        targets.into_iter().map(|t| {
                            let (label, color) = target_label(t);
                            let member = matches!(t, OverwriteTarget::Member(_));
                            let everyone = t == OverwriteTarget::Role(guild.everyone_role());
                            view! {
                                <li role="option" aria-selected=move || if selected.get() == t { "true" } else { "false" }
                                    class=move || if selected.get() == t { "ow-target selected" } else { "ow-target" }
                                    on:click=move |_| selected.set(t)>
                                    {if member {
                                        let uid = match t { OverwriteTarget::Member(u) => u, _ => miackalvin_proto::UserId::NIL };
                                        let src = ctx.peek(|s| s.user(uid).and_then(|u| u.avatar.clone())).and_then(|a| media(ctx, &a.key));
                                        view! { <Avatar name=label.clone() src=src size=20 hue=hue_of(&uid.0)/> }.into_any()
                                    } else {
                                        view! { <span class="role-dot" style=format!("background:{color}")></span> }.into_any()
                                    }}
                                    <span class="grow ellipsis">{if everyone { "@everyone".to_string() } else { label.clone() }}</span>
                                    {(!everyone).then(|| view! {
                                        <button type="button" class="icon-btn icon-btn-sm" aria-label=t!("admin.remove") on:click=move |ev| { ev.stop_propagation(); remove_target(t); }>
                                            <Icon name=IconName::X class="icon-xs"/>
                                        </button>
                                    })}
                                </li>
                            }
                        }).collect_view()
                    }}
                </ul>
                <div class="col ow-add">
                    <select class="select select-sm" aria-label=t!("admin.add_role") on:change=move |ev| {
                        if let Ok(u) = uuid::Uuid::parse_str(&event_target_value(&ev)) {
                            add_target(OverwriteTarget::Role(miackalvin_proto::RoleId(u)));
                        }
                    }>
                        <option value="" selected=true>{t!("admin.add_role")}</option>
                        {move || {
                            let ows = working.get();
                            roles.get().into_iter()
                                .filter(|r| !r.id.is_everyone_of(guild) && !ows.iter().any(|o| o.target == OverwriteTarget::Role(r.id)))
                                .map(|r| view! { <option value=r.id.to_string()>{r.name}</option> }).collect_view()
                        }}
                    </select>
                    <Input value=member_q placeholder=t!("cs.add_member").to_string() icon=IconName::UserPlus on_enter=Callback::new(move |_| search_members())/>
                    {move || member_hits.get().into_iter().map(|m| {
                        let uid = m.user.id;
                        view! {
                            <button type="button" class="pick-row" on:click=move |_| { add_target(OverwriteTarget::Member(uid)); member_hits.set(vec![]); member_q.set(String::new()); }>
                                <span class="grow">{m.shown_name().to_string()}</span><span class="faint">{format!("@{}", m.user.username)}</span>
                            </button>
                        }
                    }).collect_view()}
                </div>
            </div>
            <div class="ow-editor">
                {move || {
                    let t = selected.get();
                    view! {
                        <h3>{move || if t == OverwriteTarget::Role(guild.everyone_role()) { "@everyone".to_string() } else { target_label(t).0 }}</h3>
                        <TriGrid
                            allow=Signal::derive(move || get(t).0)
                            deny=Signal::derive(move || get(t).1)
                            on_change=Callback::new(move |(a, d): (Permissions, Permissions)| set(t, a, d))
                            lock=lock/>
                    }
                }}
            </div>
        </div>
        <SaveBar dirty=dirty busy=busy on_reset=Callback::new(reset) on_save=Callback::new(save)/>
    }
}
