//! Bot developer portal (user settings → Applications): create a bot
//! application (token shown once), reset its token, edit profile / default
//! permissions / interactions URL, define slash commands with a form editor
//! (or raw JSON), add it to a server, delete it.

use super::kit::{
    FileButton, Load, PermGrid, TypeToConfirm, copy, load_into, media, render_load, upload_file,
};
use crate::components::*;
use crate::logic::admin::{
    OPTION_KINDS, choices_text, command_name, has_choices, parse_choices, validate_commands,
};
use crate::logic::format::hue_of;
use crate::screens::guild_settings::AddBot;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{
    ApplicationCommand, BotApplication, CommandOption, CommandOptionKind,
};
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::rest::{
    CreateApplicationRequest, NewCommand, Patch, UpdateApplicationRequest, UploadKind,
};
use miackalvin_proto::{GuildId, UserId, validate};

#[component]
pub fn ApplicationsSettings() -> impl IntoView {
    let ctx = use_app();
    let apps = RwSignal::new(Load::<Vec<BotApplication>>::Loading);
    let reload = move || load_into(ctx, apps, |c| async move { c.http().applications().await });
    reload();
    let selected = RwSignal::new(None::<UserId>);
    let creating = RwSignal::new(false);
    let token = RwSignal::new(None::<(String, String)>);
    view! {
        <h1>{t!("admin.apps")}</h1>
        <p class="muted gs-lead">{t!("admin.apps.body")}</p>
        {move || match selected.get() {
            Some(id) => view! {
                <AppEditor app_id=id apps=apps on_back=Callback::new(move |_| selected.set(None))
                    on_token=Callback::new(move |t: (String, String)| token.set(Some(t)))/>
            }.into_any(),
            None => view! {
                <div class="row" style="margin-bottom:12px">
                    <span class="grow"></span>
                    <Button icon=IconName::Plus on_click=move |_| creating.set(true)>{t!("admin.app_create")}</Button>
                </div>
                {move || render_load(apps.get(), move |v: Vec<BotApplication>| {
                    if v.is_empty() {
                        return view! { <EmptyState title=t!("admin.app_none").to_string() body=t!("admin.app_none.body")/> }.into_any();
                    }
                    view! {
                        <div class="app-grid">
                            {v.into_iter().map(|a| {
                                let id = a.id;
                                view! {
                                    <button type="button" class="app-card" on:click=move |_| selected.set(Some(id))>
                                        <Avatar name=a.user.shown_name().to_string() src=a.user.avatar.as_ref().and_then(|x| media(ctx, &x.key)) size=56 hue=hue_of(&id.0)/>
                                        <b class="ellipsis">{a.user.shown_name().to_string()}</b>
                                        <span class="faint ellipsis">{if a.description.is_empty() { "No description".to_string() } else { a.description.clone() }}</span>
                                        {a.public.then(|| view! { <span class="pill-tag">{t!("admin.app_public")}</span> })}
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any()
                })}
            }.into_any(),
        }}
        <Show when=move || creating.get()>
            <CreateApp on_close=Callback::new(move |_| creating.set(false))
                on_created=Callback::new(move |a: BotApplication| {
                    if let Some(tok) = a.token.clone() { token.set(Some((a.user.shown_name().to_string(), tok))); }
                    let mut stored = a.clone();
                    stored.token = None;
                    apps.update(|l| if let Load::Ready(v) = l { v.push(stored) });
                    selected.set(Some(a.id));
                })/>
        </Show>
        {move || token.get().map(|(name, tok)| {
            let t2 = tok.clone();
            view! {
                <Modal on_close=move |_| token.set(None) size=ModalSize::Md title=format!("Token for {name}") sticky=true>
                    <div class="modal-body col">
                        <div class="notice warn"><Icon name=IconName::Alert class="icon-sm"/>{t!("admin.token_once")}</div>
                        <div class="copy-field"><code class="grow token-text">{tok}</code>
                            <Button size=Size::Sm on_click=move |_| copy(ctx, &t2)>{t!("common.copy")}</Button></div>
                        <p class="field-hint">{t!("admin.token_usage")}</p>
                    </div>
                    <div class="modal-footer"><Button on_click=move |_| token.set(None)>{t!("common.done")}</Button></div>
                </Modal>
            }
        })}
    }
}

#[component]
fn CreateApp(on_close: Callback<()>, on_created: Callback<BotApplication>) -> impl IntoView {
    let ctx = use_app();
    let name = RwSignal::new(String::new());
    let desc = RwSignal::new(String::new());
    let public = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let submit = move |_| {
        let n = name.get_untracked().trim().to_lowercase();
        if let Err(e) = validate::username(&n) {
            error.set(Some(format!(
                "Bot username {e} (lowercase letters, digits, _ and .)."
            )));
            return;
        }
        let req = CreateApplicationRequest {
            name: n,
            description: desc.get_untracked(),
            public: public.get_untracked(),
            permissions: Permissions::empty(),
        };
        busy.set(true);
        ctx.spawn("Couldn't create application", move |c| async move {
            let r = c.http().create_application(&req).await;
            busy.set(false);
            match r {
                Ok(a) => {
                    on_created.run(a);
                    on_close.run(());
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            Ok(())
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=t!("admin.app_create").to_string()>
            <div class="modal-body col">
                <Input value=name label=t!("admin.app_username") placeholder="my_bot" maxlength=32usize required=true autofocus=true hint="This becomes the bot account's @username."/>
                <TextArea value=desc label=t!("gs.description") maxlength=400usize rows=3/>
                <SwitchRow title=t!("admin.app_public") description=t!("admin.app_public.body") checked=Signal::derive(move || public.get()) on_toggle=move |v| public.set(v)/>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=submit>{t!("admin.app_create")}</Button>
            </div>
        </Modal>
    }
}

#[component]
fn AppEditor(
    app_id: UserId,
    apps: RwSignal<Load<Vec<BotApplication>>>,
    on_back: Callback<()>,
    on_token: Callback<(String, String)>,
) -> impl IntoView {
    let ctx = use_app();
    let app = Signal::derive(move || {
        apps.with(|l| {
            l.ready()
                .and_then(|v| v.iter().find(|a| a.id == app_id).cloned())
        })
    });
    let Some(a0) = app.get_untracked() else {
        return view! { <Spinner/> }.into_any();
    };
    let tab = RwSignal::new("general");
    let name = RwSignal::new(a0.user.username.clone());
    let desc = RwSignal::new(a0.description.clone());
    let url = RwSignal::new(a0.interactions_url.clone().unwrap_or_default());
    let public = RwSignal::new(a0.public);
    let perms = RwSignal::new(a0.permissions);
    let avatar = RwSignal::new(None::<(String, String)>);
    let busy = RwSignal::new(false);
    let confirm_delete = RwSignal::new(false);
    let confirm_reset = RwSignal::new(false);
    let inviting = RwSignal::new(None::<GuildId>);
    let replace = move |a: BotApplication| {
        let mut stored = a;
        stored.token = None;
        apps.update(|l| {
            if let Load::Ready(v) = l
                && let Some(x) = v.iter_mut().find(|x| x.id == stored.id)
            {
                *x = stored
            }
        });
    };
    let dirty = Signal::derive(move || {
        app.get().is_some_and(|a| {
            name.get().trim() != a.user.username
                || desc.get() != a.description
                || url.get().trim() != a.interactions_url.clone().unwrap_or_default()
                || public.get() != a.public
                || perms.get() != a.permissions
                || avatar.get().is_some()
        })
    });
    let save = move |_| {
        let Some(a) = app.get_untracked() else { return };
        let u = url.get_untracked().trim().to_string();
        let req = UpdateApplicationRequest {
            name: (name.get_untracked().trim() != a.user.username)
                .then(|| name.get_untracked().trim().to_lowercase()),
            description: (desc.get_untracked() != a.description).then(|| desc.get_untracked()),
            public: (public.get_untracked() != a.public).then_some(public.get_untracked()),
            permissions: (perms.get_untracked() != a.permissions).then_some(perms.get_untracked()),
            avatar: avatar
                .get_untracked()
                .map(|(id, _)| Patch::Set(id))
                .unwrap_or(Patch::Keep),
            interactions_url: if u == a.interactions_url.clone().unwrap_or_default() {
                Patch::Keep
            } else if u.is_empty() {
                Patch::Clear
            } else {
                Patch::Set(u)
            },
        };
        let body = serde_json::to_value(&req).unwrap_or_default();
        busy.set(true);
        ctx.spawn("Couldn't save application", move |c| async move {
            let r = c.http().update_application(app_id, &body).await;
            busy.set(false);
            let a = r?;
            avatar.set(None);
            replace(a);
            ctx.toaster.success(t!("admin.saved"));
            Ok(())
        });
    };
    let reset = move |_| {
        if let Some(a) = app.get_untracked() {
            name.set(a.user.username.clone());
            desc.set(a.description.clone());
            url.set(a.interactions_url.clone().unwrap_or_default());
            public.set(a.public);
            perms.set(a.permissions);
            avatar.set(None);
        }
    };
    let pick_avatar = move |f: web_sys::File| {
        let Some(c) = ctx.client() else { return };
        let preview = crate::platform::object_url(&f).unwrap_or_default();
        leptos::task::spawn_local(async move {
            match upload_file(&c, UploadKind::Avatar, f).await {
                Ok(u) => avatar.set(Some((u.upload_id.to_string(), preview))),
                Err(e) => ctx.toaster.error(t!("admin.upload_failed"), e),
            }
        });
    };
    let reset_token = move |_| {
        ctx.spawn("Couldn't reset token", move |c| async move {
            let a = c.http().reset_application_token(app_id).await?;
            if let Some(tok) = a.token.clone() {
                on_token.run((a.user.shown_name().to_string(), tok));
            }
            replace(a);
            Ok(())
        });
    };
    let delete = move |_| {
        ctx.spawn("Couldn't delete application", move |c| async move {
            c.http().delete_application(app_id).await?;
            apps.update(|l| {
                if let Load::Ready(v) = l {
                    v.retain(|x| x.id != app_id)
                }
            });
            on_back.run(());
            Ok(())
        });
    };
    let manageable_guilds = move || {
        ctx.store(Slices::GUILDS | Slices::ROLES | Slices::ME, |s| {
            s.guilds()
                .filter(|g| {
                    s.guild_permissions(g.guild.id)
                        .contains(Permissions::MANAGE_GUILD)
                })
                .map(|g| (g.guild.id, g.guild.name.clone()))
                .collect::<Vec<_>>()
        })
    };
    let avatar_src = move || {
        avatar.get().map(|(_, p)| p).or_else(|| {
            app.get()
                .and_then(|a| a.user.avatar)
                .and_then(|x| media(ctx, &x.key))
        })
    };
    view! {
        <div class="row app-head">
            <IconButton icon=IconName::ChevronLeft label=t!("auth.back") on_click=move |_| on_back.run(())/>
            {move || app.get().map(|a| view! {
                <Avatar name=a.user.shown_name().to_string() src=Signal::derive(avatar_src) size=40 hue=hue_of(&app_id.0)/>
                <div class="grow col" style="gap:0">
                    <b>{a.user.shown_name().to_string()}</b>
                    <span class="faint mono" style="font-size:.78rem">{format!("ID {}", a.id)}</span>
                </div>
            })}
            <IconButton icon=IconName::Copy label=t!("admin.copy_id") small=true on_click=move |_| copy(ctx, &app_id.to_string())/>
        </div>
        <Tabs flat=true
            tabs=vec![TabItem::new("general", t!("admin.app_general")), TabItem::new("bot", t!("admin.app_bot")), TabItem::new("commands", t!("admin.app_commands")), TabItem::new("install", t!("admin.app_install"))]
            selected=Signal::derive(move || tab.get())
            on_select=move |id: &'static str| tab.set(id)/>
        <div class="app-body">
            {move || match tab.get() {
                "general" => view! {
                    <div class="col" style="gap:14px">
                        <div class="row" style="gap:12px">
                            <Avatar name=name.get_untracked() src=Signal::derive(avatar_src) size=72 hue=hue_of(&app_id.0)/>
                            <FileButton label=t!("gs.webhook_avatar") accept="image/*" small=true variant=Variant::Secondary on_file=Callback::new(pick_avatar)/>
                        </div>
                        <Input value=name label=t!("admin.app_username") maxlength=32usize/>
                        <TextArea value=desc label=t!("gs.description") maxlength=400usize rows=3/>
                        <Input value=url label=t!("admin.app_interactions_url") placeholder="https://bot.example.com/interactions" hint="Optional. Interactions are always delivered over the gateway; HTTPS delivery is used when set."/>
                        <SwitchRow title=t!("admin.app_public") description=t!("admin.app_public.body") checked=Signal::derive(move || public.get()) on_toggle=move |v| public.set(v)/>
                        <div class="card danger-card col">
                            <b>{t!("admin.app_delete")}</b>
                            <span class="muted">{t!("admin.app_delete.body")}</span>
                            <div><Button variant=Variant::Danger icon=IconName::Trash on_click=move |_| confirm_delete.set(true)>{t!("admin.app_delete")}</Button></div>
                        </div>
                    </div>
                }.into_any(),
                "bot" => view! {
                    <div class="col" style="gap:14px">
                        <div class="card col">
                            <b>{t!("admin.token")}</b>
                            <span class="muted">{t!("admin.token.body")}</span>
                            <div><Button variant=Variant::Secondary icon=IconName::Key on_click=move |_| confirm_reset.set(true)>{t!("admin.token_reset")}</Button></div>
                        </div>
                        <h3>{t!("admin.app_default_perms")}</h3>
                        <p class="muted">{t!("admin.app_default_perms.body")}</p>
                        <PermGrid value=Signal::derive(move || perms.get()) on_change=Callback::new(move |p| perms.set(p)) lock=Callback::new(|_| None)/>
                    </div>
                }.into_any(),
                "commands" => view! { <CommandsEditor app_id=app_id/> }.into_any(),
                _ => view! {
                    <div class="col" style="gap:12px">
                        <p class="muted">{t!("admin.app_install.body")}</p>
                        {move || {
                            let gs = manageable_guilds();
                            if gs.is_empty() {
                                return view! { <p class="faint">{t!("admin.app_install.none")}</p> }.into_any();
                            }
                            gs.into_iter().map(|(g, n)| view! {
                                <div class="pick-row static">
                                    <span class="grow">{n}</span>
                                    <Button size=Size::Sm on_click=move |_| inviting.set(Some(g))>{t!("gs.bot_add")}</Button>
                                </div>
                            }).collect_view().into_any()
                        }}
                        <div class="field"><span class="field-label">{t!("admin.app_id_share")}</span>
                            <div class="copy-field"><code class="grow">{app_id.to_string()}</code>
                                <Button size=Size::Sm on_click=move |_| copy(ctx, &app_id.to_string())>{t!("common.copy")}</Button></div>
                        </div>
                    </div>
                }.into_any(),
            }}
        </div>
        <SaveBar dirty=dirty busy=busy on_reset=Callback::new(reset) on_save=Callback::new(save)/>
        <Show when=move || confirm_reset.get()>
            <ConfirmDialog title=t!("admin.token_reset").to_string() body=t!("admin.token_reset.body").to_string()
                confirm_label=t!("admin.token_reset").to_string() danger=true
                on_confirm=Callback::new(reset_token) on_close=Callback::new(move |_| confirm_reset.set(false))/>
        </Show>
        <Show when=move || confirm_delete.get()>
            <TypeToConfirm title=t!("admin.app_delete") body=t!("admin.app_delete.confirm")
                expected=a0.user.username.clone() confirm_label=t!("admin.delete")
                on_confirm=Callback::new(delete) on_close=Callback::new(move |_| confirm_delete.set(false))/>
        </Show>
        {move || inviting.get().map(|g| view! {
            <AddBot guild=g preset=app.get_untracked() on_close=Callback::new(move |_| inviting.set(None)) on_added=Callback::new(|_| {})/>
        })}
    }
    .into_any()
}

use super::kit::SaveBar;

// ── slash command form editor ────────────────────────────────────────────

#[derive(Clone, Copy)]
struct OptRow {
    key: u64,
    kind: RwSignal<CommandOptionKind>,
    name: RwSignal<String>,
    desc: RwSignal<String>,
    required: RwSignal<bool>,
    choices: RwSignal<String>,
    sub: RwSignal<Vec<OptRow>>,
}

#[derive(Clone, Copy)]
struct CmdRow {
    key: u64,
    name: RwSignal<String>,
    desc: RwSignal<String>,
    restrict: RwSignal<bool>,
    perms: RwSignal<Permissions>,
    options: RwSignal<Vec<OptRow>>,
}

fn key() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static K: AtomicU64 = AtomicU64::new(1);
    K.fetch_add(1, Ordering::Relaxed)
}

impl OptRow {
    fn new() -> Self {
        Self {
            key: key(),
            kind: RwSignal::new(CommandOptionKind::String),
            name: RwSignal::new(String::new()),
            desc: RwSignal::new(String::new()),
            required: RwSignal::new(false),
            choices: RwSignal::new(String::new()),
            sub: RwSignal::new(vec![]),
        }
    }
    fn from(o: &CommandOption) -> Self {
        Self {
            key: key(),
            kind: RwSignal::new(o.kind),
            name: RwSignal::new(o.name.clone()),
            desc: RwSignal::new(o.description.clone()),
            required: RwSignal::new(o.required),
            choices: RwSignal::new(choices_text(&o.choices)),
            sub: RwSignal::new(o.options.iter().map(OptRow::from).collect()),
        }
    }
    fn value(&self) -> Result<CommandOption, String> {
        let kind = self.kind.get_untracked();
        Ok(CommandOption {
            kind,
            name: self.name.get_untracked().trim().to_string(),
            description: self.desc.get_untracked().trim().to_string(),
            required: self.required.get_untracked() && kind != CommandOptionKind::SubCommand,
            choices: if has_choices(kind) {
                parse_choices(kind, &self.choices.get_untracked())?
            } else {
                vec![]
            },
            options: if kind == CommandOptionKind::SubCommand {
                self.sub
                    .get_untracked()
                    .iter()
                    .map(OptRow::value)
                    .collect::<Result<_, _>>()?
            } else {
                vec![]
            },
        })
    }
}

impl CmdRow {
    fn new() -> Self {
        Self {
            key: key(),
            name: RwSignal::new(String::new()),
            desc: RwSignal::new(String::new()),
            restrict: RwSignal::new(false),
            perms: RwSignal::new(Permissions::empty()),
            options: RwSignal::new(vec![]),
        }
    }
    fn from(c: &NewCommand) -> Self {
        Self {
            key: key(),
            name: RwSignal::new(c.name.clone()),
            desc: RwSignal::new(c.description.clone()),
            restrict: RwSignal::new(c.default_member_permissions.is_some()),
            perms: RwSignal::new(c.default_member_permissions.unwrap_or_default()),
            options: RwSignal::new(c.options.iter().map(OptRow::from).collect()),
        }
    }
    fn value(&self) -> Result<NewCommand, String> {
        Ok(NewCommand {
            name: command_name(&self.name.get_untracked()),
            description: self.desc.get_untracked().trim().to_string(),
            options: self
                .options
                .get_untracked()
                .iter()
                .map(OptRow::value)
                .collect::<Result<_, _>>()?,
            default_member_permissions: self
                .restrict
                .get_untracked()
                .then(|| self.perms.get_untracked()),
        })
    }
}

fn to_new(c: &ApplicationCommand) -> NewCommand {
    NewCommand {
        name: c.name.clone(),
        description: c.description.clone(),
        options: c.options.clone(),
        default_member_permissions: c.default_member_permissions,
    }
}

#[component]
fn CommandsEditor(app_id: UserId) -> impl IntoView {
    let ctx = use_app();
    let rows = RwSignal::new(Vec::<CmdRow>::new());
    let scope = RwSignal::new(None::<GuildId>);
    let json_mode = RwSignal::new(false);
    let json = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let collect = move || -> Result<Vec<NewCommand>, String> {
        let cmds = rows
            .get_untracked()
            .iter()
            .map(CmdRow::value)
            .collect::<Result<Vec<_>, _>>()?;
        validate_commands(&cmds)?;
        Ok(cmds)
    };
    let to_json = move |_| match collect() {
        Ok(c) => {
            json.set(serde_json::to_string_pretty(&c).unwrap_or_default());
            error.set(None);
            json_mode.set(true);
        }
        Err(e) => error.set(Some(e)),
    };
    let from_json = move |_| match serde_json::from_str::<Vec<NewCommand>>(&json.get_untracked()) {
        Ok(c) => {
            rows.set(c.iter().map(CmdRow::from).collect());
            json_mode.set(false);
            error.set(None);
        }
        Err(e) => error.set(Some(format!("JSON: {e}"))),
    };
    let load = move |_| {
        let Some(c) = ctx.client() else { return };
        let want_guild = scope.get_untracked();
        let guilds: Vec<GuildId> = match want_guild {
            Some(g) => vec![g],
            None => ctx.peek(|s| s.guilds().map(|g| g.guild.id).collect()),
        };
        leptos::task::spawn_local(async move {
            for g in guilds {
                if let Ok(cmds) = c.http().guild_commands(g).await {
                    let mine: Vec<NewCommand> = cmds
                        .iter()
                        .filter(|x| x.application_id == app_id && x.guild_id == want_guild)
                        .map(to_new)
                        .collect();
                    if !mine.is_empty() {
                        rows.set(mine.iter().map(CmdRow::from).collect());
                        return;
                    }
                }
            }
            ctx.toaster.info(t!("admin.cmd_none_found"));
        });
    };
    let publish = move |_| {
        if json_mode.get_untracked() {
            from_json(());
            if json_mode.get_untracked() {
                return;
            }
        }
        let cmds = match collect() {
            Ok(c) => c,
            Err(e) => {
                error.set(Some(e));
                return;
            }
        };
        error.set(None);
        busy.set(true);
        let g = scope.get_untracked();
        ctx.spawn("Couldn't publish commands", move |c| async move {
            let r = match g {
                Some(g) => c.http().put_guild_commands(app_id, g, &cmds).await,
                None => c.http().put_global_commands(app_id, &cmds).await,
            };
            busy.set(false);
            match r {
                Ok(v) => ctx
                    .toaster
                    .success(format!("Published {} command(s)", v.len())),
                Err(e) => error.set(Some(e.user_message())),
            }
            Ok(())
        });
    };
    let guild_opts = move || {
        let mut v = vec![(String::new(), t!("admin.cmd_global").to_string())];
        v.extend(ctx.store(Slices::GUILDS, |s| {
            s.guilds()
                .map(|g| (g.guild.id.to_string(), g.guild.name.clone()))
                .collect::<Vec<_>>()
        }));
        v
    };
    view! {
        <div class="col" style="gap:12px">
            <p class="muted">{t!("admin.cmd.body")}</p>
            <div class="row" style="flex-wrap:wrap;align-items:flex-end;gap:10px">
                {move || view! {
                    <Select label=t!("admin.cmd_scope") value=Signal::derive(move || scope.get().map(|g| g.to_string()).unwrap_or_default())
                        options=guild_opts() on_change=move |v: String| scope.set(uuid::Uuid::parse_str(&v).ok().map(GuildId))/>
                }}
                <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Download on_click=load>{t!("admin.cmd_load")}</Button>
                <Button size=Size::Sm variant=Variant::Secondary icon=IconName::File on_click=move |_| if json_mode.get_untracked() { from_json(()) } else { to_json(()) }>
                    {move || if json_mode.get() { t!("admin.cmd_form") } else { t!("admin.cmd_json") }}
                </Button>
            </div>
            <Show when=move || json_mode.get() fallback=move || view! {
                <For each=move || rows.get() key=|r| r.key let:r>
                    <CommandCard row=r on_remove=Callback::new(move |_| rows.update(|v| v.retain(|x| x.key != r.key)))/>
                </For>
                <div><Button size=Size::Sm variant=Variant::Ghost icon=IconName::Plus on_click=move |_| rows.update(|v| v.push(CmdRow::new()))>{t!("admin.cmd_add")}</Button></div>
            }>
                <textarea class="textarea mono json-editor" rows="18" spellcheck="false" aria-label="Commands JSON"
                    prop:value=move || json.get() on:input=move |ev| json.set(event_target_value(&ev))></textarea>
            </Show>
            {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            <div><Button loading=busy icon=IconName::Upload on_click=publish>{t!("admin.cmd_publish")}</Button></div>
        </div>
    }
}

#[component]
fn CommandCard(row: CmdRow, on_remove: Callback<()>) -> impl IntoView {
    view! {
        <div class="card col cmd-card">
            <div class="row">
                <span class="cmd-slash">"/"</span>
                <input class="input" style="max-width:220px" placeholder="command-name" aria-label="Command name" maxlength="32"
                    prop:value=move || row.name.get() on:input=move |ev| row.name.set(event_target_value(&ev))
                    on:blur=move |_| row.name.update(|n| *n = command_name(n))/>
                <input class="input grow" placeholder=t!("admin.cmd_desc") aria-label=t!("admin.cmd_desc") maxlength="100"
                    prop:value=move || row.desc.get() on:input=move |ev| row.desc.set(event_target_value(&ev))/>
                <IconButton icon=IconName::Trash label=t!("admin.remove") small=true danger=true on_click=move |_| on_remove.run(())/>
            </div>
            <Checkbox label=t!("admin.cmd_restrict").to_string() checked=Signal::derive(move || row.restrict.get()) on_toggle=move |v| row.restrict.set(v)/>
            <Show when=move || row.restrict.get()>
                <div class="chip-row">
                    {[Permissions::MANAGE_GUILD, Permissions::MANAGE_MESSAGES, Permissions::KICK_MEMBERS, Permissions::BAN_MEMBERS, Permissions::MODERATE_MEMBERS, Permissions::ADMINISTRATOR].into_iter().map(|p| {
                        let name = crate::logic::admin_perms::info(p).map_or("", |i| i.name);
                        view! {
                            <button type="button" class="chip chip-btn" aria-pressed=move || if row.perms.get().contains(p) { "true" } else { "false" }
                                on:click=move |_| row.perms.update(|x| x.toggle(p))>{name}</button>
                        }
                    }).collect_view()}
                </div>
            </Show>
            <OptionList list=row.options depth=0/>
        </div>
    }
}

#[component]
fn OptionList(list: RwSignal<Vec<OptRow>>, depth: u8) -> impl IntoView {
    view! {
        <div class="opt-list">
            <For each=move || list.get() key=|o| o.key let:o>
                <OptionEditor row=o depth=depth on_remove=Callback::new(move |_| list.update(|v| v.retain(|x| x.key != o.key)))/>
            </For>
            <Button size=Size::Sm variant=Variant::Ghost icon=IconName::Plus on_click=move |_| list.update(|v| v.push(OptRow::new()))>
                {if depth == 0 { t!("admin.cmd_add_option") } else { t!("admin.cmd_add_sub_option") }}
            </Button>
        </div>
    }
}

#[component]
fn OptionEditor(row: OptRow, depth: u8, on_remove: Callback<()>) -> impl IntoView {
    let kinds: Vec<(String, String)> = OPTION_KINDS
        .iter()
        .filter(|(k, _)| depth == 0 || *k != CommandOptionKind::SubCommand)
        .map(|(k, l)| {
            (
                serde_json::to_value(k)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default(),
                l.to_string(),
            )
        })
        .collect();
    view! {
        <div class="opt-row">
            <div class="row" style="flex-wrap:wrap">
                <select class="select select-sm" aria-label=t!("admin.cmd_type") on:change=move |ev| {
                    if let Ok(k) = serde_json::from_value::<CommandOptionKind>(serde_json::Value::String(event_target_value(&ev))) { row.kind.set(k) }
                }>
                    {kinds.into_iter().map(|(v, l)| {
                        let v2 = v.clone();
                        view! { <option value=v selected=move || serde_json::to_value(row.kind.get()).ok().and_then(|x| x.as_str().map(str::to_string)) == Some(v2.clone())>{l}</option> }
                    }).collect_view()}
                </select>
                <input class="input" style="max-width:180px" placeholder="name" aria-label=t!("gs.name") maxlength="32"
                    prop:value=move || row.name.get() on:input=move |ev| row.name.set(event_target_value(&ev))
                    on:blur=move |_| row.name.update(|n| *n = command_name(n))/>
                <input class="input grow" placeholder=t!("admin.cmd_desc") aria-label=t!("admin.cmd_desc") maxlength="100"
                    prop:value=move || row.desc.get() on:input=move |ev| row.desc.set(event_target_value(&ev))/>
                <Show when=move || row.kind.get() != CommandOptionKind::SubCommand>
                    <Checkbox label=t!("admin.cmd_required").to_string() checked=Signal::derive(move || row.required.get()) on_toggle=move |v| row.required.set(v)/>
                </Show>
                <IconButton icon=IconName::X label=t!("admin.remove") small=true on_click=move |_| on_remove.run(())/>
            </div>
            <Show when=move || has_choices(row.kind.get())>
                <textarea class="textarea" rows="2" placeholder="Choices (optional), one per line: Label = value" aria-label="Choices"
                    prop:value=move || row.choices.get() on:input=move |ev| row.choices.set(event_target_value(&ev))></textarea>
            </Show>
            {(depth == 0).then(|| view! {
                <Show when=move || row.kind.get() == CommandOptionKind::SubCommand>
                    <div class="opt-sub"><OptionList list=row.sub depth=1/></div>
                </Show>
            })}
        </div>
    }
    .into_any()
}
