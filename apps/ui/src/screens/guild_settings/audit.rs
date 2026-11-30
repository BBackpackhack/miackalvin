//! Audit log: filter by user and action, paginate, and show human-readable
//! change diffs (see `logic::admin_audit`).

use crate::components::*;
use crate::logic::admin_audit::{self, ACTIONS, Tone};
use crate::logic::{dates, format::hue_of};
use crate::screens::admin::kit::{Load, media};
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{AuditAction, AuditLogEntry};
use miackalvin_proto::rest::AuditLogQuery;
use miackalvin_proto::{GuildId, UserId};

const PAGE: u32 = 50;

/// Resolve an id (role, channel, user, emoji…) to a display name.
fn resolve(ctx: AppCtx, guild: GuildId, id: &str) -> Option<String> {
    let u = uuid::Uuid::parse_str(id).ok()?;
    ctx.peek(|s| {
        let g = s.guild(guild)?;
        if u == guild.0 {
            return Some(g.guild.name.clone());
        }
        if let Some(r) = g.roles.iter().find(|r| r.id.0 == u) {
            return Some(if r.name.starts_with('@') {
                r.name.clone()
            } else {
                format!("@{}", r.name)
            });
        }
        if let Some(c) = s.channel(miackalvin_proto::ChannelId(u)) {
            return Some(
                if c.kind == miackalvin_proto::models::ChannelKind::Category {
                    c.name.clone()
                } else {
                    format!("#{}", c.name)
                },
            );
        }
        if let Some(e) = g.emojis.iter().find(|e| e.id.0 == u) {
            return Some(format!(":{}:", e.name));
        }
        if let Some(snd) = g.sounds.iter().find(|x| x.id.0 == u) {
            return Some(snd.name.clone());
        }
        let uid = UserId(u);
        s.user(uid).map(|_| s.display_name(Some(guild), uid))
    })
}

