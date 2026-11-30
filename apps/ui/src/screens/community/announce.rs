//! Announcement channels: follow into one of your channels, publish
//! (crosspost) messages to followers.

use crate::components::*;
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::models::ChannelKind;
use miackalvin_proto::rest::FollowChannelRequest;
use miackalvin_proto::{ChannelId, MessageId, Permissions};

/// Crosspost a message to every following channel.
pub fn publish(ctx: AppCtx, channel: ChannelId, message: MessageId) {
    ctx.spawn("Couldn't publish message", move |c| async move {
        c.http().crosspost(channel, message).await?;
        ctx.toaster.success(t!("cm.announce.published_toast"));
        Ok(())
    });
}

/// Targets: unencrypted text channels where we have MANAGE_WEBHOOKS,
/// grouped by guild: `(guild name, [(channel, name)])`.
fn targets(ctx: &AppCtx, source: ChannelId) -> Vec<(String, Vec<(ChannelId, String)>)> {
    ctx.peek(|s| {
        let mut out: Vec<(String, Vec<(ChannelId, String)>)> = s
            .guilds()
            .map(|g| {
                let mut chans: Vec<(ChannelId, String, i32)> = s
                    .channels()
                    .filter(|c| {
                        c.guild_id == Some(g.guild.id)
                            && c.kind == ChannelKind::Text
                            && !c.e2ee
                            && c.id != source
                            && s.can(
                                c.id,
                                Permissions::VIEW_CHANNEL | Permissions::MANAGE_WEBHOOKS,
                            )
                    })
                    .map(|c| (c.id, c.name.clone(), c.position))
                    .collect();
                chans.sort_by_key(|c| (c.2, c.0));
                (
                    g.guild.name.clone(),
                    chans.into_iter().map(|(id, n, _)| (id, n)).collect(),
                )
            })
            .filter(|(_, c): &(String, Vec<_>)| !c.is_empty())
            .collect();
        out.sort_by_key(|g| g.0.to_lowercase());
        out
    })
}

#[component]
pub fn FollowModal(channel: ChannelId, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let name = ctx.peek(|s| s.channel_name(channel));
    let groups = targets(&ctx, channel);
    let guild_idx = RwSignal::new(0usize);
    let target = RwSignal::new(groups.first().and_then(|g| g.1.first()).map(|c| c.0));
    let busy = RwSignal::new(false);
    let groups = StoredValue::new(groups);
    let follow = move || {
        let Some(t) = target.get_untracked() else {
            return;
        };
        busy.set(true);
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            match c
                .http()
                .follow_channel(
                    channel,
                    &FollowChannelRequest {
                        target_channel_id: t,
                    },
                )
                .await
            {
                Ok(()) => {
                    ctx.toaster.success(t!("cm.follow.done"));
                    on_close.run(());
                }
                Err(e) => {
                    busy.set(false);
                    ctx.toaster.error(t!("cm.follow.failed"), e.user_message());
                }
            }
        });
    };
    let empty = groups.with_value(|g| g.is_empty());
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=t!("cm.follow.title", channel = name) subtitle=t!("cm.follow.subtitle").to_string()>
            <div class="modal-body">
                {if empty {
                    view! { <p class="muted">{t!("cm.follow.no_targets")}</p> }.into_any()
                } else {
                    let guild_opts: Vec<(String, String)> = groups.with_value(|g| g.iter().enumerate().map(|(i, (n, _))| (i.to_string(), n.clone())).collect());
                    view! {
                        <Select
                            label=t!("cm.follow.server")
                            value=Signal::derive(move || guild_idx.get().to_string())
                            on_change=move |v: String| {
                                let i = v.parse().unwrap_or(0);
                                guild_idx.set(i);
                                target.set(groups.with_value(|g| g.get(i).and_then(|g| g.1.first()).map(|c| c.0)));
                            }
                            options=guild_opts
                        />
                        {move || {
                            let opts: Vec<(String, String)> = groups.with_value(|g| {
                                g.get(guild_idx.get()).map(|(_, c)| c.iter().map(|(id, n)| (id.to_string(), format!("#{n}"))).collect()).unwrap_or_default()
                            });
                            view! {
                                <Select
                                    label=t!("cm.follow.channel")
                                    value=Signal::derive(move || target.get().map(|t| t.to_string()).unwrap_or_default())
                                    on_change=move |v: String| target.set(v.parse().ok())
                                    options=opts
                                />
                            }
                        }}
                        <p class="field-hint">{t!("cm.follow.hint")}</p>
                    }.into_any()
                }}
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy disabled=Signal::derive(move || target.get().is_none()) on_click=move |_| follow()>{t!("cm.follow.button")}</Button>
            </div>
        </Modal>
    }
}
