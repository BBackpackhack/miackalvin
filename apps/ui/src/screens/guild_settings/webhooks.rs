//! Webhooks (guild-wide or for one channel): create, rename, avatar, move to
//! another channel, delete. The execute URL contains the token, which the
//! server only returns once — on creation — so it's shown in a one-time
//! dialog with a copy button.

use crate::components::*;
use crate::logic::admin::webhook_url;
use crate::logic::{dates, format::hue_of};
use crate::screens::admin::kit::{
    ChannelSelect, FileButton, Load, copy, is_text_channel, load_into, media, render_load,
    upload_file,
};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::Webhook;
use miackalvin_proto::rest::{CreateWebhookRequest, Patch, UpdateWebhookRequest, UploadKind};
use miackalvin_proto::{ChannelId, GuildId, validate};

#[component]
pub fn Webhooks(guild: GuildId, channel: Option<ChannelId>) -> impl IntoView {
    let ctx = use_app();
    let list = RwSignal::new(Load::<Vec<Webhook>>::Loading);
    let reload = move || {
        load_into(ctx, list, move |c| async move {
            match channel {
                Some(ch) => c.http().channel_webhooks(ch).await,
                None => c.http().guild_webhooks(guild).await,
            }
        })
    };
    reload();
    let creating = RwSignal::new(false);
    let fresh = RwSignal::new(None::<Webhook>);
    view! {
        <div class="row">
            {channel.is_none().then(|| view! { <h1 class="grow">{t!("gs.webhooks")}</h1> })}
            {channel.is_some().then(|| view! { <span class="grow"></span> })}
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/>
            <Button icon=IconName::Plus on_click=move |_| creating.set(true)>{t!("gs.webhook_create")}</Button>
        </div>
        <p class="muted gs-lead">{t!("gs.webhooks.body")}</p>
        {move || render_load(list.get(), move |v: Vec<Webhook>| {
            if v.is_empty() {
                return view! { <EmptyState title=t!("gs.webhook_none").to_string()/> }.into_any();
            }
            v.into_iter().map(|w| view! {
                <WebhookRow guild=guild hook=w
                    on_changed=Callback::new(move |w: Webhook| list.update(|l| if let Load::Ready(v) = l {
                        if channel.is_some_and(|c| c != w.channel_id) { v.retain(|x| x.id != w.id) }
                        else if let Some(x) = v.iter_mut().find(|x| x.id == w.id) { *x = w }
                    }))
                    on_deleted=Callback::new(move |id| list.update(|l| if let Load::Ready(v) = l { v.retain(|x| x.id != id) }))/>
            }).collect_view().into_any()
        })}
        <Show when=move || creating.get()>
            <CreateWebhook guild=guild channel=channel on_close=Callback::new(move |_| creating.set(false))
                on_created=Callback::new(move |w: Webhook| {
                    let mut stored = w.clone();
                    stored.token = None;
                    list.update(|l| if let Load::Ready(v) = l { v.push(stored) });
                    fresh.set(Some(w));
                })/>
        </Show>
        {move || fresh.get().map(|w| {
            let url = w.token.as_deref().map(|tok| webhook_url(&crate::platform::origin(), &w.id.to_string(), tok)).unwrap_or_default();
            let u2 = url.clone();
            view! {
                <Modal on_close=move |_| fresh.set(None) size=ModalSize::Md title=t!("gs.webhook_url").to_string() sticky=true>
                    <div class="modal-body col">
                        <div class="notice warn"><Icon name=IconName::Alert class="icon-sm"/>{t!("gs.webhook_url.once")}</div>
                        <div class="copy-field"><code class="grow">{url}</code>
                            <Button size=Size::Sm on_click=move |_| copy(ctx, &u2)>{t!("common.copy")}</Button></div>
                        <p class="field-hint">{t!("gs.webhook_url.usage")}</p>
                    </div>
                    <div class="modal-footer"><Button on_click=move |_| fresh.set(None)>{t!("common.done")}</Button></div>
                </Modal>
            }
        })}
    }
}

