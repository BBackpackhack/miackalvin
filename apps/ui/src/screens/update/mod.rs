//! Desktop auto-updates: the "Update available" pill with its release-notes
//! popover, and the Updates settings section. Desktop only — in the browser
//! nothing here renders or calls anything.
//!
//! The shell does all the work (`apps/desktop/src/updater.rs`): it checks the
//! project's release channel, downloads, verifies the signature and installs.
//! This module only shows its state (`update_status`, the `update-available`
//! / `update-progress` / `update-ready` events) and relays the user's
//! decisions (`update_install`, `update_restart`, `update_set_prefs`,
//! `update_check`). The app never restarts unless the user clicks
//! "Restart to update".

use crate::components::*;
use crate::platform;
use crate::t;
use leptos::prelude::*;
use serde::Deserialize;

/// An update on offer (`updater::Info` in the shell).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Info {
    pub version: String,
    pub current_version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub channel: String,
}

/// `updater::Status` in the shell.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Status {
    pub enabled: bool,
    pub current_version: String,
    pub auto_check: bool,
    pub channel: String,
    pub phase: String,
    #[serde(default)]
    pub available: Option<Info>,
    #[serde(default)]
    pub downloaded: u64,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub last_check: Option<u64>,
}

/// What the pill shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pill {
    Available(String),
    Downloading(Option<u8>),
    Ready(String),
    Failed(String),
}

/// Download progress in percent (none while the size is unknown).
pub fn percent(downloaded: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|t| *t > 0)?;
    Some((downloaded.min(total) * 100 / total) as u8)
}

/// The pill for a status, or nothing (updates off, nothing on offer, or the
/// user chose to skip this version).
pub fn pill(status: &Status, skipped: Option<&str>) -> Option<Pill> {
    if !status.enabled {
        return None;
    }
    let info = status.available.as_ref()?;
    match status.phase.as_str() {
        "available" if skipped == Some(info.version.as_str()) => None,
        "available" => Some(Pill::Available(info.version.clone())),
        "downloading" => Some(Pill::Downloading(percent(status.downloaded, status.total))),
        "ready" => Some(Pill::Ready(info.version.clone())),
        "error" => Some(Pill::Failed(info.version.clone())),
        _ => None,
    }
}

/// `2026-11-30T12:00:00Z` → `2026-11-30`.
pub fn short_date(rfc3339: &str) -> &str {
    rfc3339.get(..10).unwrap_or(rfc3339)
}

const SKIPPED_KEY: &str = "update_skipped";

#[derive(Clone, Copy)]
struct Updates {
    status: RwSignal<Option<Status>>,
    open: RwSignal<bool>,
    busy: RwSignal<bool>,
    skipped: RwSignal<Option<String>>,
}

fn use_updates() -> Option<Updates> {
    use_context::<Updates>()
}

fn refresh(u: Updates) {
    platform::desktop_invoke("update_status", serde_json::json!({}), move |r| {
        if let Ok(s) =
            r.and_then(|v| serde_json::from_value::<Status>(v).map_err(|e| e.to_string()))
        {
            u.status.set(Some(s));
        }
    });
}

/// Provide the update state and subscribe to the shell's events. Call once
/// from the root component; a no-op outside the desktop app.
pub fn install() {
    let u = Updates {
        status: RwSignal::new(None),
        open: RwSignal::new(false),
        busy: RwSignal::new(false),
        skipped: RwSignal::new(platform::kv().get(SKIPPED_KEY)),
    };
    provide_context(u);
    if !platform::is_desktop() {
        return;
    }
    refresh(u);
    platform::on_desktop_event("update-available", move |_| refresh(u));
    platform::on_desktop_event("update-ready", move |_| refresh(u));
    platform::on_desktop_event("update-progress", move |v| {
        let downloaded = v.get("downloaded").and_then(|d| d.as_u64()).unwrap_or(0);
        let total = v.get("total").and_then(|t| t.as_u64());
        u.status.update(|s| {
            if let Some(s) = s {
                s.phase = "downloading".into();
                s.downloaded = downloaded;
                s.total = total;
            }
        });
    });
}

fn start_install(u: Updates) {
    u.busy.set(true);
    u.status.update(|s| {
        if let Some(s) = s {
            s.phase = "downloading".into();
            s.downloaded = 0;
            s.total = None;
            s.error = None;
        }
    });
    platform::desktop_invoke("update_install", serde_json::json!({}), move |_| {
        u.busy.set(false);
        refresh(u);
    });
}

fn restart(u: Updates) {
    u.busy.set(true);
    platform::desktop_invoke("update_restart", serde_json::json!({}), move |r| {
        u.busy.set(false);
        if let Err(e) = r {
            u.status.update(|s| {
                if let Some(s) = s {
                    s.error = Some(e);
                }
            });
        }
    });
}

