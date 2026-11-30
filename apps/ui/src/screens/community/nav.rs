//! Navigation for community features: jump to a message in context (around
//! load + highlight flash), open threads beside their parent, internal link
//! handling and link copying.

use super::{Panel, community};
use crate::logic::community_links::{
    InternalLink, channel_link, message_link, parse_internal_link,
};
use crate::state::{AppCtx, ModalKind};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::Client;
use miackalvin_proto::models::{Channel, Message};
use miackalvin_proto::{ChannelId, GuildId, MessageId};
use std::time::Duration;

/// Base URL used in shareable links.
pub fn origin(ctx: &AppCtx) -> String {
    let base = ctx
        .client()
        .map(|c| c.http().base_url().to_string())
        .unwrap_or_default();
    if base.is_empty() {
        crate::platform::origin()
    } else {
        base
    }
}

pub fn message_url(
    ctx: &AppCtx,
    guild: Option<GuildId>,
    channel: ChannelId,
    message: MessageId,
) -> String {
    message_link(&origin(ctx), guild, channel, message)
}

pub fn channel_url(ctx: &AppCtx, guild: Option<GuildId>, channel: ChannelId) -> String {
    channel_link(&origin(ctx), guild, channel)
}

pub fn copy(ctx: &AppCtx, text: &str) {
    crate::platform::copy_to_clipboard(text);
    ctx.toaster.success(t!("common.copied"));
}

pub fn copy_message_link(ctx: &AppCtx, m: &Message) {
    copy(ctx, &message_url(ctx, m.guild_id, m.channel_id, m.id));
}

/// Make sure a channel (typically a thread, which READY doesn't include) is
/// in the store, fetching it if needed.
pub async fn ensure_channel(
    c: &Client,
    channel: ChannelId,
) -> miackalvin_client_core::Result<Channel> {
    if let Some(ch) = c.store().read(|s| s.channel(channel).cloned()) {
        return Ok(ch);
    }
    let ch = c.http().channel(channel).await?;
    c.store().mutate(|s| s.insert_channel(&ch));
    Ok(ch)
}

/// Select a channel in the shell without (re)loading its history, so a
/// window loaded `?around=` a message isn't replaced by the latest page.
fn select(ctx: AppCtx, ch: &Channel) {
    let prev_guild = ctx.ui.guild.get_untracked();
    ctx.ui.guild.set(ch.guild_id);
    ctx.ui.channel.set(Some(ch.id));
    ctx.ui.nav_open.set(false);
    ctx.ui.pins_open.set(false);
    ctx.ui.editing.set(None);
    if let Some(g) = ch.guild_id {
        ctx.ui.last_channel.update(|m| {
            m.insert(g, ch.id);
        });
        if prev_guild != Some(g)
            && let Some(c) = ctx.client()
        {
            c.subscribe_guild(g, vec![ch.id]);
        }
    }
}

/// Flash a message once the list had a chance to render it.
fn flash(ctx: AppCtx, message: MessageId) {
    set_timeout(
        move || ctx.ui.highlight.set(Some(message)),
        Duration::from_millis(80),
    );
}

/// Open a thread in the side panel (and its parent in the main area).
pub fn open_thread(ctx: AppCtx, thread: ChannelId) {
    ctx.spawn("Couldn't open thread", move |c| async move {
        let ch = ensure_channel(&c, thread).await?;
        if let Some(parent) = ch.parent_id
            && ctx.ui.channel.get_untracked() != Some(parent)
            && c.store().read(|s| s.channel(parent).is_some())
        {
            ctx.open_channel(parent);
        }
        community().panel.set(Some(Panel::Thread(thread)));
        Ok(())
    });
}

/// Show a message in context: load the history around it, select its
/// channel (threads open in the side panel) and flash it.
pub fn jump_to_message(ctx: AppCtx, channel: ChannelId, message: MessageId) {
    let toaster = ctx.toaster;
    let Some(c) = ctx.client() else { return };
    leptos::task::spawn_local(async move {
        let ch = match ensure_channel(&c, channel).await {
            Ok(ch) => ch,
            Err(e) => {
                toaster.error(t!("cm.nav.no_access"), e.user_message());
                return;
            }
        };
        if let Err(e) = c.jump_to(channel, message).await {
            toaster.error(t!("cm.nav.jump_failed"), e.user_message());
            return;
        }
        if ch.kind.is_thread() {
            if let Some(parent) = ch.parent_id
                && ctx.ui.channel.get_untracked() != Some(parent)
                && c.store().read(|s| s.channel(parent).is_some())
            {
                ctx.open_channel(parent);
            }
            if community().panel.get_untracked() != Some(Panel::Thread(channel)) {
                community().panel.set(Some(Panel::Thread(channel)));
            }
        } else if ctx.ui.channel.get_untracked() != Some(channel) {
            select(ctx, &ch);
        }
        flash(ctx, message);
    });
}

/// Open a channel by id (threads go to the side panel).
pub fn open_any_channel(ctx: AppCtx, channel: ChannelId) {
    let toaster = ctx.toaster;
    let Some(c) = ctx.client() else { return };
    leptos::task::spawn_local(async move {
        match ensure_channel(&c, channel).await {
            Ok(ch) if ch.kind.is_thread() => open_thread(ctx, channel),
            Ok(_) => ctx.open_channel(channel),
            Err(e) => toaster.error(t!("cm.nav.no_access"), e.user_message()),
        }
    });
}

/// Handle a click on a link that points at this instance. Returns `true`
/// when the link was handled in-app.
pub fn open_internal_link(ctx: AppCtx, url: &str) -> bool {
    match parse_internal_link(url, &origin(&ctx)) {
        Some(InternalLink::Message {
            channel, message, ..
        }) => {
            jump_to_message(ctx, channel, message);
            true
        }
        Some(InternalLink::Channel { channel, .. }) => {
            open_any_channel(ctx, channel);
            true
        }
        Some(InternalLink::Invite(code)) => {
            ctx.ui.modal.set(Some(ModalKind::JoinGuild(Some(code))));
            true
        }
        None => false,
    }
}

/// Open the link in the address bar (the server serves the SPA for any path)
/// once, then reset the URL.
pub fn handle_initial_url(ctx: AppCtx) {
    let Some(w) = crate::platform::window() else {
        return;
    };
    let Ok(path) = w.location().pathname() else {
        return;
    };
    if path == "/" || path.is_empty() {
        return;
    }
    if open_internal_link(ctx, &path)
        && let Ok(h) = w.history()
    {
        let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some("/"));
    }
}
