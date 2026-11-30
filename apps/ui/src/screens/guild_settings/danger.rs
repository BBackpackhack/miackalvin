//! Owner-only danger zone: transfer ownership to another member and delete
//! the server. Both require typing the server name.

use crate::components::*;
use crate::logic::format::hue_of;
use crate::screens::admin::kit::{TypeToConfirm, media};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::GuildId;
use miackalvin_proto::models::Member;
use miackalvin_proto::rest::{MembersQuery, UpdateGuildRequest};

#[component]
pub fn DangerZone(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let name = move || {
        ctx.store(Slices::GUILDS, |s| {
            s.guild(guild)
                .map(|g| g.guild.name.clone())
                .unwrap_or_default()
        })
    };
    let query = RwSignal::new(String::new());
    let results = RwSignal::new(Vec::<Member>::new());
    let target = RwSignal::new(None::<Member>);
    let confirm_transfer = RwSignal::new(false);
    let confirm_delete = RwSignal::new(false);
    let me = ctx.peek(|s| s.my_user_id());
    let search = move || {
        let q = query.get_untracked();
        if q.trim().is_empty() {
            results.set(vec![]);
            return;
        }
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
                let _ = results.try_set(
                    v.into_iter()
                        .filter(|m| Some(m.user.id) != me && !m.user.is_bot())
                        .collect(),
                );
            }
        });
    };
    let transfer = move |_| {
        let Some(m) = target.get_untracked() else {
            return;
        };
        let uid = m.user.id;
        ctx.spawn("Couldn't transfer ownership", move |c| async move {
            let g = c
                .http()
                .update_guild(
                    guild,
                    &UpdateGuildRequest {
                        owner_id: Some(uid),
                        ..Default::default()
                    },
                )
                .await?;
            c.store()
                .apply(&miackalvin_proto::gateway::Event::GuildUpdate(g));
            ctx.toaster.success(t!("gs.transferred"));
            ctx.ui.modal.set(None);
            Ok(())
        });
    };
    let delete = move |_| {
        ctx.spawn("Couldn't delete server", move |c| async move {
            c.http().delete_guild(guild).await?;
            ctx.ui.modal.set(None);
            ctx.open_home();
            Ok(())
        });
    };
    view! {
        <h1>{t!("gs.danger")}</h1>
        <div class="settings-section danger-card card">
            <h3>{t!("gs.transfer")}</h3>
            <p class="muted">{t!("gs.transfer.body")}</p>
            <Input value=query placeholder=t!("gs.member_search").to_string() icon=IconName::Search on_enter=Callback::new(move |_| search())/>
            <div class="col" style="gap:4px">
                {move || results.get().into_iter().map(|m| {
                    let uid = m.user.id;
                    let m2 = m.clone();
                    view! {
                        <button type="button" class=move || if target.with(|t| t.as_ref().is_some_and(|t| t.user.id == uid)) { "pick-row selected" } else { "pick-row" }
                            on:click=move |_| target.set(Some(m2.clone()))>
                            <Avatar name=m.shown_name().to_string() src=m.user.avatar.as_ref().and_then(|a| media(ctx, &a.key)) size=28 hue=hue_of(&uid.0)/>
                            <span class="grow">{m.shown_name().to_string()}</span><span class="faint">{format!("@{}", m.user.username)}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
            <div class="row">
                <Button variant=Variant::Secondary on_click=move |_| search()>{t!("common.search")}</Button>
                <Button variant=Variant::Danger disabled=Signal::derive(move || target.get().is_none()) on_click=move |_| confirm_transfer.set(true)>
                    {move || target.get().map(|m| format!("Transfer to {}", m.shown_name())).unwrap_or_else(|| t!("gs.transfer").to_string())}
                </Button>
            </div>
        </div>
        <div class="settings-section danger-card card">
            <h3>{t!("gs.delete")}</h3>
            <p class="muted">{t!("gs.delete.body")}</p>
            <div><Button variant=Variant::Danger icon=IconName::Trash on_click=move |_| confirm_delete.set(true)>{t!("gs.delete")}</Button></div>
        </div>
        <Show when=move || confirm_transfer.get()>
            <TypeToConfirm title=t!("gs.transfer") body=format!("{} will become the owner and you'll lose owner powers. Type the server name to confirm.", target.get_untracked().map(|m| m.shown_name().to_string()).unwrap_or_default())
                expected=name() confirm_label=t!("gs.transfer")
                on_confirm=Callback::new(transfer) on_close=Callback::new(move |_| confirm_transfer.set(false))/>
        </Show>
        <Show when=move || confirm_delete.get()>
            <TypeToConfirm title=t!("gs.delete") body=t!("gs.delete.confirm")
                expected=name() confirm_label=t!("gs.delete")
                on_confirm=Callback::new(delete) on_close=Callback::new(move |_| confirm_delete.set(false))/>
        </Show>
    }
}
