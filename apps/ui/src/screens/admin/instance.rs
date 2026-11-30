//! Registration mode + instance invites, instance settings (name,
//! description, max upload) and the broadcast notice.

use super::kit::{Load, SaveBar, copy, load_into, render_load};
use crate::components::*;
use crate::logic::admin::{INVITE_EXPIRY, INVITE_USES, uses_label};
use crate::logic::dates;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::models::{InstanceInfo, RegistrationMode};
use miackalvin_proto::rest::{
    AdminUpdateInstance, CreateInviteRequest, InstanceInvite, NoticeRequest,
};

const MODES: &[(RegistrationMode, &str, &str)] = &[
    (
        RegistrationMode::Open,
        "Open",
        "Anyone can create an account.",
    ),
    (
        RegistrationMode::InviteOnly,
        "Invite only",
        "New accounts need an instance invite code.",
    ),
    (
        RegistrationMode::Approval,
        "Approval",
        "Anyone can sign up; an admin approves each account.",
    ),
    (RegistrationMode::Closed, "Closed", "No new accounts."),
];

pub fn mode_label(m: RegistrationMode) -> &'static str {
    MODES.iter().find(|x| x.0 == m).map_or("", |x| x.1)
}

#[component]
pub fn Registration() -> impl IntoView {
    let ctx = use_app();
    let info = RwSignal::new(Load::<InstanceInfo>::Loading);
    load_into(
        ctx,
        info,
        |c| async move { c.http().admin_instance().await },
    );
    let invites = RwSignal::new(Load::<Vec<InstanceInvite>>::Loading);
    let reload = move || {
        load_into(
            ctx,
            invites,
            |c| async move { c.http().admin_invites().await },
        )
    };
    reload();
    let expiry = RwSignal::new(604_800u32);
    let uses = RwSignal::new(1u32);
    let set_mode = move |m: RegistrationMode| {
        ctx.spawn("Couldn't change registration", move |c| async move {
            let i = c
                .http()
                .admin_update_instance(&AdminUpdateInstance {
                    registration: Some(m),
                    ..Default::default()
                })
                .await?;
            info.set(Load::Ready(i));
            Ok(())
        });
    };
    let create = move |_| {
        let req = CreateInviteRequest {
            max_age_secs: Some(expiry.get_untracked()),
            max_uses: Some(uses.get_untracked()),
        };
        ctx.spawn("Couldn't create invite", move |c| async move {
            let i = c.http().admin_create_invite(&req).await?;
            copy(ctx, &i.code);
            invites.update(|l| {
                if let Load::Ready(v) = l {
                    v.insert(0, i)
                }
            });
            Ok(())
        });
    };
    view! {
        <h1>{t!("admin.registration")}</h1>
        <div class="settings-section">
            <h3>{t!("admin.reg_mode")}</h3>
            <div class="option-cards" role="radiogroup" aria-label=t!("admin.reg_mode")>
                {MODES.iter().map(|(m, title, body)| {
                    let m = *m;
                    let on = move || info.with(|i| i.ready().is_some_and(|i| i.registration == m));
                    view! {
                        <button type="button" class="option-card" role="radio" aria-checked=move || if on() { "true" } else { "false" } on:click=move |_| set_mode(m)>
                            <span class="t">{*title}</span><span class="d">{*body}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
        </div>
        <div class="settings-section">
            <div class="row"><h3 class="grow">{t!("admin.invites")}</h3>
                <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/></div>
            <p>{t!("admin.invites.body")}</p>
            <div class="card row" style="flex-wrap:wrap;align-items:flex-end;gap:12px">
                <Select label=t!("gs.invite_expires") value=Signal::derive(move || expiry.get().to_string())
                    options=INVITE_EXPIRY.iter().map(|(l, s)| (s.to_string(), l.to_string())).collect()
                    on_change=move |v: String| expiry.set(v.parse().unwrap_or(604_800))/>
                <Select label=t!("gs.invite_max_uses") value=Signal::derive(move || uses.get().to_string())
                    options=INVITE_USES.iter().map(|n| (n.to_string(), uses_label(*n))).collect()
                    on_change=move |v: String| uses.set(v.parse().unwrap_or(0))/>
                <Button icon=IconName::Plus on_click=create>{t!("gs.invite_generate")}</Button>
            </div>
            {move || render_load(invites.get(), move |v: Vec<InstanceInvite>| {
                if v.is_empty() {
                    return view! { <p class="faint">{t!("admin.invite_none")}</p> }.into_any();
                }
                let now = crate::platform::local_now();
                view! {
                    <div class="admin-table" role="table">
                        <div class="admin-tr head inst-inv" role="row"><span>{t!("gs.invite_code")}</span><span>{t!("gs.invite_uses")}</span><span>{t!("gs.invite_expires")}</span><span></span></div>
                        {v.into_iter().map(|i| {
                            let code = i.code.clone();
                            let code2 = i.code.clone();
                            view! {
                                <div class="admin-tr inst-inv" role="row">
                                    <span class="mono">{i.code.clone()}</span>
                                    <span>{match i.max_uses { Some(m) if m > 0 => format!("{} / {m}", i.uses), _ => i.uses.to_string() }}</span>
                                    <span>{i.expires_at.map(|t| dates::relative(dates::local(t), now)).unwrap_or_else(|| t!("gs.never").to_string())}</span>
                                    <span class="row" style="justify-content:flex-end;gap:4px">
                                        <IconButton icon=IconName::Copy label=t!("common.copy") small=true on_click=move |_| copy(ctx, &code)/>
                                        <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true on_click=move |_| {
                                            let code = code2.clone();
                                            ctx.spawn("Couldn't delete invite", move |c| async move {
                                                c.http().admin_delete_invite(&code).await?;
                                                invites.update(|l| if let Load::Ready(v) = l { v.retain(|x| x.code != code) });
                                                Ok(())
                                            });
                                        }/>
                                    </span>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }.into_any()
            })}
        </div>
    }
}

#[component]
pub fn InstanceSettings() -> impl IntoView {
    let ctx = use_app();
    let info = RwSignal::new(Load::<InstanceInfo>::Loading);
    let name = RwSignal::new(String::new());
    let desc = RwSignal::new(String::new());
    let max_mb = RwSignal::new(String::new());
    let base = StoredValue::new((String::new(), String::new(), String::new()));
    let busy = RwSignal::new(false);
    let fill = move |i: &InstanceInfo| {
        let v = (
            i.name.clone(),
            i.description.clone(),
            (i.max_upload_bytes / (1024 * 1024)).to_string(),
        );
        name.set(v.0.clone());
        desc.set(v.1.clone());
        max_mb.set(v.2.clone());
        base.set_value(v);
    };
    if let Some(c) = ctx.client() {
        leptos::task::spawn_local(async move {
            match c.http().admin_instance().await {
                Ok(i) => {
                    fill(&i);
                    let _ = info.try_set(Load::Ready(i));
                }
                Err(e) => {
                    let _ = info.try_set(Load::Failed(e.user_message()));
                }
            }
        });
    }
    let dirty = Signal::derive(move || (name.get(), desc.get(), max_mb.get()) != base.get_value());
    let save = move |_| {
        let Ok(mb) = max_mb.get_untracked().trim().parse::<u64>() else {
            ctx.toaster.error(
                t!("admin.invalid"),
                "Max upload must be a whole number of MB.",
            );
            return;
        };
        let (b0, b1, b2) = base.get_value();
        let req = AdminUpdateInstance {
            name: (name.get_untracked() != b0).then(|| name.get_untracked().trim().to_string()),
            description: (desc.get_untracked() != b1).then(|| desc.get_untracked()),
            registration: None,
            max_upload_bytes: (max_mb.get_untracked() != b2).then_some(mb * 1024 * 1024),
        };
        busy.set(true);
        ctx.spawn("Couldn't save instance settings", move |c| async move {
            let r = c.http().admin_update_instance(&req).await;
            busy.set(false);
            let i = r?;
            fill(&i);
            info.set(Load::Ready(i));
            ctx.toaster.success(t!("admin.saved"));
            Ok(())
        });
    };
    let reset = move |_| {
        let (a, b, c) = base.get_value();
        name.set(a);
        desc.set(b);
        max_mb.set(c);
    };
    view! {
        <h1>{t!("admin.instance")}</h1>
        {move || match info.get() {
            Load::Loading => view! { <Skeleton height="120px"/> }.into_any(),
            Load::Failed(e) => view! { <div class="form-error">{e}</div> }.into_any(),
            Load::Ready(_) => ().into_any(),
        }}
        <div class="settings-section">
            <Input value=name label=t!("admin.instance_name") maxlength=64usize required=true/>
            <TextArea value=desc label=t!("gs.description") maxlength=500usize rows=3 hint="Shown on the login screen."/>
            <Input value=max_mb label=t!("admin.max_upload") kind="number" hint="Megabytes per file (hard cap applies)."/>
        </div>
        <SaveBar dirty=dirty busy=busy on_reset=Callback::new(reset) on_save=Callback::new(save)/>
    }
}

#[component]
pub fn Notice() -> impl IntoView {
    let ctx = use_app();
    let text = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let send = move |_| {
        let m = text.get_untracked().trim().to_string();
        if m.is_empty() {
            return;
        }
        busy.set(true);
        ctx.spawn("Couldn't send notice", move |c| async move {
            let r = c.http().admin_notice(&NoticeRequest { message: m }).await;
            busy.set(false);
            r?;
            text.set(String::new());
            ctx.toaster.success(t!("admin.notice_sent"));
            Ok(())
        });
    };
    view! {
        <h1>{t!("admin.notice")}</h1>
        <p class="muted gs-lead">{t!("admin.notice.body")}</p>
        <div class="settings-section">
            <TextArea value=text label=t!("admin.notice_message") maxlength=500usize rows=4 placeholder="Maintenance tonight at 22:00 UTC — expect a short restart."/>
            <div class="notice-preview">
                <span class="faint">{t!("gs.preview")}</span>
                <div class="toast-like"><Icon name=IconName::Alert class="icon-sm"/><div><b>"Instance notice"</b><div>{move || text.get()}</div></div></div>
            </div>
            <div><Button icon=IconName::Megaphone loading=busy disabled=Signal::derive(move || text.get().trim().is_empty()) on_click=send>{t!("admin.notice_send")}</Button></div>
        </div>
    }
}