#[component]
fn CreateWebhook(
    guild: GuildId,
    channel: Option<ChannelId>,
    on_close: Callback<()>,
    on_created: Callback<Webhook>,
) -> impl IntoView {
    let ctx = use_app();
    let name = RwSignal::new(crate::logic::admin::DEFAULT_WEBHOOK_NAME.to_string());
    let chan = RwSignal::new(channel.or_else(|| ctx.peek(|s| s.default_channel(guild))));
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let submit = move |_| {
        let n = name.get_untracked().trim().to_string();
        if let Err(e) = validate::display_text(&n, 1, 80) {
            error.set(Some(format!("Name {e}.")));
            return;
        }
        let Some(ch) = chan.get_untracked() else {
            error.set(Some("Choose a channel.".into()));
            return;
        };
        busy.set(true);
        ctx.spawn("Couldn't create webhook", move |c| async move {
            let r = c
                .http()
                .create_webhook(
                    ch,
                    &CreateWebhookRequest {
                        name: n,
                        avatar: None,
                    },
                )
                .await;
            busy.set(false);
            match r {
                Ok(w) => {
                    on_created.run(w);
                    on_close.run(());
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            Ok(())
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=t!("gs.webhook_create").to_string()>
            <div class="modal-body col">
                <Input value=name label=t!("gs.name") maxlength=80usize required=true autofocus=true/>
                {channel.is_none().then(|| view! {
                    <ChannelSelect guild=guild label=t!("gs.invite_channel") filter=is_text_channel none_label=t!("admin.choose")
                        value=Signal::derive(move || chan.get()) on_change=Callback::new(move |v| chan.set(v))/>
                })}
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=submit>{t!("gs.webhook_create")}</Button>
            </div>
        </Modal>
    }
}

#[component]
fn WebhookRow(
    guild: GuildId,
    hook: Webhook,
    on_changed: Callback<Webhook>,
    on_deleted: Callback<miackalvin_proto::WebhookId>,
) -> impl IntoView {
    let ctx = use_app();
    let id = hook.id;
    let name = RwSignal::new(hook.name.clone());
    let original = StoredValue::new(hook.clone());
    let confirm = RwSignal::new(false);
    let creator = ctx.store(Slices::USERS | Slices::MEMBERS, |s| {
        s.display_name(Some(guild), hook.creator_id)
    });
    let update = move |req: UpdateWebhookRequest| {
        ctx.spawn("Couldn't update webhook", move |c| async move {
            let w = c.http().update_webhook(id, &req).await?;
            original.set_value(w.clone());
            on_changed.run(w);
            Ok(())
        });
    };
    let rename = move || {
        let n = name.get_untracked().trim().to_string();
        if n.is_empty() || original.with_value(|o| o.name == n) {
            return;
        }
        update(UpdateWebhookRequest {
            name: Some(n),
            ..Default::default()
        });
    };
    let avatar = move |f: web_sys::File| {
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            match upload_file(&c, UploadKind::Avatar, f).await {
                Ok(u) => update(UpdateWebhookRequest {
                    avatar: Patch::Set(u.upload_id.to_string()),
                    ..Default::default()
                }),
                Err(e) => ctx.toaster.error(t!("admin.upload_failed"), e),
            }
        });
    };
    let src = hook.avatar.as_ref().and_then(|a| media(ctx, &a.key));
    view! {
        <div class="webhook-row card">
            <Avatar name=hook.name.clone() src=src size=44 hue=hue_of(&id.0)/>
            <div class="col grow" style="gap:6px;min-width:0">
                <div class="row" style="flex-wrap:wrap">
                    <input class="input input-inline" aria-label=t!("gs.name") maxlength="80" prop:value=move || name.get()
                        on:input=move |ev| name.set(event_target_value(&ev)) on:blur=move |_| rename()
                        on:keydown=move |ev: web_sys::KeyboardEvent| if ev.key() == "Enter" { rename() }/>
                    <FileButton label=t!("gs.webhook_avatar") accept="image/*" small=true variant=Variant::Ghost on_file=Callback::new(avatar)/>
                </div>
                <div class="row" style="gap:10px;align-items:flex-end;flex-wrap:wrap">
                    <ChannelSelect guild=guild label=t!("gs.invite_channel") filter=is_text_channel
                        value=Signal::derive(move || Some(original.with_value(|o| o.channel_id)))
                        on_change=Callback::new(move |v: Option<ChannelId>| if let Some(ch) = v { update(UpdateWebhookRequest { channel_id: Some(ch), ..Default::default() }) })/>
                    <span class="faint" style="font-size:.8rem">{format!("Created by {creator} · {}", dates::short_date(dates::local(hook.created_at)))}</span>
                </div>
            </div>
            <IconButton icon=IconName::Copy label=t!("admin.copy_id") small=true on_click=move |_| copy(ctx, &id.to_string())/>
            <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true on_click=move |_| confirm.set(true)/>
            <Show when=move || confirm.get()>
                <ConfirmDialog title=t!("gs.webhook_delete").to_string() body=format!("Delete “{}”? Anything posting through it will stop working.", name.get_untracked())
                    confirm_label=t!("admin.delete").to_string() danger=true
                    on_confirm=Callback::new(move |_| ctx.spawn("Couldn't delete webhook", move |c| async move {
                        c.http().delete_webhook(id).await?;
                        on_deleted.run(id);
                        Ok(())
                    }))
                    on_close=Callback::new(move |_| confirm.set(false))/>
            </Show>
        </div>
    }
}
