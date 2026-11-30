//! Slash command option form → `POST /interactions`.

use crate::logic::composer::commands;
use crate::screens::pickers::upload_data;
use crate::screens::pickers::{XButton, XIcon, XIconName};
use crate::state::AppCtx;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::UploadFile;
use miackalvin_proto::models::{ApplicationCommand, CommandOption, CommandOptionKind};
use miackalvin_proto::rest::{InvokeCommandRequest, UploadKind};
use miackalvin_proto::{ChannelId, GuildId};
use std::collections::HashMap;
use wasm_bindgen::JsCast;

#[derive(Clone)]
pub struct CommandDraft {
    pub cmd: ApplicationCommand,
    pub sub: RwSignal<Option<String>>,
    pub values: RwSignal<HashMap<String, String>>,
    pub errors: RwSignal<Vec<(String, String)>>,
    pub busy: RwSignal<bool>,
}

impl CommandDraft {
    pub fn new(cmd: ApplicationCommand) -> Self {
        let first_sub = commands::subcommands(&cmd).first().map(|s| s.name.clone());
        Self {
            cmd,
            sub: RwSignal::new(first_sub),
            values: RwSignal::new(HashMap::new()),
            errors: RwSignal::new(vec![]),
            busy: RwSignal::new(false),
        }
    }
}

/// Validate and invoke. Returns once the request is queued; `on_done` runs
/// after success.
pub fn submit(ctx: AppCtx, channel: ChannelId, draft: &CommandDraft, on_done: Callback<()>) {
    let sub = draft.sub.get_untracked();
    let values = draft.values.get_untracked();
    match commands::build(&draft.cmd, sub.as_deref(), &values) {
        Err(errs) => draft.errors.set(errs),
        Ok(options) => {
            draft.errors.set(vec![]);
            let Some(c) = ctx.client() else { return };
            let req = InvokeCommandRequest {
                command_id: draft.cmd.id,
                channel_id: channel,
                options,
                nonce: Some(miackalvin_client_core::new_nonce()),
            };
            let busy = draft.busy;
            busy.set(true);
            leptos::task::spawn_local(async move {
                match c.http().invoke_command(&req).await {
                    Ok(()) => on_done.run(()),
                    Err(e) => ctx
                        .toaster
                        .error(t!("composer.cmd.failed"), e.user_message()),
                }
                let _ = busy.try_set(false);
            });
        }
    }
}

fn kind_label(k: CommandOptionKind) -> &'static str {
    match k {
        CommandOptionKind::String => "text",
        CommandOptionKind::Integer => "integer",
        CommandOptionKind::Number => "number",
        CommandOptionKind::Boolean => "true/false",
        CommandOptionKind::User => "user",
        CommandOptionKind::Channel => "channel",
        CommandOptionKind::Role => "role",
        CommandOptionKind::Attachment => "file",
        CommandOptionKind::SubCommand => "",
    }
}