#[component]
pub fn AuditLog(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let entries = RwSignal::new(Load::<Vec<AuditLogEntry>>::Loading);
    let user = RwSignal::new(None::<UserId>);
    let action = RwSignal::new(None::<AuditAction>);
    let more = RwSignal::new(false);
    let seen_users = RwSignal::new(Vec::<UserId>::new());

    let fetch = move |append: bool| {
        let Some(c) = ctx.client() else { return };
        let before = if append {
            entries.with_untracked(|l| l.ready().and_then(|v| v.last().map(|e| e.id)))
        } else {
            entries.set(Load::Loading);
            None
        };
        let q = AuditLogQuery {
            before,
            limit: Some(PAGE),
            user_id: user.get_untracked(),
            action: action.get_untracked(),
        };
        leptos::task::spawn_local(async move {
            match c.http().audit_log(guild, &q).await {
                Ok(page) => {
                    let _ = more.try_set(page.len() as u32 == PAGE);
                    // Make sure actors have names.
                    let ids: Vec<UserId> = page.iter().filter_map(|e| e.actor_id).collect();
                    let missing: Vec<UserId> = ids
                        .iter()
                        .copied()
                        .filter(|u| c.store().read(|s| s.member(guild, *u).is_none()))
                        .collect();
                    if !missing.is_empty() {
                        c.request_members(guild, missing);
                    }
                    let _ = seen_users.try_update(|v| {
                        for u in ids {
                            if !v.contains(&u) {
                                v.push(u);
                            }
                        }
                    });
                    let _ = entries.try_update(|l| match (append, l) {
                        (true, Load::Ready(v)) => v.extend(page),
                        (_, l) => *l = Load::Ready(page),
                    });
                }
                Err(e) => {
                    let _ = entries.try_set(Load::Failed(e.user_message()));
                }
            }
        });
    };
    fetch(false);

    let user_options = move || {
        let mut v = vec![(String::new(), t!("gs.audit_all_users").to_string())];
        for u in seen_users.get() {
            v.push((
                u.to_string(),
                ctx.store(Slices::MEMBERS | Slices::USERS, |s| {
                    s.display_name(Some(guild), u)
                }),
            ));
        }
        v
    };
    let action_options = {
        let mut v = vec![(String::new(), t!("gs.audit_all_actions").to_string())];
        v.extend(
            ACTIONS
                .iter()
                .map(|a| (admin_audit::action_key(*a), admin_audit::action_label(*a))),
        );
        v
    };

    view! {
        <div class="row"><h1 class="grow">{t!("gs.audit_log")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| fetch(false)/>
        </div>
        <div class="row gs-toolbar" style="flex-wrap:wrap;align-items:flex-end">
            {move || view! {
                <Select label=t!("gs.audit_user") value=Signal::derive(move || user.get().map(|u| u.to_string()).unwrap_or_default())
                    options=user_options()
                    on_change=move |v: String| { user.set(uuid::Uuid::parse_str(&v).ok().map(UserId)); fetch(false); }/>
            }}
            <Select label=t!("gs.audit_action") value=Signal::derive(move || action.get().map(admin_audit::action_key).unwrap_or_default())
                options=action_options
                on_change=move |v: String| { action.set(admin_audit::action_from_key(&v)); fetch(false); }/>
        </div>
        {move || match entries.get() {
            Load::Loading => view! { <div class="col"><Skeleton height="52px"/><Skeleton height="52px"/><Skeleton height="52px"/></div> }.into_any(),
            Load::Failed(e) => view! { <div class="form-error">{e}</div> }.into_any(),
            Load::Ready(v) if v.is_empty() => view! { <EmptyState title=t!("gs.audit_none").to_string() art=EmptyArt::Search/> }.into_any(),
            Load::Ready(v) => view! {
                <div class="audit-list">
                    {v.into_iter().map(|e| view! { <AuditRow guild=guild entry=e/> }).collect_view()}
                </div>
                <Show when=move || more.get()>
                    <div class="row" style="justify-content:center;padding:12px">
                        <Button variant=Variant::Secondary on_click=move |_| fetch(true)>{t!("admin.load_more")}</Button>
                    </div>
                </Show>
            }.into_any(),
        }}
    }
}

#[component]
fn AuditRow(guild: GuildId, entry: AuditLogEntry) -> impl IntoView {
    let ctx = use_app();
    let open = RwSignal::new(false);
    let names = move |id: &str| resolve(ctx, guild, id);
    let lines = admin_audit::describe_changes(&entry.changes, &names);
    let has_details = !lines.is_empty() || entry.reason.is_some();
    let actor = entry.actor_id;
    let actor_name = actor
        .map(|u| {
            ctx.store(Slices::MEMBERS | Slices::USERS, |s| {
                s.display_name(Some(guild), u)
            })
        })
        .unwrap_or_else(|| "System".into());
    let avatar = actor
        .and_then(|u| ctx.peek(|s| s.user(u).and_then(|u| u.avatar.clone())))
        .and_then(|a| media(ctx, &a.key));
    let guild_str = guild.to_string();
    let target = entry
        .target_id
        .as_deref()
        // "updated the server" already names the target.
        .filter(|t| *t != guild_str)
        .map(|t| {
            resolve(ctx, guild, t).unwrap_or_else(|| {
                if t.len() > 12 {
                    format!("…{}", &t[t.len() - 6..])
                } else {
                    t.to_string()
                }
            })
        })
        .unwrap_or_default();
    let tone = match admin_audit::action_tone(entry.action) {
        Tone::Create => "tone-create",
        Tone::Update => "tone-update",
        Tone::Delete => "tone-delete",
    };
    let when = dates::full(dates::local(entry.created_at));
    let rel = dates::relative(dates::local(entry.created_at), crate::platform::local_now());
    let verb = admin_audit::action_verb(entry.action);
    let reason = entry.reason.clone();
    let lines = StoredValue::new(lines);
    view! {
        <div class=format!("audit-row {tone}")>
            <button class="audit-summary" aria-expanded=move || if open.get() { "true" } else { "false" } disabled=!has_details on:click=move |_| open.update(|o| *o = !*o)>
                <Avatar name=actor_name.clone() src=avatar size=32 hue=actor.map(|u| hue_of(&u.0)).unwrap_or(200)/>
                <div class="grow" style="min-width:0">
                    <div class="audit-text"><b>{actor_name.clone()}</b>" "{verb}" "<b>{target}</b></div>
                    <div class="faint" style="font-size:.78rem" title=when>{rel}</div>
                </div>
                {has_details.then(|| view! { <Icon name=IconName::ChevronDown class="icon-sm chev"/> })}
            </button>
            <Show when=move || open.get()>
                <ul class="audit-changes">
                    {lines.get_value().into_iter().map(|l| view! { <li>{l}</li> }).collect_view()}
                    {reason.clone().map(|r| view! { <li class="audit-reason">{format!("Reason: {r}")}</li> })}
                </ul>
            </Show>
        </div>
    }
}
