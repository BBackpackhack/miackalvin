//! Roles: list ordered by position (drag-and-drop or ↑/↓ buttons to
//! reorder), create / delete, and an editor for display settings (name,
//! solid or gradient colour, icon or unicode emoji, hoist, mentionable,
//! self-assignable) and permissions. Hierarchy is enforced client-side with
//! `proto::permissions`; locked controls explain why.

use crate::components::*;
use crate::logic::admin_perms::{self, Actor};
use crate::logic::admin_reorder::{can_drag_role, move_relative, role_updates};
use crate::screens::admin::kit::{
    FileButton, PermGrid, SaveBar, guild_roles, media, my_actor, role_color, upload_file,
};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{Color, ColorStyle, Role};
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::rest::{CreateRoleRequest, Patch, UpdateRoleRequest, UploadKind};
use miackalvin_proto::{GuildId, RoleId, limits};

/// Small coloured role pill.
#[component]
pub fn RoleBadge(role: Role) -> impl IntoView {
    view! {
        <span class="role-pill" title=role.name.clone()>
            <span class="role-dot" style=format!("background:{}", role_color(&role))></span>
            {role.unicode_emoji.clone()}
            <span class="ellipsis">{role.name.clone()}</span>
        </span>
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Draft {
    name: String,
    color: Option<ColorStyle>,
    perms: Permissions,
    hoist: bool,
    mentionable: bool,
    self_assignable: bool,
    emoji: String,
    /// `Some(None)` = remove icon, `Some(Some((upload, preview)))` = new icon.
    icon: Option<Option<(String, String)>>,
}

fn draft_of(r: &Role) -> Draft {
    Draft {
        name: r.name.clone(),
        color: r.color,
        perms: r.permissions,
        hoist: r.hoist,
        mentionable: r.mentionable,
        self_assignable: r.self_assignable,
        emoji: r.unicode_emoji.clone().unwrap_or_default(),
        icon: None,
    }
}

fn request(d: &Draft, r: &Role, everyone: bool) -> UpdateRoleRequest {
    if everyone {
        return UpdateRoleRequest {
            permissions: (d.perms != r.permissions).then_some(d.perms),
            ..Default::default()
        };
    }
    UpdateRoleRequest {
        name: (d.name.trim() != r.name).then(|| d.name.trim().to_string()),
        color: match (d.color, r.color) {
            (a, b) if a == b => Patch::Keep,
            (None, _) => Patch::Clear,
            (Some(c), _) => Patch::Set(c),
        },
        permissions: (d.perms != r.permissions).then_some(d.perms),
        hoist: (d.hoist != r.hoist).then_some(d.hoist),
        mentionable: (d.mentionable != r.mentionable).then_some(d.mentionable),
        icon: match &d.icon {
            None => Patch::Keep,
            Some(None) => Patch::Clear,
            Some(Some((id, _))) => Patch::Set(id.clone()),
        },
        unicode_emoji: {
            let e = d.emoji.trim();
            match (e.is_empty(), r.unicode_emoji.as_deref()) {
                (true, None) => Patch::Keep,
                (true, Some(_)) => Patch::Clear,
                (false, Some(old)) if old == e => Patch::Keep,
                (false, _) => Patch::Set(e.to_string()),
            }
        },
        self_assignable: (d.self_assignable != r.self_assignable).then_some(d.self_assignable),
    }
}

fn hex(c: Color) -> String {
    c.to_css()
}

fn parse(v: &str) -> Option<Color> {
    let rgba = crate::theme::color::Rgba::parse(v)?;
    Color::parse_css(&rgba.to_hex6())
}

pub const ROLE_COLORS: &[&str] = &[
    "#1abc9c", "#2ecc71", "#3498db", "#9b59b6", "#e91e63", "#f1c40f", "#e67e22", "#e74c3c",
    "#95a5a6", "#607d8b",
];

#[component]
pub fn Roles(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let roles = Signal::derive(move || guild_roles(ctx, guild));
    let actor = Signal::derive(move || my_actor(ctx, guild));
    let selected = RwSignal::new(None::<RoleId>);
    let filter = RwSignal::new(String::new());
    let dragging = RwSignal::new(None::<RoleId>);
    let drop_at = RwSignal::new(None::<(RoleId, bool)>);
    let creating = RwSignal::new(false);
    // Only re-mount the editor when the selected role changes (or vanishes).
    let editing = Memo::new(move |_| {
        selected
            .get()
            .filter(|id| roles.with(|rs| rs.iter().any(|r| r.id == *id)))
    });

    let create = move |_| {
        let Some(c) = ctx.client() else { return };
        creating.set(true);
        leptos::task::spawn_local(async move {
            let req = CreateRoleRequest {
                name: "new role".into(),
                ..Default::default()
            };
            match c.http().create_role(guild, &req).await {
                Ok(r) => {
                    c.store().apply(&Event::RoleCreate(r.clone()));
                    selected.set(Some(r.id));
                }
                Err(e) => ctx
                    .toaster
                    .error(t!("gs.role_create_failed"), e.user_message()),
            }
            creating.set(false);
        });
    };

    // Apply a new display order (highest first, without @everyone).
    let reorder = move |new_order: Vec<RoleId>| {
        let current: Vec<(RoleId, i32)> = roles
            .get_untracked()
            .iter()
            .map(|r| (r.id, r.position))
            .collect();
        let ups = role_updates(&current, &new_order);
        if ups.is_empty() {
            return;
        }
        ctx.spawn("Couldn't reorder roles", move |c| async move {
            let updated = c.http().reorder_roles(guild, &ups).await?;
            for r in updated {
                c.store().apply(&Event::RoleUpdate(r));
            }
            Ok(())
        });
    };
    let display_order = move || -> Vec<RoleId> {
        roles
            .get_untracked()
            .iter()
            .filter(|r| !r.id.is_everyone_of(guild))
            .map(|r| r.id)
            .collect()
    };
    let movable = move |r: &Role, a: &Option<Actor>| {
        !r.id.is_everyone_of(guild)
            && a.as_ref().is_some_and(|a| {
                (a.is_owner() || a.has(Permissions::MANAGE_ROLES))
                    && can_drag_role(a.highest(), r.position, 0)
            })
    };
    let do_drop = move |target: RoleId, after: bool| {
        let Some(id) = dragging.get_untracked() else {
            return;
        };
        dragging.set(None);
        drop_at.set(None);
        let rs = roles.get_untracked();
        let a = actor.get_untracked();
        let Some(new) = move_relative(&display_order(), id, target, after) else {
            return;
        };
        // The dragged role's new position must stay below the actor's top role.
        let n = new.len() as i32;
        let new_pos = new
            .iter()
            .position(|x| *x == id)
            .map(|i| n - i as i32)
            .unwrap_or(0);
        let dragged_pos = rs
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.position)
            .unwrap_or(0);
        if let Some(a) = a
            && !can_drag_role(a.highest(), dragged_pos, new_pos)
        {
            ctx.toaster.warning(t!("gs.role_reorder_denied"), "");
            return;
        }
        reorder(new);
    };
    let nudge = move |id: RoleId, up: bool| {
        let order = display_order();
        let Some(i) = order.iter().position(|x| *x == id) else {
            return;
        };
        let target = if up {
            i.checked_sub(1)
        } else {
            (i + 1 < order.len()).then_some(i + 1)
        };
        if let Some(t) = target {
            let rs = roles.get_untracked();
            let tpos = rs
                .iter()
                .find(|r| r.id == order[t])
                .map(|r| r.position)
                .unwrap_or(0);
            let pos = rs
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.position)
                .unwrap_or(0);
            if let Some(a) = actor.get_untracked()
                && !can_drag_role(a.highest(), pos, tpos)
            {
                return;
            }
            if let Some(new) = move_relative(&order, id, order[t], !up) {
                reorder(new);
            }
        }
    };

    view! {
        <h1>{t!("gs.roles")}</h1>
        <p class="muted gs-lead">{t!("gs.roles.body")}</p>
        <div class="roles-layout">
            <div class="roles-list">
                <div class="row">
                    <Input value=filter placeholder=t!("gs.role_search").to_string() icon=IconName::Search class="grow"/>
                    <Button icon=IconName::Plus loading=creating
                        disabled=Signal::derive(move || !actor.get().is_some_and(|a| a.is_owner() || a.has(Permissions::MANAGE_ROLES)))
                        on_click=create>{t!("gs.role_create")}</Button>
                </div>
                <ul class="role-rows" role="listbox" aria-label=t!("gs.roles")>
                    {move || {
                        let q = filter.get().to_lowercase();
                        let a = actor.get();
                        roles.get().into_iter().filter(|r| q.is_empty() || r.name.to_lowercase().contains(&q)).map(|r| {
                            let id = r.id;
                            let can_move = movable(&r, &a);
                            let lock = a.as_ref().and_then(|a| admin_perms::role_lock(a, &r));
                            let everyone = r.id.is_everyone_of(guild);
                            let color = role_color(&r);
                            let ind = move || drop_at.get().and_then(|(t, after)| (t == id).then_some(after));
                            view! {
                                <li
                                    class=move || format!(
                                        "role-row{}{}{}{}",
                                        if selected.get() == Some(id) { " selected" } else { "" },
                                        if dragging.get() == Some(id) { " dragging" } else { "" },
                                        match ind() { Some(false) => " drop-before", Some(true) => " drop-after", None => "" },
                                        if lock.is_some() { " locked" } else { "" },
                                    )
                                    role="option"
                                    aria-selected=move || if selected.get() == Some(id) { "true" } else { "false" }
                                    draggable=if can_move { "true" } else { "false" }
                                    on:click=move |_| selected.set(Some(id))
                                    on:dragstart=move |ev: web_sys::DragEvent| {
                                        if let Some(dt) = ev.data_transfer() {
                                            let _ = dt.set_data("text/plain", &id.to_string());
                                            dt.set_effect_allowed("move");
                                        }
                                        dragging.set(Some(id));
                                    }
                                    on:dragend=move |_| { dragging.set(None); drop_at.set(None); }
                                    on:dragover=move |ev: web_sys::DragEvent| {
                                        if dragging.get_untracked().is_none() || everyone { return; }
                                        ev.prevent_default();
                                        let after = drop_after(&ev);
                                        drop_at.set(Some((id, after)));
                                    }
                                    on:drop=move |ev: web_sys::DragEvent| {
                                        ev.prevent_default();
                                        if everyone { return; }
                                        let after = drop_after(&ev);
                                        do_drop(id, after);
                                    }
                                >
                                    <span class="drag-handle" aria-hidden="true">{if can_move { "⠿" } else { "" }}</span>
                                    <span class="role-dot" style=format!("background:{color}")></span>
                                    <span class="grow ellipsis">{r.unicode_emoji.clone()}" "{r.name.clone()}</span>
                                    {r.managed.then(|| view! { <span class="pill-tag">{t!("gs.role_managed")}</span> })}
                                    {lock.map(|_| view! { <Icon name=IconName::Lock class="icon-xs faint"/> })}
                                </li>
                            }
                        }).collect_view()
                    }}
                </ul>
            </div>
            <div class="role-editor-pane">
                {move || match editing.get() {
                    None => view! { <EmptyState title=t!("gs.role_pick").to_string() body=t!("gs.role_pick.body")/> }.into_any(),
                    Some(id) => {
                        view! {
                            <RoleEditor guild=guild role_id=id actor=actor
                                on_move=Callback::new(move |up: bool| nudge(id, up))
                                on_deleted=Callback::new(move |_| selected.set(None))/>
                        }.into_any()
                    }
                }}
            </div>
        </div>
    }
}