/// "Update available — vX.Y.Z" (desktop only), with the release notes and
/// the install / restart buttons in a popover.
#[component]
pub fn UpdatePill() -> impl IntoView {
    let Some(u) = use_updates() else {
        return ().into_any();
    };
    let current = move || {
        u.status
            .with(|s| s.as_ref().and_then(|s| pill(s, u.skipped.get().as_deref())))
    };
    let anchor = NodeRef::<leptos::html::Button>::new();
    view! {
        <Show when=move || current().is_some()>
            <button
                type="button"
                class=move || match current() {
                    Some(Pill::Ready(_)) => "update-pill ready",
                    Some(Pill::Failed(_)) => "update-pill failed",
                    _ => "update-pill",
                }
                node_ref=anchor
                aria-haspopup="dialog"
                aria-expanded=move || if u.open.get() { "true" } else { "false" }
                // the popover closes on outside mousedown; this is the toggle
                on:mousedown=|ev| ev.stop_propagation()
                on:click=move |_| u.open.update(|o| *o = !*o)
            >
                <Icon name=IconName::Download class="icon-sm"/>
                <span>{move || match current() {
                    Some(Pill::Available(v)) => t!("update.pill.available", version = v),
                    Some(Pill::Downloading(Some(p))) => t!("update.pill.downloading_pct", pct = p),
                    Some(Pill::Downloading(None)) => t!("update.pill.downloading").to_string(),
                    Some(Pill::Ready(_)) => t!("update.pill.ready").to_string(),
                    Some(Pill::Failed(_)) => t!("update.pill.failed").to_string(),
                    None => String::new(),
                }}</span>
            </button>
            <Show when=move || u.open.get()>
                {move || {
                    let (x, y) = anchor
                        .get()
                        .map(|el| {
                            let r = el.get_bounding_client_rect();
                            (r.left() + r.width() / 2.0 - 180.0, r.bottom() + 6.0)
                        })
                        .unwrap_or((16.0, 48.0));
                    view! {
                        <Popover x=x y=y width=360.0 height_hint=320.0 class="update-popover" on_close=move |_| u.open.set(false)>
                            <UpdateDetails u=u/>
                        </Popover>
                    }
                }}
            </Show>
        </Show>
    }
    .into_any()
}

#[component]
fn UpdateDetails(u: Updates) -> impl IntoView {
    let status = move || u.status.get().unwrap_or_default();
    let info = move || status().available.unwrap_or_default();
    let phase = move || status().phase;
    view! {
        <div class="update-details" aria-label=t!("update.title")>
            <div class="update-head">
                <strong>{move || t!("update.heading", version = info().version)}</strong>
                <span class="faint">
                    {move || t!("update.current", version = info().current_version)}
                    {move || info().date.map(|d| format!(" · {}", short_date(&d)))}
                    {move || (info().channel == "beta").then_some(" · beta")}
                </span>
            </div>
            // Plain text: release notes are never rendered as HTML.
            <div class="update-notes">
                {move || info().notes.filter(|n| !n.is_empty()).unwrap_or_else(|| t!("update.no_notes").to_string())}
            </div>
            <Show when=move || phase() == "downloading">
                <div
                    class="update-progress"
                    role="progressbar"
                    aria-valuemin="0"
                    aria-valuemax="100"
                    aria-valuenow=move || { let s = status(); percent(s.downloaded, s.total).map(|p| p.to_string()) }
                >
                    <div style=move || {
                        let s = status();
                        format!("width:{}%", percent(s.downloaded, s.total).unwrap_or(5))
                    }></div>
                </div>
            </Show>
            {move || status().error.filter(|_| phase() == "error").map(|e| view! {
                <p class="update-error" role="alert">{e}</p>
            })}
            <div class="update-actions">
                {move || match phase().as_str() {
                    "ready" => view! {
                        <p class="faint update-hint">{t!("update.ready_hint")}</p>
                        <Button variant=Variant::Ghost size=Size::Sm on_click=move |_| u.open.set(false)>{t!("update.later")}</Button>
                        <Button size=Size::Sm loading=u.busy on_click=move |_| restart(u) class="update-restart">{t!("update.restart")}</Button>
                    }.into_any(),
                    "downloading" => view! {
                        <Button size=Size::Sm loading=true>{t!("update.downloading")}</Button>
                    }.into_any(),
                    p => {
                        let retry = p == "error";
                        view! {
                            <Button variant=Variant::Link size=Size::Sm on_click=move |_| {
                                let v = info().version;
                                platform::kv().set(SKIPPED_KEY, &v);
                                u.skipped.set(Some(v));
                                u.open.set(false);
                            }>{t!("update.skip")}</Button>
                            <Button variant=Variant::Ghost size=Size::Sm on_click=move |_| u.open.set(false)>{t!("update.later")}</Button>
                            <Button size=Size::Sm icon=IconName::Download loading=u.busy on_click=move |_| start_install(u) class="update-install">
                                {if retry { t!("update.retry") } else { t!("update.install") }}
                            </Button>
                        }.into_any()
                    }
                }}
            </div>
        </div>
    }
}

