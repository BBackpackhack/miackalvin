//! Instance-wide reports queue: filter by status, resolve / dismiss, and
//! jump to the reported message, user or guild.

use super::kit::{Load, load_into, render_load};
use crate::components::*;
use crate::logic::dates;
use crate::state::{AppCtx, ModalKind, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{Report, ReportStatus, ReportTarget};
use miackalvin_proto::rest::UpdateReportRequest;

fn status_key(s: ReportStatus) -> &'static str {
    match s {
        ReportStatus::Open => "open",
        ReportStatus::Resolved => "resolved",
        ReportStatus::Dismissed => "dismissed",
    }
}

fn describe(ctx: AppCtx, t: &ReportTarget) -> String {
    match t {
        ReportTarget::Message { channel_id, .. } => {
            let name = ctx.peek(|s| s.channel(*channel_id).map(|c| c.name.clone()));
            format!(
                "Message in #{}",
                name.unwrap_or_else(|| "unknown channel".into())
            )
        }
        ReportTarget::User { user_id } => {
            let name = ctx.peek(|s| s.user(*user_id).map(|u| u.username.clone()));
            format!("User @{}", name.unwrap_or_else(|| user_id.to_string()))
        }
        ReportTarget::Guild { guild_id } => {
            let name = ctx.peek(|s| s.guild(*guild_id).map(|g| g.guild.name.clone()));
            format!("Server {}", name.unwrap_or_else(|| guild_id.to_string()))
        }
    }
}

/// Navigate to whatever a report points at.
pub fn jump(ctx: AppCtx, t: &ReportTarget) {
    match t.clone() {
        ReportTarget::Message {
            channel_id,
            message_id,
        } => {
            if !ctx.peek(|s| s.can_view(channel_id)) {
                ctx.toaster.warning(
                    t!("admin.report_no_access"),
                    t!("admin.report_no_access.body"),
                );
                return;
            }
            ctx.ui.modal.set(None);
            ctx.ui.highlight.set(Some(message_id));
            ctx.open_channel(channel_id);
            if let Some(c) = ctx.client() {
                leptos::task::spawn_local(async move {
                    let _ = c.jump_to(channel_id, message_id).await;
                });
            }
        }
        ReportTarget::User { user_id } => ctx.ui.modal.set(Some(ModalKind::Profile {
            user: user_id,
            guild: None,
        })),
        ReportTarget::Guild { guild_id } => {
            if ctx.peek(|s| s.guild(guild_id).is_some()) {
                ctx.ui.modal.set(None);
                ctx.open_guild(guild_id);
            } else {
                ctx.toaster
                    .warning(t!("admin.report_no_access"), t!("admin.report_not_member"));
            }
        }
    }
}

#[component]
pub fn Reports() -> impl IntoView {
    let ctx = use_app();
    let list = RwSignal::new(Load::<Vec<Report>>::Loading);
    let reload = move || load_into(ctx, list, |c| async move { c.http().admin_reports().await });
    reload();
    let filter = RwSignal::new("open");
    let set_status = move |id: miackalvin_proto::ReportId, status: ReportStatus| {
        ctx.spawn("Couldn't update report", move |c| async move {
            let r = c
                .http()
                .update_report(id, &UpdateReportRequest { status })
                .await?;
            list.update(|l| {
                if let Load::Ready(v) = l
                    && let Some(x) = v.iter_mut().find(|x| x.id == id)
                {
                    *x = r
                }
            });
            Ok(())
        });
    };
    let count = move |s: ReportStatus| {
        list.with(|l| {
            l.ready()
                .map_or(0, |v| v.iter().filter(|r| r.status == s).count() as u32)
        })
    };
    view! {
        <div class="row"><h1 class="grow">{t!("admin.reports")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/>
        </div>
        <Tabs
            tabs=Signal::derive(move || vec![
                TabItem::new("open", t!("admin.report_open")).badge(count(ReportStatus::Open)),
                TabItem::new("resolved", t!("admin.report_resolved")),
                TabItem::new("dismissed", t!("admin.report_dismissed")),
                TabItem::new("all", t!("admin.all")),
            ])
            selected=Signal::derive(move || filter.get())
            on_select=move |id: &'static str| filter.set(id)/>
        {move || render_load(list.get(), move |v: Vec<Report>| {
            let f = filter.get();
            let mut v: Vec<Report> = v.into_iter().filter(|r| f == "all" || status_key(r.status) == f).collect();
            v.sort_by_key(|r| std::cmp::Reverse(r.created_at));
            if v.is_empty() {
                return view! { <EmptyState title=t!("admin.report_none").to_string() body=t!("admin.report_none.body")/> }.into_any();
            }
            let now = crate::platform::local_now();
            v.into_iter().map(|r| {
                let id = r.id;
                let target = r.target.clone();
                let reporter = ctx.store(Slices::USERS, |s| s.user(r.reporter_id).map(|u| format!("@{}", u.username))).unwrap_or_else(|| format!("…{}", &r.reporter_id.to_string()[30..]));
                let guild = r.guild_id.and_then(|g| ctx.peek(|s| s.guild(g).map(|g| g.guild.name.clone())));
                view! {
                    <div class=format!("card report-row status-{}", status_key(r.status))>
                        <div class="grow col" style="gap:4px;min-width:0">
                            <div class="row" style="gap:8px;flex-wrap:wrap">
                                <b>{describe(ctx, &r.target)}</b>
                                <span class=format!("pill-tag {}", match r.status { ReportStatus::Open => "warn", ReportStatus::Resolved => "ok", ReportStatus::Dismissed => "" })>{status_key(r.status)}</span>
                                {guild.map(|g| view! { <span class="faint">{format!("in {g}")}</span> })}
                            </div>
                            <div class="report-reason">{format!("“{}”", r.reason)}</div>
                            <div class="faint" style="font-size:.8rem">{format!("Reported by {reporter} · {}", dates::relative(dates::local(r.created_at), now))}</div>
                        </div>
                        <div class="row admin-actions">
                            <Button size=Size::Sm variant=Variant::Ghost icon=IconName::External on_click=move |_| jump(ctx, &target)>{t!("admin.report_jump")}</Button>
                            {(r.status == ReportStatus::Open).then(|| view! {
                                <Button size=Size::Sm on_click=move |_| set_status(id, ReportStatus::Resolved)>{t!("admin.report_resolve")}</Button>
                                <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| set_status(id, ReportStatus::Dismissed)>{t!("admin.report_dismiss")}</Button>
                            })}
                            {(r.status != ReportStatus::Open).then(|| view! {
                                <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| set_status(id, ReportStatus::Open)>{t!("admin.report_reopen")}</Button>
                            })}
                        </div>
                    </div>
                }
            }).collect_view().into_any()
        })}
    }
}