/// Is the pointer in the lower half of the drop target?
pub fn drop_after(ev: &web_sys::DragEvent) -> bool {
    use wasm_bindgen::JsCast;
    ev.current_target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .map(|el| {
            let r = el.get_bounding_client_rect();
            (ev.client_y() as f64) > r.top() + r.height() / 2.0
        })
        .unwrap_or(false)
}

#[component]
fn RoleEditor(
    guild: GuildId,
    role_id: RoleId,
    actor: Signal<Option<Actor>>,
    on_move: Callback<bool>,
    on_deleted: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let role = Signal::derive(move || {
        guild_roles(ctx, guild)
            .into_iter()
            .find(|r| r.id == role_id)
    });
    let Some(r0) = role.get_untracked() else {
        return ().into_any();
    };
    let everyone = role_id.is_everyone_of(guild);
    let base = StoredValue::new(draft_of(&r0));
    let draft = RwSignal::new(draft_of(&r0));
    let name = RwSignal::new(r0.name.clone());
    let emoji = RwSignal::new(r0.unicode_emoji.clone().unwrap_or_default());
    Effect::new(move |_| {
        let (n, e) = (name.get(), emoji.get());
        draft.update(|d| {
            d.name = n;
            d.emoji = e;
        });
    });
    // Follow remote edits while unchanged locally.
    Effect::new(move |_| {
        if let Some(r) = role.get() {
            let fresh = draft_of(&r);
            if draft.get_untracked() == base.get_value() && fresh != base.get_value() {
                name.set(fresh.name.clone());
                emoji.set(fresh.emoji.clone());
                draft.set(fresh.clone());
                base.set_value(fresh);
            }
        }
    });
    let tab = RwSignal::new(if everyone { "perms" } else { "display" });
    let busy = RwSignal::new(false);
    let confirm_delete = RwSignal::new(false);
    let dirty = Signal::derive(move || draft.get() != base.get_value());
    let lock = Signal::derive(move || {
        let a = actor.get();
        role.get()
            .and_then(|r| a.as_ref().and_then(|a| admin_perms::role_lock(a, &r)))
    });
    let disabled =
        Signal::derive(move || lock.get().is_some() || role.get().is_some_and(|r| r.managed));

    let reset = move |_| {
        let b = base.get_value();
        name.set(b.name.clone());
        emoji.set(b.emoji.clone());
        draft.set(b);
    };
    let save = move |_| {
        let d = draft.get_untracked();
        if !everyone
            && let Err(e) =
                miackalvin_proto::validate::display_text(&d.name, 1, limits::ROLE_NAME_MAX)
        {
            ctx.toaster
                .error(t!("gs.role_invalid"), format!("Name {e}."));
            return;
        }
        let Some(r) = role.get_untracked() else {
            return;
        };
        let req = request(&d, &r, everyone);
        let Some(c) = ctx.client() else { return };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match c.http().update_role(guild, role_id, &req).await {
                Ok(updated) => {
                    c.store().apply(&Event::RoleUpdate(updated.clone()));
                    let fresh = draft_of(&updated);
                    base.set_value(fresh.clone());
                    draft.set(fresh);
                    ctx.toaster.success(t!("admin.saved"));
                }
                Err(e) => ctx
                    .toaster
                    .error(t!("gs.role_save_failed"), e.user_message()),
            }
            busy.set(false);
        });
    };
    let delete = move |_| {
        ctx.spawn("Couldn't delete role", move |c| async move {
            c.http().delete_role(guild, role_id).await?;
            c.store().apply(&Event::RoleDelete {
                guild_id: guild,
                role_id,
            });
            on_deleted.run(());
            Ok(())
        });
    };
    let upload_icon = move |f: web_sys::File| {
        let Some(c) = ctx.client() else { return };
        let preview = crate::platform::object_url(&f).unwrap_or_default();
        leptos::task::spawn_local(async move {
            match upload_file(&c, UploadKind::RoleIcon, f).await {
                Ok(u) => draft.update(|d| d.icon = Some(Some((u.upload_id.to_string(), preview)))),
                Err(e) => ctx.toaster.error(t!("admin.upload_failed"), e),
            }
        });
    };
    let icon_url = move || match draft.with(|d| d.icon.clone()) {
        Some(Some((_, url))) => Some(url),
        Some(None) => None,
        None => role
            .get()
            .and_then(|r| r.icon)
            .and_then(|a| media(ctx, &a.key)),
    };
    let perm_lock = Callback::new(move |flag: Permissions| -> Option<&'static str> {
        let a = actor.get()?;
        let r = role.get()?;
        admin_perms::role_perm_lock(&a, &r, flag)
    });

    view! {
        <div class="role-editor">
            <div class="row role-editor-head">
                <h2 class="grow ellipsis">{move || role.get().map(|r| r.name).unwrap_or_default()}</h2>
                <Show when=move || !everyone>
                    <IconButton icon=IconName::ChevronDown label=t!("gs.role_move_down") small=true disabled=disabled on_click=move |_| on_move.run(false)/>
                    <IconButton icon=IconName::ChevronDown label=t!("gs.role_move_up") small=true class="flip-y" disabled=disabled on_click=move |_| on_move.run(true)/>
                    <IconButton icon=IconName::Copy label=t!("admin.copy_id") small=true on_click=move |_| crate::screens::admin::kit::copy(ctx, &role_id.to_string())/>
                    <IconButton icon=IconName::Trash label=t!("gs.role_delete") small=true danger=true disabled=disabled on_click=move |_| confirm_delete.set(true)/>
                </Show>
            </div>
            {move || lock.get().map(|why| view! { <div class="notice"><Icon name=IconName::Lock class="icon-sm"/>{why}</div> })}
            {move || role.get().filter(|r| r.managed).map(|_| view! { <div class="notice"><Icon name=IconName::Info class="icon-sm"/>{t!("gs.role_managed.body")}</div> })}
            <Show when=move || !everyone>
                <Tabs flat=true
                    tabs=vec![TabItem::new("display", t!("gs.role_display")), TabItem::new("perms", t!("gs.role_perms"))]
                    selected=Signal::derive(move || tab.get())
                    on_select=move |id| tab.set(id)/>
            </Show>
            {move || if tab.get() == "display" && !everyone {
                view! {
                    <div class="col" style="gap:16px">
                        <fieldset class="plain" disabled=move || disabled.get()>
                            <Input value=name label=t!("gs.role_name") maxlength=limits::ROLE_NAME_MAX required=true/>
                        </fieldset>
                        <div class="field">
                            <span class="field-label">{t!("gs.role_color")}</span>
                            <div class="row" style="flex-wrap:wrap;gap:12px">
                                <ColorPicker
                                    value=Signal::derive(move || draft.with(|d| d.color.map(|c| hex(c.primary)).unwrap_or_else(|| "#99aab5".into())))
                                    presets=ROLE_COLORS
                                    label=t!("gs.role_color")
                                    on_change=move |v: String| draft.update(|d| {
                                        let sec = d.color.and_then(|c| c.secondary);
                                        d.color = parse(&v).map(|p| ColorStyle { primary: p, secondary: sec });
                                    })
                                />
                                <div class="col" style="gap:6px">
                                    <Checkbox label=t!("gs.role_gradient").to_string()
                                        checked=Signal::derive(move || draft.with(|d| d.color.and_then(|c| c.secondary).is_some()))
                                        on_toggle=move |on: bool| draft.update(|d| {
                                            let prim = d.color.map(|c| c.primary).or_else(|| parse("#99aab5"));
                                            if let Some(p) = prim {
                                                d.color = Some(ColorStyle { primary: p, secondary: if on { parse("#ffffff") } else { None } });
                                            }
                                        })/>
                                    <Show when=move || draft.with(|d| d.color.and_then(|c| c.secondary).is_some())>
                                        <ColorPicker compact=true label=t!("gs.role_gradient_end")
                                            value=Signal::derive(move || draft.with(|d| d.color.and_then(|c| c.secondary).map(hex).unwrap_or_default()))
                                            on_change=move |v: String| draft.update(|d| {
                                                if let Some(c) = d.color.as_mut() { c.secondary = parse(&v); }
                                            })/>
                                    </Show>
                                    <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| draft.update(|d| d.color = None)>{t!("gs.role_no_color")}</Button>
                                </div>
                                <span class="role-preview" style=move || draft.with(|d| d.color.map(|c| format!("background:{};-webkit-background-clip:text;background-clip:text;color:transparent", crate::logic::format::color_style_bg(&c))).unwrap_or_default())>
                                    {move || name.get()}
                                </span>
                            </div>
                        </div>
                        <div class="field">
                            <span class="field-label">{t!("gs.role_icon")}</span>
                            <div class="row" style="gap:12px;flex-wrap:wrap">
                                <div class="role-icon-preview">
                                    {move || match icon_url() {
                                        Some(u) => view! { <img src=u alt=""/> }.into_any(),
                                        None => view! { <span>{move || { let e = emoji.get(); if e.is_empty() { "—".to_string() } else { e } }}</span> }.into_any(),
                                    }}
                                </div>
                                <FileButton label=t!("admin.upload") accept="image/png,image/gif,image/webp,image/jpeg" small=true variant=Variant::Secondary disabled=disabled on_file=Callback::new(upload_icon)/>
                                <Show when=move || icon_url().is_some()>
                                    <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| draft.update(|d| d.icon = Some(None))>{t!("admin.remove")}</Button>
                                </Show>
                                <Input value=emoji placeholder=t!("gs.role_emoji").to_string() maxlength=16usize class="role-emoji-input"/>
                            </div>
                        </div>
                        <SwitchRow title=t!("gs.role_hoist") description=t!("gs.role_hoist.body") disabled=disabled
                            checked=Signal::derive(move || draft.with(|d| d.hoist)) on_toggle=move |v| draft.update(|d| d.hoist = v)/>
                        <SwitchRow title=t!("gs.role_mentionable") description=t!("gs.role_mentionable.body") disabled=disabled
                            checked=Signal::derive(move || draft.with(|d| d.mentionable)) on_toggle=move |v| draft.update(|d| d.mentionable = v)/>
                        <SwitchRow title=t!("gs.role_self") description=t!("gs.role_self.body") disabled=disabled
                            checked=Signal::derive(move || draft.with(|d| d.self_assignable)) on_toggle=move |v| draft.update(|d| d.self_assignable = v)/>
                    </div>
                }.into_any()
            } else {
                view! {
                    <div class="col">
                        {everyone.then(|| view! { <p class="muted">{t!("gs.role_everyone.body")}</p> })}
                        <PermGrid value=Signal::derive(move || draft.with(|d| d.perms))
                            on_change=Callback::new(move |p: Permissions| draft.update(|d| d.perms = p))
                            lock=perm_lock/>
                    </div>
                }.into_any()
            }}
            <SaveBar dirty=dirty busy=busy on_reset=Callback::new(reset) on_save=Callback::new(save)/>
            <Show when=move || confirm_delete.get()>
                <ConfirmDialog
                    title=t!("gs.role_delete").to_string()
                    body=format!("Delete the role “{}”? Members lose it and its permissions immediately.", role.get_untracked().map(|r| r.name).unwrap_or_default())
                    confirm_label=t!("admin.delete").to_string()
                    danger=true
                    on_confirm=Callback::new(delete)
                    on_close=Callback::new(move |_| confirm_delete.set(false))
                />
            </Show>
        </div>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(g: GuildId) -> Role {
        Role {
            id: RoleId::new(),
            guild_id: g,
            name: "Mods".into(),
            color: None,
            icon: None,
            unicode_emoji: Some("🛡".into()),
            position: 2,
            permissions: Permissions::KICK_MEMBERS,
            hoist: false,
            mentionable: false,
            managed: false,
            self_assignable: false,
        }
    }

    #[test]
    fn role_request_only_sends_changes() {
        let g = GuildId::new();
        let r = role(g);
        let mut d = draft_of(&r);
        assert_eq!(request(&d, &r, false), UpdateRoleRequest::default());
        d.name = " Moderators ".into();
        d.emoji = String::new();
        d.hoist = true;
        let req = request(&d, &r, false);
        assert_eq!(req.name.as_deref(), Some("Moderators"));
        assert_eq!(req.unicode_emoji, Patch::Clear);
        assert_eq!(req.hoist, Some(true));
        assert_eq!(req.permissions, None);
        // @everyone: only permissions are ever sent.
        d.perms = Permissions::SPEAK;
        let req = request(&d, &r, true);
        assert_eq!(
            req,
            UpdateRoleRequest {
                permissions: Some(Permissions::SPEAK),
                ..Default::default()
            }
        );
    }
}