#[component]
pub fn CommandForm(
    ctx: AppCtx,
    draft: CommandDraft,
    channel: ChannelId,
    guild: Option<GuildId>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let cmd = StoredValue::new(draft.cmd.clone());
    let d = StoredValue::new(draft.clone());
    let on_submit = move || d.with_value(|d| submit(ctx, channel, d, on_close));
    let subs: Vec<(String, String)> = commands::subcommands(&draft.cmd)
        .into_iter()
        .map(|s| (s.name.clone(), s.description.clone()))
        .collect();
    let sub = draft.sub;
    let values = draft.values;
    let errors = draft.errors;
    let busy = draft.busy;
    let fields = move || {
        let s = sub.get();
        cmd.with_value(|c| {
            commands::fields(c, s.as_deref())
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let error_for = move |name: &str| {
        errors.with(|e| e.iter().find(|(f, _)| f == name).map(|(_, m)| m.clone()))
    };
    view! {
        <div
            class="xc-cmd"
            role="form"
            aria-label=format!("/{}", draft.cmd.name)
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                match ev.key().as_str() {
                    "Enter" if !ev.shift_key() => {
                        let tag = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).map(|e| e.tag_name());
                        if tag.as_deref() != Some("SELECT") {
                            ev.prevent_default();
                            on_submit();
                        }
                    }
                    "Escape" => {
                        ev.prevent_default();
                        ev.stop_propagation();
                        on_close.run(());
                    }
                    _ => {}
                }
            }
        >
            <div class="xc-cmd-head">
                <XIcon name=XIconName::Slash class="icon-sm"/>
                <strong>{format!("/{}", draft.cmd.name)}</strong>
                <span class="faint ellipsis">{draft.cmd.description.clone()}</span>
                <span class="grow"></span>
                <XButton icon=XIconName::X label=t!("common.cancel") small=true on_click=move |_| on_close.run(())/>
            </div>
            {(!subs.is_empty()).then(|| view! {
                <div class="xc-cmd-subs" role="radiogroup" aria-label=t!("composer.cmd.subcommand")>
                    {subs.into_iter().map(|(name, desc)| {
                        let n = name.clone();
                        let n2 = name.clone();
                        view! {
                            <button
                                type="button"
                                class=move || if sub.get().as_deref() == Some(n.as_str()) { "xc-pill active" } else { "xc-pill" }
                                role="radio"
                                aria-checked=move || if sub.get().as_deref() == Some(n2.as_str()) { "true" } else { "false" }
                                title=desc
                                on:click=move |_| { sub.set(Some(name.clone())); values.set(HashMap::new()); errors.set(vec![]); }
                            >{name.clone()}</button>
                        }
                    }).collect_view()}
                </div>
            })}
            <div class="xc-cmd-fields">
                {move || {
                    let list = fields();
                    if list.is_empty() {
                        return view! { <div class="faint xc-cmd-none">{t!("composer.cmd.no_options")}</div> }.into_any();
                    }
                    list.into_iter().enumerate().map(|(i, o)| {
                        let name = o.name.clone();
                        let err = {
                            let n = name.clone();
                            move || error_for(&n)
                        };
                        let err2 = err.clone();
                        view! {
                            <label class=move || if err().is_some() { "xc-cmd-field error" } else { "xc-cmd-field" }>
                                <span class="xc-cmd-label">
                                    {o.name.clone()}
                                    {o.required.then_some(" *")}
                                    <span class="faint">" · " {kind_label(o.kind)}</span>
                                </span>
                                <OptionInput ctx=ctx opt=o.clone() values=values guild=guild autofocus=i == 0/>
                                <span class="xc-cmd-hint">{move || err2().unwrap_or_default()}</span>
                            </label>
                        }
                    }).collect_view().into_any()
                }}
            </div>
            <div class="xc-cmd-foot">
                <span class="faint">{t!("composer.cmd.hint")}</span>
                <button type="button" class="btn btn-primary btn-sm" disabled=move || busy.get() on:click=move |_| on_submit()>
                    {t!("composer.cmd.run")}
                </button>
            </div>
        </div>
    }
}

#[component]
fn OptionInput(
    ctx: AppCtx,
    opt: CommandOption,
    values: RwSignal<HashMap<String, String>>,
    guild: Option<GuildId>,
    autofocus: bool,
) -> impl IntoView {
    let name = StoredValue::new(opt.name.clone());
    let get = move || values.with(|v| name.with_value(|n| v.get(n).cloned()).unwrap_or_default());
    let set = move |v: String| {
        values.update(|m| {
            name.with_value(|n| {
                m.insert(n.clone(), v);
            })
        })
    };
    if !opt.choices.is_empty() {
        let choices: Vec<(String, String)> = opt
            .choices
            .iter()
            .map(|c| {
                (
                    serde_json::to_string(&c.value).unwrap_or_default(),
                    c.name.clone(),
                )
            })
            .collect();
        return view! {
            <select class="select" on:change=move |ev| set(event_target_value(&ev)) prop:value=get>
                <option value="">{t!("composer.cmd.choose")}</option>
                {choices.into_iter().map(|(v, l)| view! { <option value=v>{l}</option> }).collect_view()}
            </select>
        }
        .into_any();
    }
    let entity_select = |options: Vec<(String, String)>| {
        view! {
            <select class="select" on:change=move |ev| set(event_target_value(&ev)) prop:value=get>
                <option value="">{t!("composer.cmd.choose")}</option>
                {options.into_iter().map(|(v, l)| view! { <option value=v>{l}</option> }).collect_view()}
            </select>
        }
        .into_any()
    };
    match opt.kind {
        CommandOptionKind::Boolean => view! {
            <select class="select" on:change=move |ev| set(event_target_value(&ev)) prop:value=get>
                <option value="">{t!("composer.cmd.choose")}</option>
                <option value="true">"true"</option>
                <option value="false">"false"</option>
            </select>
        }
        .into_any(),
        CommandOptionKind::User => entity_select(ctx.peek(|s| {
            let mut v: Vec<(String, String)> = guild
                .and_then(|g| s.guild(g))
                .map(|g| {
                    g.members
                        .values()
                        .map(|m| (m.user.id.to_string(), m.shown_name().to_string()))
                        .collect()
                })
                .unwrap_or_default();
            v.sort_by_key(|a| a.1.to_lowercase());
            v
        })),
        CommandOptionKind::Channel => entity_select(ctx.peek(|s| {
            guild
                .map(|g| {
                    s.navigable_channels(g)
                        .into_iter()
                        .filter_map(|c| {
                            s.channel(c)
                                .map(|c| (c.id.to_string(), format!("#{}", c.name)))
                        })
                        .collect()
                })
                .unwrap_or_default()
        })),
        CommandOptionKind::Role => entity_select(ctx.peek(|s| {
            guild
                .and_then(|g| s.guild(g))
                .map(|g| {
                    g.roles
                        .iter()
                        .filter(|r| r.id.0 != g.guild.id.0)
                        .map(|r| (r.id.to_string(), format!("@{}", r.name)))
                        .collect()
                })
                .unwrap_or_default()
        })),
        CommandOptionKind::Attachment => {
            let status = RwSignal::new(String::new());
            view! {
                <span class="xc-cmd-file">
                    <input
                        type="file"
                        on:change=move |ev| {
                            let input: web_sys::HtmlInputElement = event_target(&ev);
                            let Some(f) = input.files().and_then(|l| l.get(0)) else { return };
                            let Some(c) = ctx.client() else { return };
                            status.set(t!("common.loading").to_string());
                            let file = UploadFile {
                                filename: f.name(),
                                content_type: Some(f.type_()).filter(|t| !t.is_empty()).unwrap_or_else(|| "application/octet-stream".into()),
                                data: upload_data(f.unchecked_ref()),
                            };
                            leptos::task::spawn_local(async move {
                                match c.http().upload(UploadKind::Attachment, file).await {
                                    Ok(r) => {
                                        set(r.upload_id.to_string());
                                        let _ = status.try_set("✓".into());
                                    }
                                    Err(e) => {
                                        let _ = status.try_set(e.user_message());
                                    }
                                }
                            });
                        }
                    />
                    <span class="faint">{move || status.get()}</span>
                </span>
            }
            .into_any()
        }
        _ => {
            let kind = match opt.kind {
                CommandOptionKind::Integer | CommandOptionKind::Number => "number",
                _ => "text",
            };
            let step = (opt.kind == CommandOptionKind::Number).then_some("any");
            let node = NodeRef::<leptos::html::Input>::new();
            if autofocus {
                Effect::new(move |_| {
                    if let Some(el) = node.get() {
                        let _ = el.focus();
                    }
                });
            }
            view! {
                <input
                    node_ref=node
                    class="input"
                    type=kind
                    step=step
                    placeholder=opt.description.clone()
                    prop:value=get
                    on:input=move |ev| set(event_target_value(&ev))
                />
            }
            .into_any()
        }
    }
}

/// Fetch (and cache per guild) the slash commands usable in `guild`.
pub fn load_commands(
    ctx: AppCtx,
    guild: GuildId,
    into: RwSignal<Option<(GuildId, Vec<ApplicationCommand>)>>,
) {
    if into.with_untracked(|c| c.as_ref().is_some_and(|(g, _)| *g == guild)) {
        return;
    }
    let Some(c) = ctx.client() else { return };
    into.set(Some((guild, vec![])));
    let perms = ctx.peek(|s| s.guild_permissions(guild));
    leptos::task::spawn_local(async move {
        if let Ok(list) = c.http().guild_commands(guild).await {
            let usable: Vec<ApplicationCommand> = list
                .into_iter()
                .filter(|cmd| {
                    cmd.default_member_permissions.is_none_or(|p| {
                        perms.contains(p)
                            || perms.contains(miackalvin_proto::Permissions::ADMINISTRATOR)
                    })
                })
                .collect();
            let _ = into.try_set(Some((guild, usable)));
        }
    });
}
