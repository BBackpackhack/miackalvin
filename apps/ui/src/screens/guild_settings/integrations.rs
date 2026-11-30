//! Integrations: installed bots (members flagged as bots, their managed role
//! and slash commands) and "add a bot" by application id with a permission
//! picker (your own applications are offered as quick picks).

use crate::components::*;
use crate::logic::admin_perms;
use crate::logic::format::hue_of;
use crate::screens::admin::kit::{Load, PermGrid, media, my_actor};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::models::{ApplicationCommand, BotApplication, Member};
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::rest::{AddBotRequest, MembersQuery, ReasonBody};
use miackalvin_proto::{GuildId, UserId};

#[component]
pub fn Integrations(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let bots = RwSignal::new(Load::<(Vec<Member>, Vec<ApplicationCommand>)>::Loading);
    let reload = move || {
        let Some(c) = ctx.client() else { return };
        bots.set(Load::Loading);
        leptos::task::spawn_local(async move {
            let mut all = vec![];
            let mut after = None;
            // Walk the member list (bots are rare; pages of 1000).
            let res: miackalvin_client_core::Result<()> = async {
                loop {
                    let page = c
                        .http()
                        .guild_members(
                            guild,
                            &MembersQuery {
                                after,
                                limit: Some(1000),
                                query: None,
                            },
                        )
                        .await?;
                    let n = page.len();
                    after = page.last().map(|m| m.user.id);
                    all.extend(page.into_iter().filter(|m| m.user.is_bot()));
                    if n < 1000 {
                        break;
                    }
                }
                Ok(())
            }
            .await;
            let cmds = c.http().guild_commands(guild).await.unwrap_or_default();
            let _ = bots.try_set(match res {
                Ok(()) => Load::Ready((all, cmds)),
                Err(e) => Load::Failed(e.user_message()),
            });
        });
    };
    reload();
    let adding = RwSignal::new(false);
    view! {
        <div class="row"><h1 class="grow">{t!("gs.integrations")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/>
            <Button icon=IconName::Plus on_click=move |_| adding.set(true)>{t!("gs.bot_add")}</Button>
        </div>
        <p class="muted gs-lead">{t!("gs.integrations.body")}</p>
        {move || match bots.get() {
            Load::Loading => view! { <Skeleton height="64px"/> }.into_any(),
            Load::Failed(e) => view! { <div class="form-error">{e}</div> }.into_any(),
            Load::Ready((list, _)) if list.is_empty() => view! { <EmptyState title=t!("gs.bot_none").to_string() body=t!("gs.bot_none.body")/> }.into_any(),
            Load::Ready((list, cmds)) => list.into_iter().map(|m| {
                let uid = m.user.id;
                let commands: Vec<String> = cmds.iter().filter(|c| c.application_id == uid).map(|c| format!("/{}", c.name)).collect();
                let name = m.shown_name().to_string();
                let roles = crate::screens::admin::kit::guild_roles(ctx, guild);
                let managed: Vec<_> = roles.into_iter().filter(|r| r.managed && m.roles.contains(&r.id)).collect();
                let perms = managed.iter().fold(Permissions::empty(), |a, r| a | r.permissions);
                let perm_names = admin_perms::names(perms);
                let can_kick = my_actor(ctx, guild).is_some_and(|a| a.is_admin() || a.has(Permissions::KICK_MEMBERS));
                view! {
                    <div class="card bot-row">
                        <Avatar name=name.clone() src=m.user.avatar.as_ref().and_then(|a| media(ctx, &a.key)) size=44 hue=hue_of(&uid.0)/>
                        <div class="grow col" style="gap:4px;min-width:0">
                            <div class="row" style="gap:6px"><b>{name.clone()}</b><span class="bot-tag">"BOT"</span><span class="faint">{format!("@{}", m.user.username)}</span></div>
                            <div class="faint" style="font-size:.82rem">
                                {if perm_names.is_empty() { "No extra permissions".to_string() } else { perm_names.join(", ") }}
                            </div>
                            {(!commands.is_empty()).then(|| view! { <div class="chip-row">{commands.into_iter().map(|c| view! { <span class="chip mono">{c}</span> }).collect_view()}</div> })}
                        </div>
                        <Button size=Size::Sm variant=Variant::DangerGhost disabled=Signal::derive(move || !can_kick) on_click=move |_| ctx.spawn("Couldn't remove bot", move |c| async move {
                            c.http().kick_member(guild, uid, &ReasonBody { reason: Some("Removed integration".into()) }).await?;
                            bots.update(|l| if let Load::Ready((v, _)) = l { v.retain(|x| x.user.id != uid) });
                            Ok(())
                        })>{t!("gs.bot_remove")}</Button>
                    </div>
                }
            }).collect_view().into_any(),
        }}
        <Show when=move || adding.get()>
            <AddBot guild=guild preset=None on_close=Callback::new(move |_| adding.set(false)) on_added=Callback::new(move |_| reload())/>
        </Show>
    }
}

/// Add a bot to `guild`. Also used by the developer portal's invite helper.
#[component]
pub fn AddBot(
    guild: GuildId,
    preset: Option<BotApplication>,
    on_close: Callback<()>,
    on_added: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let app_id = RwSignal::new(
        preset
            .as_ref()
            .map(|a| a.id.to_string())
            .unwrap_or_default(),
    );
    let perms = RwSignal::new(preset.as_ref().map(|a| a.permissions).unwrap_or_default());
    let mine = RwSignal::new(Vec::<BotApplication>::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    if preset.is_none()
        && let Some(c) = ctx.client()
    {
        leptos::task::spawn_local(async move {
            if let Ok(v) = c.http().applications().await {
                let _ = mine.try_set(v);
            }
        });
    }
    let actor = Signal::derive(move || my_actor(ctx, guild));
    let lock = Callback::new(move |flag: Permissions| -> Option<&'static str> {
        let a = actor.get()?;
        (!a.is_admin() && !a.has(flag)).then_some("You can't grant a permission you don't have.")
    });
    let submit = move |_| {
        let Ok(u) = uuid::Uuid::parse_str(app_id.get_untracked().trim()) else {
            error.set(Some("That isn't a valid application id.".into()));
            return;
        };
        let req = AddBotRequest {
            application_id: UserId(u),
            permissions: perms.get_untracked(),
        };
        busy.set(true);
        ctx.spawn("Couldn't add bot", move |c| async move {
            let r = c.http().add_bot(guild, &req).await;
            busy.set(false);
            match r {
                Ok(_) => {
                    ctx.toaster.success(t!("gs.bot_added"));
                    on_added.run(());
                    on_close.run(());
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            Ok(())
        });
    };
    let guild_name = ctx
        .peek(|s| s.guild(guild).map(|g| g.guild.name.clone()))
        .unwrap_or_default();
    view! {
        <Modal on_close=on_close size=ModalSize::Lg title=t!("gs.bot_add").to_string() subtitle=format!("to {guild_name}") sticky=true>
            <div class="modal-body col">
                <Input value=app_id label=t!("gs.bot_app_id") placeholder="019a…" hint="Ask the bot's developer for its application id." icon=IconName::Key/>
                {move || {
                    let v = mine.get();
                    (!v.is_empty()).then(|| view! {
                        <div class="field"><span class="field-label">{t!("gs.bot_yours")}</span>
                            <div class="chip-row">
                                {v.into_iter().map(|a| {
                                    let id = a.id.to_string();
                                    let p = a.permissions;
                                    view! { <button type="button" class="chip chip-btn" on:click=move |_| { app_id.set(id.clone()); perms.set(p); }>{a.user.shown_name().to_string()}</button> }
                                }).collect_view()}
                            </div>
                        </div>
                    })
                }}
                <h4>{t!("gs.bot_perms")}</h4>
                <PermGrid value=Signal::derive(move || perms.get()) on_change=Callback::new(move |p| perms.set(p)) lock=lock/>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=submit>{t!("gs.bot_authorize")}</Button>
            </div>
        </Modal>
    }
}
