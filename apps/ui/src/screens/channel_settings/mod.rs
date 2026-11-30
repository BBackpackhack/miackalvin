//! Channel management: creation dialog, channel / category settings
//! (overview, permission overwrites, webhooks), sidebar context menus and
//! drag-and-drop reordering.

mod create;
pub mod dnd;
mod settings;
mod tags;

pub use create::CreateChannelModal;
pub use settings::ChannelSettingsModal;

use crate::components::{ContextMenuState, IconName, MenuEntry};
use crate::state::{AppCtx, ModalKind};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::ChannelId;
use miackalvin_proto::models::ChannelKind;
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::rest::CreateChannelRequest;

pub fn open_settings(ctx: AppCtx, channel: ChannelId, section: &'static str) {
    ctx.ui
        .modal
        .set(Some(ModalKind::ChannelSettings { channel, section }));
}

/// Can the current user open the settings of `channel`?
pub fn can_edit(ctx: AppCtx, channel: ChannelId) -> bool {
    ctx.store(
        Slices::CHANNELS | Slices::ROLES | Slices::GUILDS | Slices::ME,
        |s| s.channel_permissions(channel),
    )
    .intersects(
        Permissions::MANAGE_CHANNELS | Permissions::MANAGE_ROLES | Permissions::MANAGE_WEBHOOKS,
    )
}

/// Clone a channel's settings (name gets a suffix; messages aren't copied).
fn duplicate(ctx: AppCtx, channel: ChannelId) {
    let Some(c) = ctx.peek(|s| s.channel(channel).cloned()) else {
        return;
    };
    let Some(guild) = c.guild_id else { return };
    let req = CreateChannelRequest {
        name: format!("{}-copy", c.name)
            .chars()
            .take(miackalvin_proto::limits::CHANNEL_NAME_MAX)
            .collect(),
        kind: c.kind,
        topic: c.topic.clone(),
        parent_id: c.parent_id,
        position: Some(c.position + 1),
        nsfw: c.nsfw,
        e2ee: c.e2ee,
        overwrites: c.overwrites.clone(),
        bitrate: c.bitrate,
        user_limit: c.user_limit,
        slowmode_secs: c.slowmode_secs,
        available_tags: c
            .available_tags
            .iter()
            .map(|t| miackalvin_proto::rest::NewForumTag {
                id: None,
                name: t.name.clone(),
                emoji: t.emoji.clone(),
                moderated: t.moderated,
            })
            .collect(),
    };
    ctx.spawn("Couldn't duplicate channel", move |cl| async move {
        let ch = cl.http().create_channel(guild, &req).await?;
        cl.store()
            .apply(&miackalvin_proto::gateway::Event::ChannelCreate(ch));
        Ok(())
    });
}

/// Right-click menu for a sidebar channel or category.
pub fn open_menu(ctx: AppCtx, channel: ChannelId, ev: &web_sys::MouseEvent) {
    let entries = manage_entries(ctx, channel, true);
    if entries.is_empty() {
        return;
    }
    ev.prevent_default();
    ctx.ui.context_menu.set(Some(ContextMenuState {
        x: ev.client_x() as f64,
        y: ev.client_y() as f64,
        entries,
    }));
}

/// Channel-management menu entries (create in category, edit, permissions,
/// duplicate, delete). With `include_basics`, also "mark as read" and the
/// developer-mode "copy ID" (omit them when merging with the community menu,
/// which already has both).
pub fn manage_entries(ctx: AppCtx, channel: ChannelId, include_basics: bool) -> Vec<MenuEntry> {
    let Some(c) = ctx.peek(|s| s.channel(channel).cloned()) else {
        return vec![];
    };
    let Some(guild) = c.guild_id else {
        return vec![];
    };
    let perms = ctx.peek(|s| s.channel_permissions(channel));
    let guild_perms = ctx.peek(|s| s.guild_permissions(guild));
    let dev = ctx.store(Slices::SETTINGS, |s| s.settings().developer_mode);
    let is_category = c.kind == ChannelKind::Category;
    let mut entries = vec![];
    if include_basics && !is_category && c.kind.is_text() {
        entries.push(MenuEntry::item(
            t!("cs.mark_read"),
            IconName::Check,
            move || {
                ctx.spawn("Couldn't mark as read", move |cl| async move {
                    cl.ack(channel).await
                })
            },
        ));
    }
    if is_category && guild_perms.contains(Permissions::MANAGE_CHANNELS) {
        entries.push(MenuEntry::item(
            t!("cs.create_channel"),
            IconName::Plus,
            move || {
                ctx.ui.modal.set(Some(ModalKind::CreateChannel {
                    guild,
                    parent: Some(channel),
                    category: false,
                }))
            },
        ));
    }
    if can_edit(ctx, channel) {
        entries.push(MenuEntry::item(
            if is_category {
                t!("cs.edit_category")
            } else {
                t!("cs.edit_channel")
            },
            IconName::Settings,
            move || open_settings(ctx, channel, "overview"),
        ));
    }
    if perms.contains(Permissions::MANAGE_ROLES) {
        entries.push(MenuEntry::item(
            t!("cs.permissions"),
            IconName::Shield,
            move || open_settings(ctx, channel, "permissions"),
        ));
    }
    if !is_category && guild_perms.contains(Permissions::MANAGE_CHANNELS) {
        entries.push(MenuEntry::item(
            t!("cs.duplicate"),
            IconName::Copy,
            move || duplicate(ctx, channel),
        ));
    }
    if include_basics && dev {
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::item(
            t!("admin.copy_id"),
            IconName::Copy,
            move || crate::screens::admin::kit::copy(ctx, &channel.to_string()),
        ));
    }
    if perms.contains(Permissions::MANAGE_CHANNELS) {
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::danger(
            if is_category {
                t!("cs.delete_category")
            } else {
                t!("cs.delete_channel")
            },
            IconName::Trash,
            // Opens settings with the delete confirmation already showing.
            move || open_settings(ctx, channel, "delete"),
        ));
    }
    entries
}
