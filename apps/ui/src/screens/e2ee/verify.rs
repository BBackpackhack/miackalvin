//! User verification: the 60-digit safety number (12 groups of 5) and a QR
//! code over both users' cross-signing master keys, "mark as verified",
//! and the user's devices with their signature state.

use super::{fingerprint_view, manager, name_of};
use crate::components::*;
use crate::logic::qr::qr_path;
use crate::state::use_app;
use crate::t;
use base64::Engine as _;
use leptos::prelude::*;
use miackalvin_client_core::e2ee::{DeviceSignature, Verification};
use miackalvin_client_core::store::Slices;
use miackalvin_proto::UserId;

/// Text encoded in the verification QR code (binary payload, base64url).
pub fn qr_text(payload: &[u8]) -> String {
    format!(
        "MKV1:{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload)
    )
}

#[component]
pub fn VerifyModal(user: UserId, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let name = name_of(&ctx, user);
    let number = RwSignal::new(None::<Result<(Vec<String>, String), String>>);
    let busy = RwSignal::new(false);
    if let Some(m) = manager(&ctx) {
        leptos::task::spawn_local(async move {
            let r = m
                .safety_number(user)
                .await
                .map(|sn| {
                    (
                        sn.groups().into_iter().map(str::to_string).collect(),
                        qr_text(&sn.qr_payload()),
                    )
                })
                .map_err(|e| miackalvin_client_core::e2ee::manager::e2ee_message(&e));
            number.set(Some(r));
        });
    } else {
        number.set(Some(Err(t!("e2ee.status.unavailable").to_string())));
    }
    let trust = move || ctx.store(Slices::E2EE, |s| s.e2ee().users.get(&user).cloned());
    let set = move |verified: bool| {
        let Some(m) = manager(&ctx) else { return };
        busy.set(true);
        let who = name_of(&ctx, user);
        leptos::task::spawn_local(async move {
            match m.set_verified(user, verified).await {
                Ok(()) if verified => ctx.toaster.success(t!("e2ee.verify.verified", name = who)),
                Ok(()) => {}
                Err(e) => ctx.toaster.error(t!("common.error"), e.user_message()),
            }
            busy.set(false);
        });
    };
    let title = t!("e2ee.verify.title", name = name.clone());
    let body = t!("e2ee.verify.body", name = name.clone());
    let devices_title = t!("e2ee.verify.devices", name = name.clone());
    view! {
        <Modal on_close=on_close title=title size=ModalSize::Md class="e2ee-verify">
            <div class="modal-body col" style="gap:16px">
                <p class="muted">{body}</p>
                {move || match number.get() {
                    None => view! { <Skeleton height="120px"/> }.into_any(),
                    Some(Err(e)) => view! { <div class="form-error">{e}</div> }.into_any(),
                    Some(Ok((groups, qr))) => {
                        let svg = qr_path(&qr);
                        view! {
                            <div class="e2ee-safety">
                                <div class="e2ee-digits" role="group" aria-label="Safety number">
                                    {groups.into_iter().map(|g| view! { <code>{g}</code> }).collect_view()}
                                </div>
                                {svg.map(|(w, d)| view! {
                                    <svg class="e2ee-qr" viewBox=format!("-2 -2 {} {}", w + 4, w + 4) role="img" aria-label=t!("e2ee.verify.qr") shape-rendering="crispEdges">
                                        <path d=d fill="#0a0c13"></path>
                                    </svg>
                                })}
                            </div>
                        }.into_any()
                    }
                }}
                {move || {
                    let t = trust();
                    let v = t.as_ref().map(|t| t.verification).unwrap_or_default();
                    let ready = matches!(number.get(), Some(Ok(_)));
                    view! {
                        <div class="row" style="justify-content:flex-end;gap:8px">
                            {match v {
                                Verification::Verified => view! {
                                    <span class="pill-tag e2ee-ok"><Icon name=IconName::Shield class="icon-xs"/>{t!("e2ee.device.signed")}</span>
                                    <Button variant=Variant::Ghost loading=busy on_click=move |_| set(false)>{t!("e2ee.verify.unmark")}</Button>
                                }.into_any(),
                                _ => view! {
                                    <Button icon=IconName::Shield loading=busy disabled=Signal::derive(move || !ready) on_click=move |_| set(true)>{t!("e2ee.verify.mark")}</Button>
                                }.into_any(),
                            }}
                        </div>
                    }
                }}
                <div class="col" style="gap:6px">
                    <h4 class="e2ee-subtitle">{devices_title}</h4>
                    {move || trust().map(|t| t.devices.into_iter().map(|d| {
                        let (cls, label) = match d.signature {
                            DeviceSignature::Signed => ("pill-tag e2ee-ok", t!("e2ee.device.signed")),
                            DeviceSignature::Unsigned => ("pill-tag e2ee-unverified", t!("e2ee.device.unsigned")),
                            DeviceSignature::Invalid => ("pill-tag e2ee-bad", t!("e2ee.device.invalid")),
                        };
                        view! {
                            <div class="session-row e2ee-device">
                                <span class="dev-icon"><Icon name=IconName::Monitor/></span>
                                <div class="grow col" style="gap:2px;min-width:0">
                                    <div class="row"><strong class="ellipsis">{d.name.clone()}</strong><span class=cls>{label}</span></div>
                                    {fingerprint_view(&d.fingerprint)}
                                </div>
                            </div>
                        }
                    }).collect_view())}
                </div>
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_text_is_compact_and_renderable() {
        let payload = vec![7u8; 100];
        let s = qr_text(&payload);
        assert!(s.starts_with("MKV1:"));
        assert!(!s.contains('='));
        assert!(qr_path(&s).is_some());
    }
}