/// Settings → Updates (desktop only).
#[component]
pub fn UpdateSettings() -> impl IntoView {
    let Some(u) = use_updates() else {
        return ().into_any();
    };
    refresh(u);
    let checking = RwSignal::new(false);
    let result = RwSignal::new(None::<String>);
    let status = move || u.status.get().unwrap_or_default();
    let set_prefs = move |auto_check: bool, channel: String| {
        platform::desktop_invoke(
            "update_set_prefs",
            serde_json::json!({ "auto_check": auto_check, "channel": channel }),
            move |r| match r
                .and_then(|v| serde_json::from_value::<Status>(v).map_err(|e| e.to_string()))
            {
                Ok(s) => u.status.set(Some(s)),
                Err(e) => result.set(Some(e)),
            },
        );
    };
    let check_now = move |_| {
        checking.set(true);
        result.set(None);
        platform::desktop_invoke("update_check", serde_json::json!({}), move |r| {
            checking.set(false);
            result.set(Some(match r {
                Ok(serde_json::Value::Null) => t!("update.up_to_date").to_string(),
                Ok(v) => t!(
                    "update.pill.available",
                    version = v.get("version").and_then(|x| x.as_str()).unwrap_or("?")
                ),
                Err(e) => e,
            }));
            // un-skip: the user asked explicitly
            platform::kv().set(SKIPPED_KEY, "");
            u.skipped.set(None);
            refresh(u);
        });
    };
    view! {
        <h1>{t!("settings.updates")}</h1>
        <Show
            when=move || status().enabled
            fallback=|| view! { <p class="faint">{t!("update.disabled")}</p> }
        >
            <p>{move || t!("update.version", version = status().current_version)}</p>
            <div class="settings-section card">
                <SwitchRow
                    title=t!("update.auto")
                    description=t!("update.auto.body")
                    checked=Signal::derive(move || status().auto_check)
                    on_toggle=move |v| set_prefs(v, status().channel)
                />
            </div>
            <div class="settings-section">
                <Select
                    label=t!("update.channel")
                    value=Signal::derive(move || status().channel)
                    options=vec![
                        ("stable".to_string(), t!("update.channel.stable").to_string()),
                        ("beta".to_string(), t!("update.channel.beta").to_string()),
                    ]
                    on_change=move |c: String| set_prefs(status().auto_check, c)
                />
                <p class="faint">{t!("update.channel.body")}</p>
            </div>
            <div class="settings-section row update-check-row">
                <Button variant=Variant::Secondary icon=IconName::Refresh loading=checking on_click=check_now>
                    {t!("update.check_now")}
                </Button>
                <span class="faint" role="status">{move || result.get()}</span>
            </div>
            <p class="faint">{t!("update.source")}</p>
        </Show>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(phase: &str, version: Option<&str>) -> Status {
        Status {
            enabled: true,
            current_version: "0.1.0".into(),
            auto_check: true,
            channel: "stable".into(),
            phase: phase.into(),
            available: version.map(|v| Info {
                version: v.into(),
                current_version: "0.1.0".into(),
                ..Info::default()
            }),
            ..Status::default()
        }
    }

    #[test]
    fn pill_follows_the_shell_state() {
        assert_eq!(pill(&status("idle", None), None), None);
        assert_eq!(
            pill(&status("available", Some("0.2.0")), None),
            Some(Pill::Available("0.2.0".into()))
        );
        assert_eq!(
            pill(&status("available", Some("0.2.0")), Some("0.2.0")),
            None,
            "skipped"
        );
        assert_eq!(
            pill(&status("available", Some("0.2.1")), Some("0.2.0")),
            Some(Pill::Available("0.2.1".into())),
            "a newer version is shown again"
        );
        let mut s = status("downloading", Some("0.2.0"));
        s.downloaded = 50;
        s.total = Some(200);
        assert_eq!(pill(&s, None), Some(Pill::Downloading(Some(25))));
        assert_eq!(
            pill(&status("ready", Some("0.2.0")), Some("0.2.0")),
            Some(Pill::Ready("0.2.0".into()))
        );
        assert_eq!(
            pill(&status("error", Some("0.2.0")), None),
            Some(Pill::Failed("0.2.0".into()))
        );
        let mut off = status("available", Some("0.2.0"));
        off.enabled = false;
        assert_eq!(pill(&off, None), None, "unconfigured builds show nothing");
    }

    #[test]
    fn percentages() {
        assert_eq!(percent(0, None), None);
        assert_eq!(percent(10, Some(0)), None);
        assert_eq!(percent(0, Some(10)), Some(0));
        assert_eq!(percent(10, Some(10)), Some(100));
        assert_eq!(percent(20, Some(10)), Some(100));
        assert_eq!(short_date("2026-11-30T12:00:00Z"), "2026-11-30");
        assert_eq!(short_date("x"), "x");
    }

    #[test]
    fn parses_the_shell_status() {
        let s: Status = serde_json::from_value(serde_json::json!({
            "enabled": true, "current_version": "0.1.0", "auto_check": false, "channel": "beta",
            "phase": "available", "downloaded": 0, "total": null, "error": null, "last_check": 1,
            "available": { "version": "0.2.0-beta.1", "current_version": "0.1.0", "notes": "n",
                           "date": "2026-11-30T12:00:00Z", "channel": "beta" }
        }))
        .unwrap();
        assert_eq!(pill(&s, None), Some(Pill::Available("0.2.0-beta.1".into())));
        assert!(!s.auto_check);
    }
}
