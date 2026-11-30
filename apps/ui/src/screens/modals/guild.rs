//! Create / join / invite / leave guild dialogs.

use crate::components::*;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_client_core::{UploadData, UploadFile};
use miackalvin_proto::models::Invite;
use miackalvin_proto::rest::{CreateGuildRequest, CreateInviteRequest, UploadKind};
use miackalvin_proto::{ChannelId, GuildId};

const TEMPLATES: &[(&str, IconName, &str)] = &[
    ("default", IconName::Sparkles, "guild.template.default"),
    ("gaming", IconName::Gamepad, "guild.template.gaming"),
    ("study", IconName::Book, "guild.template.study"),
    ("friends", IconName::Heart, "guild.template.friends"),
    ("blank", IconName::Plus, "guild.template.blank"),
];

#[component]
pub fn CreateGuildModal(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let template = RwSignal::new(None::<&'static str>);
    let me = ctx
        .peek(|s| s.me().map(|m| m.profile.user.shown_name().to_string()))
        .unwrap_or_default();
    let name = RwSignal::new(format!("{me}'s server"));
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let icon_file = RwSignal::new_local(None::<web_sys::File>);
    let icon_preview = RwSignal::new(None::<String>);
    let file_input = NodeRef::<leptos::html::Input>::new();
    let submit = move || {
        let n = name.get_untracked().trim().to_string();
        if n.chars().count() < 2 || busy.get_untracked() {
            error.set(Some("Server names need at least 2 characters.".into()));
            return;
        }
        busy.set(true);
        error.set(None);
        let tpl = template.get_untracked().map(str::to_string);
        let file = icon_file.get_untracked();
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            let mut icon = None;
            if let Some(f) = file {
                #[cfg(target_arch = "wasm32")]
                let data = UploadData::Blob(f.clone().into());
                #[cfg(not(target_arch = "wasm32"))]
                let data = UploadData::Bytes(vec![]);
                match c
                    .http()
                    .upload(
                        UploadKind::GuildIcon,
                        UploadFile {
                            filename: f.name(),
                            content_type: f.type_(),
                            data,
                        },
                    )
                    .await
                {
                    Ok(u) => icon = Some(u.upload_id.to_string()),
                    Err(e) => ctx.toaster.warning("Icon upload failed", e.user_message()),
                }
            }
            match c
                .create_guild(&CreateGuildRequest {
                    name: n,
                    icon,
                    template: tpl,
                })
                .await
            {
                Ok(g) => {
                    busy.set(false);
                    on_close.run(());
                    ctx.open_guild(g.guild.id);
                }
                Err(e) => {
                    busy.set(false);
                    error.set(Some(e.user_message()));
                }
            }
        });
    };
    view! {
        <Modal on_close=on_close title=t!("guild.create.title").to_string() subtitle=t!("guild.create.subtitle").to_string()>
            {move || match template.get() {
                None => view! {
                    <div class="modal-body">
                        <div class="template-list">
                            {TEMPLATES.iter().map(|(id, icon, label)| {
                                let id = *id;
                                view! {
                                    <button class="template-btn" on:click=move |_| template.set(Some(id))>
                                        <span class="t-icon"><Icon name=*icon/></span>
                                        <span class="grow">{crate::i18n::tr(label)}</span>
                                        <Icon name=IconName::ChevronRight class="icon-sm"/>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                        <Divider/>
                        <div class="col" style="align-items:center;gap:8px">
                            <h3>"Have an invite already?"</h3>
                            <Button variant=Variant::Secondary block=true on_click=move |_| ctx.ui.modal.set(Some(crate::state::ModalKind::JoinGuild(None)))>{t!("guild.join.title")}</Button>
                        </div>
                    </div>
                }.into_any(),
                Some(_) => view! {
                    <form class="modal-body" on:submit=move |ev| { ev.prevent_default(); submit(); }>
                        <button type="button" class="icon-upload" aria-label="Upload server icon" on:click=move |_| { if let Some(i) = file_input.get_untracked() { i.click(); } }>
                            {move || match icon_preview.get() {
                                Some(p) => view! { <img src=p alt=""/> }.into_any(),
                                None => view! { <span class="col" style="align-items:center;gap:2px;font-size:.7rem;font-weight:700"><Icon name=IconName::Upload/>"UPLOAD"</span> }.into_any(),
                            }}
                        </button>
                        <input type="file" accept="image/*" style="display:none" node_ref=file_input on:change=move |ev| {
                            let input: web_sys::HtmlInputElement = event_target(&ev);
                            if let Some(f) = input.files().and_then(|l| l.get(0)) {
                                icon_preview.set(crate::platform::object_url(&f));
                                icon_file.set(Some(f));
                            }
                        }/>
                        <Input value=name label=t!("guild.create.name") required=true autofocus=true maxlength=100usize error=Signal::derive(move || error.get())/>
                        <p class="field-hint">"By creating a server you agree to this instance's community guidelines."</p>
                        <div class="modal-footer" style="margin:0 -20px -20px">
                            <Button variant=Variant::Ghost on_click=move |_| template.set(None)>{t!("auth.back")}</Button>
                            <Button submit=true loading=busy>{t!("guild.create.submit")}</Button>
                        </div>
                    </form>
                }.into_any(),
            }}
        </Modal>
    }
}

/// Accept `CODE`, `…/invite/CODE` or `miackalvin://invite/CODE`.
pub fn parse_invite(input: &str) -> String {
    let t = input.trim().trim_end_matches('/');
    t.rsplit_once("/invite/")
        .map(|(_, c)| c)
        .or_else(|| t.rsplit_once('/').map(|(_, c)| c))
        .unwrap_or(t)
        .trim()
        .to_string()
}

#[component]
pub fn JoinGuildModal(code: Option<String>, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let input = RwSignal::new(code.clone().unwrap_or_default());
    let preview = RwSignal::new(None::<Invite>);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let lookup = move || {
        let code = parse_invite(&input.get_untracked());
        if code.len() < 3 {
            return;
        }
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            match c.http().invite(&code).await {
                Ok(i) => {
                    error.set(None);
                    preview.set(Some(i));
                }
                Err(e) => {
                    preview.set(None);
                    error.set(Some(if e.is_not_found() {
                        "That invite is invalid or has expired.".into()
                    } else {
                        e.user_message()
                    }));
                }
            }
        });
    };
    if code.is_some() {
        lookup();
    }
    let join = move || {
        let code = parse_invite(&input.get_untracked());
        if code.is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            match c.join_invite(&code).await {
                Ok(g) => {
                    busy.set(false);
                    on_close.run(());
                    ctx.open_guild(g.guild.id);
                }
                Err(e) => {
                    busy.set(false);
                    error.set(Some(e.user_message()));
                }
            }
        });
    };
    view! {
        <Modal on_close=on_close title=t!("guild.join.title").to_string() subtitle=t!("guild.join.subtitle").to_string()>
            <form class="modal-body" on:submit=move |ev| { ev.prevent_default(); join(); }>
                <div class="field">
                    <label class="field-label" for="invite-input">{t!("guild.join.code")}</label>
                    <input
                        id="invite-input"
                        class="input"
                        placeholder="https://chat.example.com/invite/hTKzmak"
                        prop:value=move || input.get()
                        on:input=move |ev| input.set(event_target_value(&ev))
                        on:blur=move |_| lookup()
                    />
                    {move || error.get().map(|e| view! { <div class="field-error" role="alert">{e}</div> })}
                </div>
                {move || preview.get().map(|i| {
                    let icon = i.guild.icon.as_ref().and_then(|a| crate::screens::shell::media(&a.key));
                    view! {
                        <div class="invite-preview">
                            <Avatar name=i.guild.name.clone() src=icon size=48 hue=crate::logic::format::hue_of(&i.guild.id.0)/>
                            <div class="grow">
                                <div class="faint" style="font-size:.75rem;text-transform:uppercase;font-weight:700">{t!("guild.join.preview")}</div>
                                <h3>{i.guild.name.clone()}</h3>
                                <div class="row faint" style="font-size:.8rem">
                                    <span><span class="avatar-status online" style="position:static;display:inline-block;width:8px;height:8px;border:0;min-width:8px;min-height:8px"></span>" "{t!("guild.online_count", n = i.guild.online_count)}</span>
                                    <span>{t!("guild.members_count", n = i.guild.member_count)}</span>
                                </div>
                            </div>
                        </div>
                    }
                })}
                <div class="modal-footer" style="margin:0 -20px -20px">
                    <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                    <Button submit=true loading=busy disabled=Signal::derive(move || input.get().trim().is_empty())>{t!("guild.join.submit")}</Button>
                </div>
            </form>
        </Modal>
    }
}

