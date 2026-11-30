//! Sidebar drag-and-drop reordering for channels and categories. The
//! sidebar rows call these hooks; the plan comes from
//! `logic::admin_reorder` and is sent as one `PATCH /guilds/{id}/channels`.

use crate::logic::admin_reorder::{
    ChannelDrop, apply_updates, plan_category_move, plan_channel_move,
};
use crate::state::AppCtx;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{Channel, ChannelKind};
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::{ChannelId, GuildId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Drag {
    id: ChannelId,
    category: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hover {
    target: ChannelId,
    after: bool,
    /// Dropping onto a category header puts channels *into* it.
    into: bool,
}

thread_local! {
    // Owner-independent signals: rows mount and unmount while dragging.
    static DRAG: ArcRwSignal<Option<Drag>> = ArcRwSignal::new(None);
    static HOVER: ArcRwSignal<Option<Hover>> = ArcRwSignal::new(None);
}

fn drag() -> ArcRwSignal<Option<Drag>> {
    DRAG.with(Clone::clone)
}

fn hover() -> ArcRwSignal<Option<Hover>> {
    HOVER.with(Clone::clone)
}

/// May the current user reorder channels in `guild`?
pub fn can_drag(ctx: AppCtx, guild: Option<GuildId>) -> bool {
    guild.is_some_and(|g| {
        ctx.store(Slices::GUILDS | Slices::ROLES | Slices::ME, |s| {
            s.guild_permissions(g)
                .contains(Permissions::MANAGE_CHANNELS)
        })
    })
}

pub fn start(ev: &web_sys::DragEvent, id: ChannelId, category: bool) {
    if let Some(dt) = ev.data_transfer() {
        let _ = dt.set_data("text/plain", &id.to_string());
        dt.set_effect_allowed("move");
    }
    drag().set(Some(Drag { id, category }));
}

pub fn end() {
    drag().set(None);
    hover().set(None);
}

fn lower_half(ev: &web_sys::DragEvent) -> bool {
    crate::screens::guild_settings::drop_after(ev)
}

/// `dragover` on a channel row or category header.
pub fn over(ev: &web_sys::DragEvent, target: ChannelId, target_is_category: bool) {
    let Some(d) = drag().get_untracked() else {
        return;
    };
    if d.id == target || (d.category && !target_is_category) {
        return;
    }
    ev.prevent_default();
    let after = lower_half(ev);
    let into = target_is_category && !d.category;
    let h = Some(Hover {
        target,
        after,
        into,
    });
    if hover().get_untracked() != h {
        hover().set(h);
    }
}

/// Extra classes for a row (drop indicator / being dragged).
pub fn row_class(id: ChannelId) -> &'static str {
    if drag().with(|d| d.is_some_and(|d| d.id == id)) {
        return " dnd-dragging";
    }
    match hover().get() {
        Some(h) if h.target == id && h.into => " dnd-into",
        Some(h) if h.target == id && h.after => " dnd-after",
        Some(h) if h.target == id => " dnd-before",
        _ => "",
    }
}

/// `drop` on a channel row or category header.
pub fn drop(
    ctx: AppCtx,
    ev: &web_sys::DragEvent,
    guild: GuildId,
    target: ChannelId,
    target_is_category: bool,
) {
    ev.prevent_default();
    let d = drag().get_untracked();
    let h = hover().get_untracked();
    end();
    let Some(d) = d else { return };
    let after = h.map_or_else(|| lower_half(ev), |h| h.after);
    let channels: Vec<Channel> = ctx.peek(|s| {
        s.channels()
            .filter(|c| c.guild_id == Some(guild) && !c.kind.is_thread())
            .cloned()
            .collect()
    });
    let plan = if d.category {
        if !target_is_category {
            return;
        }
        plan_category_move(&channels, d.id, target, after)
    } else if target_is_category {
        plan_channel_move(&channels, d.id, ChannelDrop::Into(Some(target)))
    } else {
        plan_channel_move(&channels, d.id, ChannelDrop::Beside { target, after })
    };
    if plan.is_empty() {
        return;
    }
    // Optimistic local update so the sidebar doesn't snap back.
    let mut local = channels.clone();
    apply_updates(&mut local, &plan);
    if let Some(c) = ctx.client() {
        for ch in local.iter().filter(|c| plan.iter().any(|u| u.id == c.id)) {
            c.store()
                .apply(&miackalvin_proto::gateway::Event::ChannelUpdate(ch.clone()));
        }
    }
    ctx.spawn("Couldn't move channel", move |c| async move {
        if let Err(e) = c.http().reorder_channels(guild, &plan).await {
            // Restore the server's view.
            if let Ok(fresh) = c.http().guild_channels(guild).await {
                for ch in fresh {
                    c.store()
                        .apply(&miackalvin_proto::gateway::Event::ChannelUpdate(ch));
                }
            }
            return Err(e);
        }
        Ok(())
    });
}

/// Whether a channel kind participates in sidebar dragging.
pub fn draggable_kind(k: ChannelKind) -> bool {
    !k.is_thread() && !k.is_private()
}
