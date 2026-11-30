//! "Reconnecting…" / "Disconnected" banner.

use crate::app::sign_out;
use crate::components::*;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::ConnectionState;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::gateway::close;

#[component]
pub fn ConnectionBanner() -> impl IntoView {
    let ctx = use_app();
    let state = move || ctx.store(Slices::CONNECTION, |s| s.connection().clone());
    let ready = move || ctx.store(Slices::ME, |s| s.is_ready());
    move || {
        let st = state();
        match st {
            ConnectionState::Reconnecting { attempt, .. } if ready() || attempt > 1 => Some(
                view! {
                    <div class="conn-banner" role="status">
                        <span class="spinner" style="width:14px;height:14px"></span>
                        <span>{t!("shell.reconnecting")}</span>
                        <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| {
                            if let Some(g) = ctx.client().and_then(|c| c.gateway()) {
                                g.reconnect_now();
                            }
                        }>{t!("shell.reconnect_now")}</Button>
                    </div>
                }
                .into_any(),
            ),
            ConnectionState::Connecting { attempt }
            | ConnectionState::Reconnecting { attempt, .. }
                if attempt > 0 =>
            {
                Some(
                    view! {
                        <div class="conn-banner" role="status">
                            <span class="spinner" style="width:14px;height:14px"></span>
                            <span>{t!("shell.connecting")}</span>
                        </div>
                    }
                    .into_any(),
                )
            }
            ConnectionState::Failed { code, reason } => {
                let auth = matches!(code, Some(close::AUTH_FAILED | close::SESSION_REVOKED));
                Some(
                    view! {
                        <div class="conn-banner failed" role="alert">
                            <Icon name=IconName::WifiOff class="icon-sm"/>
                            <span>{t!("shell.disconnected")} " — " {reason}</span>
                            {if auth {
                                view! { <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| sign_out(ctx)>{t!("shell.sign_in_again")}</Button> }.into_any()
                            } else {
                                view! { <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| {
                                    if let Some(g) = ctx.client().and_then(|c| c.gateway()) {
                                        g.reconnect_now();
                                    }
                                }>{t!("shell.reconnect_now")}</Button> }.into_any()
                            }}
                        </div>
                    }
                    .into_any(),
                )
            }
            _ => None,
        }
    }
}