#[component]
pub fn InviteModal(
    guild: GuildId,
    channel: ChannelId,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let name = ctx
        .peek(|s| s.guild(guild).map(|g| g.guild.name.clone()))
        .unwrap_or_default();
    let link = RwSignal::new(None::<Result<String, String>>);
    let copied = RwSignal::new(false);
    if let Some(c) = ctx.client() {
        let base = c.http().base_url().to_string();
        leptos::task::spawn_local(async move {
            let r = c
                .http()
                .create_invite(channel, &CreateInviteRequest::default())
                .await
                .map(|i| {
                    let origin = if base.is_empty() {
                        crate::platform::origin()
                    } else {
                        base
                    };
                    format!("{origin}/invite/{}", i.code)
                })
                .map_err(|e| e.user_message());
            link.set(Some(r));
        });
    }
    view! {
        <Modal on_close=on_close title=t!("guild.invite.title", guild = name)>
            <div class="modal-body">
                <p class="muted">"Share this link with friends. It expires in 7 days."</p>
                {move || match link.get() {
                    None => view! { <Skeleton height="44px"/> }.into_any(),
                    Some(Ok(url)) => {
                        let u2 = url.clone();
                        view! {
                            <div class="copy-field">
                                <input readonly=true prop:value=url aria-label="Invite link"/>
                                <Button size=Size::Sm variant=if copied.get() { Variant::Secondary } else { Variant::Primary } on_click=move |_| {
                                    crate::platform::copy_to_clipboard(&u2);
                                    copied.set(true);
                                }>{move || if copied.get() { t!("guild.invite.copied") } else { t!("guild.invite.copy") }}</Button>
                            </div>
                        }.into_any()
                    }
                    Some(Err(e)) => view! { <div class="form-error">{e}</div> }.into_any(),
                }}
            </div>
        </Modal>
    }
}

#[component]
pub fn LeaveGuildModal(guild: GuildId, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let name = ctx
        .store(Slices::GUILDS, |s| {
            s.guild(guild).map(|g| g.guild.name.clone())
        })
        .unwrap_or_default();
    view! {
        <ConfirmDialog
            title=format!("Leave '{name}'")
            body=format!("Are you sure you want to leave {name}? You won't be able to rejoin unless you are re-invited.")
            confirm_label=t!("shell.leave_server").to_string()
            danger=true
            on_close=on_close
            on_confirm=move |_| {
                ctx.spawn("Couldn't leave server", move |c| async move {
                    c.http().leave_guild(guild).await?;
                    c.store().apply(&miackalvin_proto::gateway::Event::GuildDelete { guild_id: guild, unavailable: false });
                    ctx.open_home();
                    Ok(())
                })
            }
        />
    }
}

#[cfg(test)]
mod tests {
    use super::parse_invite;

    #[test]
    fn invite_inputs() {
        assert_eq!(parse_invite("abc123"), "abc123");
        assert_eq!(
            parse_invite(" https://chat.example.com/invite/abc123/ "),
            "abc123"
        );
        assert_eq!(parse_invite("miackalvin://invite/xyz"), "xyz");
    }
}
