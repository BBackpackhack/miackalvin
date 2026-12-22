//! Instance admin panel (only for users with `UserFlags::INSTANCE_ADMIN`):
//! dashboard, users, guilds, registration + instance invites, instance
//! settings, reports queue, broadcast notice, cosmetics (profile effects with
//! live preview, avatar decorations) and default soundboard sounds. Also
//! hosts the shared admin kit and the bot developer portal.

pub mod apps;
mod cosmetics;
mod instance;
pub mod kit;
mod reports;
mod users;

use crate::components::*;
use crate::logic::format::file_size;
use crate::state::{AppCtx, use_app};
use crate::t;
use kit::{Load, load_into};
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{InstanceStats, UserFlags};

pub fn is_instance_admin(ctx: &AppCtx) -> bool {
    ctx.store(Slices::ME, |s| {
        s.me()
            .is_some_and(|m| m.profile.user.flags.contains(UserFlags::INSTANCE_ADMIN))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sec {
    Dashboard,
    Users,
    Guilds,
    Registration,
    Settings,
    Reports,
    Notice,
    Cosmetics,
    Sounds,
}

const SECTIONS: &[(Sec, &str, IconName)] = &[
    (Sec::Dashboard, "admin.dashboard", IconName::Sliders),
    (Sec::Users, "admin.users", IconName::Users),
    (Sec::Guilds, "admin.guilds", IconName::Server),
    (Sec::Registration, "admin.registration", IconName::Key),
    (Sec::Settings, "admin.instance", IconName::Settings),
    (Sec::Reports, "admin.reports", IconName::Alert),
    (Sec::Notice, "admin.notice", IconName::Megaphone),
    (Sec::Cosmetics, "admin.cosmetics", IconName::Sparkles),
    (Sec::Sounds, "admin.sounds", IconName::Volume),
];

#[component]
pub fn InstanceAdminView() -> impl IntoView {
    let ctx = use_app();
    let sec = RwSignal::new(Sec::Dashboard);
    let node = NodeRef::<leptos::html::Div>::new();
    let allowed_memo = Memo::new(move |_| is_instance_admin(&ctx));
    let allowed = move || allowed_memo.get();
    let show_menu = crate::components::settings_shell::start_on_menu(false);
    let page_title = Signal::derive(move || {
        let s = sec.get();
        SECTIONS
            .iter()
            .find(|(x, _, _)| *x == s)
            .map(|(_, k, _)| crate::i18n::tr(k).to_string())
            .unwrap_or_default()
    });
    view! {
        <div class=crate::components::settings_shell::settings_class("settings admin-settings instance-admin", show_menu) role="dialog" aria-modal="true" aria-label=t!("admin.panel") node_ref=node
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if let Some(el) = node.get() {
                    crate::components::modal::trap_tab(&el.into(), &ev);
                }
            }>
            <div class="settings-nav">
                <SettingsMenuBar title=t!("admin.panel").to_string() on_close=move |_| ctx.ui.modal.set(None)/>
                <nav aria-label=t!("admin.panel") on:click=crate::components::settings_shell::nav_click(show_menu)>
                    <h4>{t!("admin.panel")}</h4>
                    {SECTIONS.iter().copied().map(|(s, key, icon)| view! {
                        <button aria-current=move || (sec.get() == s).then_some("page") on:click=move |_| sec.set(s)>
                            <Icon name=icon class="icon-sm"/>{crate::i18n::tr(key)}
                        </button>
                    }).collect_view()}
                </nav>
            </div>
            <SettingsPageBar show_menu=show_menu title=page_title on_close=move |_| ctx.ui.modal.set(None)/>
            <div class="settings-content">
                {move || if !allowed() {
                    view! { <EmptyState title=t!("gs.no_access").to_string() body=t!("admin.not_admin")/> }.into_any()
                } else {
                    match sec.get() {
                        Sec::Dashboard => view! { <Dashboard on_nav=Callback::new(move |s| sec.set(s))/> }.into_any(),
                        Sec::Users => view! { <users::Users/> }.into_any(),
                        Sec::Guilds => view! { <users::Guilds/> }.into_any(),
                        Sec::Registration => view! { <instance::Registration/> }.into_any(),
                        Sec::Settings => view! { <instance::InstanceSettings/> }.into_any(),
                        Sec::Reports => view! { <reports::Reports/> }.into_any(),
                        Sec::Notice => view! { <instance::Notice/> }.into_any(),
                        Sec::Cosmetics => view! { <cosmetics::Cosmetics/> }.into_any(),
                        Sec::Sounds => view! { <cosmetics::DefaultSounds/> }.into_any(),
                    }
                }}
            </div>
            <div class="settings-close">
                <IconButton icon=IconName::X label=t!("settings.close") no_tooltip=true on_click=move |_| ctx.ui.modal.set(None)/>
                <span class="kbd-hint">"ESC"</span>
            </div>
        </div>
    }
}

#[component]
fn Dashboard(on_nav: Callback<Sec>) -> impl IntoView {
    let ctx = use_app();
    let stats = RwSignal::new(Load::<InstanceStats>::Loading);
    let reload = move || load_into(ctx, stats, |c| async move { c.http().admin_stats().await });
    reload();
    let info_load = RwSignal::new(Load::<miackalvin_proto::models::InstanceInfo>::Loading);
    load_into(ctx, info_load, |c| async move {
        c.http().admin_instance().await
    });
    let info = move || info_load.with(|l| l.ready().cloned());
    let card = move |label: &'static str, value: String, icon: IconName, target: Option<Sec>| {
        view! {
            <button type="button" class="stat-card" disabled=target.is_none() on:click=move |_| if let Some(t) = target { on_nav.run(t) }>
                <span class="stat-icon"><Icon name=icon/></span>
                <span class="stat-value">{value}</span>
                <span class="stat-label">{label}</span>
            </button>
        }
    };
    view! {
        <div class="row"><h1 class="grow">{t!("admin.dashboard")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/>
        </div>
        {move || kit::render_load(stats.get(), move |s: InstanceStats| view! {
            <div class="stat-grid">
                {card(t!("admin.stat_users"), s.users.to_string(), IconName::Users, Some(Sec::Users))}
                {card(t!("admin.stat_guilds"), s.guilds.to_string(), IconName::Server, Some(Sec::Guilds))}
                {card(t!("admin.stat_messages"), s.messages.to_string(), IconName::Message, None)}
                {card(t!("admin.stat_storage"), file_size(s.storage_bytes), IconName::Folder, None)}
                {card(t!("admin.stat_online"), s.online_sessions.to_string(), IconName::Globe, None)}
                {card(t!("admin.stat_voice"), s.voice_users.to_string(), IconName::Volume, None)}
            </div>
        })}
        {move || info().map(|i| view! {
            <div class="card kv-card">
                <div class="kv-row"><span class="k">{t!("admin.instance_name")}</span><span class="v grow">{i.name.clone()}</span></div>
                <div class="kv-row"><span class="k">{t!("admin.version")}</span><span class="v grow">{format!("{} · protocol v{}", i.version, i.protocol_version)}</span></div>
                <div class="kv-row"><span class="k">{t!("admin.registration")}</span><span class="v grow">{instance::mode_label(i.registration)}</span></div>
                <div class="kv-row"><span class="k">{t!("admin.max_upload")}</span><span class="v grow">{file_size(i.max_upload_bytes)}</span></div>
                <div class="kv-row"><span class="k">{t!("admin.features")}</span><span class="v grow">
                    {format!("Voice {} · GIF provider {} · Captcha {}", on_off(i.voice_enabled), on_off(i.gif_provider_enabled), on_off(i.captcha_required))}
                </span></div>
            </div>
        })}
    }
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}
