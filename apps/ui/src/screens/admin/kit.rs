//! Shared building blocks for the admin workstream screens (server settings,
//! channel settings, instance admin, developer portal): async load state,
//! uploads with client-side validation, a save bar, type-to-confirm dialogs,
//! role / channel pickers and the permission editors.

use crate::components::*;
use crate::logic::admin::check_upload;
use crate::logic::admin_perms::{self, Actor, Tri};
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_client_core::{Client, UploadData, UploadFile};
use miackalvin_proto::models::{Channel, ChannelKind, Role};
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::rest::{UploadKind, UploadResponse};
use miackalvin_proto::{ChannelId, GuildId, RoleId};

/// Async-loaded data.
#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Loading,
    Failed(String),
    Ready(T),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(t) => Some(t),
            _ => None,
        }
    }
}

/// Run `f` and store its result into `sig`.
pub fn load_into<T, F, Fut>(ctx: AppCtx, sig: RwSignal<Load<T>>, f: F)
where
    T: Send + Sync + 'static,
    F: FnOnce(Client) -> Fut + 'static,
    Fut: std::future::Future<Output = miackalvin_client_core::Result<T>> + 'static,
{
    let Some(c) = ctx.client() else { return };
    sig.set(Load::Loading);
    leptos::task::spawn_local(async move {
        let r = f(c).await;
        // The view may be gone by now.
        let _ = sig.try_set(match r {
            Ok(v) => Load::Ready(v),
            Err(e) => Load::Failed(e.user_message()),
        });
    });
}

/// Standard rendering of a `Load` (skeleton / error / content).
pub fn render_load<T: Clone + 'static, V: IntoView + 'static>(
    l: Load<T>,
    ok: impl FnOnce(T) -> V,
) -> AnyView {
    match l {
        Load::Loading => view! {
            <div class="col"><Skeleton height="48px"/><Skeleton height="48px"/><Skeleton height="48px"/></div>
        }
        .into_any(),
        Load::Failed(e) => view! { <div class="form-error" role="alert">{e}</div> }.into_any(),
        Load::Ready(v) => ok(v).into_any(),
    }
}

/// Validate and upload a local file.
pub async fn upload_file(
    c: &Client,
    kind: UploadKind,
    file: web_sys::File,
) -> Result<UploadResponse, String> {
    check_upload(kind, file.size() as u64, &file.type_())?;
    #[cfg(target_arch = "wasm32")]
    let data = UploadData::Blob(file.clone().into());
    #[cfg(not(target_arch = "wasm32"))]
    let data = UploadData::Bytes(vec![]);
    c.http()
        .upload(
            kind,
            UploadFile {
                filename: file.name(),
                content_type: file.type_(),
                data,
            },
        )
        .await
        .map_err(|e| e.user_message())
}

/// Copy text and confirm with a toast.
pub fn copy(ctx: AppCtx, text: &str) {
    crate::platform::copy_to_clipboard(text);
    ctx.toaster.success(t!("common.copied"));
}

/// Media URL for a storage key.
pub fn media(ctx: AppCtx, key: &str) -> Option<String> {
    ctx.client().map(|c| c.http().media_url(key))
}

/// The current user as a hierarchy [`Actor`] in `guild`.
pub fn my_actor(ctx: AppCtx, guild: GuildId) -> Option<Actor> {
    ctx.store(Slices::GUILDS | Slices::ROLES | Slices::ME, |s| {
        s.guild(guild)
            .map(|g| Actor::new(guild, g.guild.owner_id, &g.roles, &g.me, chrono::Utc::now()))
    })
}

/// Roles of a guild, highest first.
pub fn guild_roles(ctx: AppCtx, guild: GuildId) -> Vec<Role> {
    ctx.store(Slices::ROLES | Slices::GUILDS, |s| {
        s.guild(guild).map(|g| g.roles.clone()).unwrap_or_default()
    })
}

/// Non-thread channels of a guild in sidebar order.
pub fn guild_channels(ctx: AppCtx, guild: GuildId) -> Vec<Channel> {
    ctx.store(Slices::CHANNELS | Slices::GUILDS, |s| {
        let mut v: Vec<Channel> = s
            .channels()
            .filter(|c| c.guild_id == Some(guild) && !c.kind.is_thread())
            .cloned()
            .collect();
        v.sort_by(|a, b| {
            let pa = a
                .parent_id
                .and_then(|p| s.channel(p))
                .map_or(a.position, |p| p.position);
            let pb = b
                .parent_id
                .and_then(|p| s.channel(p))
                .map_or(b.position, |p| p.position);
            let ka = if a.kind == ChannelKind::Category {
                a.position
            } else {
                pa
            };
            let kb = if b.kind == ChannelKind::Category {
                b.position
            } else {
                pb
            };
            ka.cmp(&kb)
                .then((a.kind != ChannelKind::Category).cmp(&(b.kind != ChannelKind::Category)))
                .then(
                    crate::logic::admin_reorder::kind_rank(a.kind)
                        .cmp(&crate::logic::admin_reorder::kind_rank(b.kind)),
                )
                .then(a.position.cmp(&b.position))
                .then(a.id.cmp(&b.id))
        });
        v
    })
}

pub fn role_color(r: &Role) -> String {
    r.color
        .map(|c| crate::logic::format::color_style_bg(&c))
        .unwrap_or_else(|| "var(--text-faint)".into())
}

/// Hidden file input styled as a button.
#[component]
pub fn FileButton(
    #[prop(into)] label: String,
    accept: &'static str,
    #[prop(into)] on_file: Callback<web_sys::File>,
    #[prop(optional)] variant: Variant,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] small: bool,
) -> impl IntoView {
    let cls = format!(
        "btn {}{}",
        match variant {
            Variant::Primary => "btn-primary",
            Variant::Secondary => "btn-secondary",
            Variant::Ghost => "btn-ghost",
            Variant::Danger => "btn-danger",
            Variant::DangerGhost => "btn-danger-ghost",
            Variant::Link => "btn-link",
        },
        if small { " btn-sm" } else { "" }
    );
    view! {
        <label class=move || if disabled.get() { format!("{cls} is-disabled") } else { cls.clone() }>
            <Icon name=IconName::Upload class="icon-sm"/>
            <span>{label}</span>
            <input
                type="file"
                accept=accept
                class="visually-hidden-file"
                disabled=move || disabled.get()
                on:change=move |ev| {
                    let input: web_sys::HtmlInputElement = event_target(&ev);
                    if let Some(f) = input.files().and_then(|l| l.get(0)) {
                        on_file.run(f);
                    }
                    input.set_value("");
                }
            />
        </label>
    }
}

/// Floating "unsaved changes" bar.
#[component]
pub fn SaveBar(
    #[prop(into)] dirty: Signal<bool>,
    #[prop(into)] busy: Signal<bool>,
    #[prop(into)] on_reset: Callback<()>,
    #[prop(into)] on_save: Callback<()>,
) -> impl IntoView {
    view! {
        <Show when=move || dirty.get()>
            <div class="admin-savebar" role="region" aria-label=t!("admin.unsaved")>
                <span class="grow">{t!("admin.unsaved")}</span>
                <Button variant=Variant::Ghost on_click=move |_| on_reset.run(())>{t!("settings.reset")}</Button>
                <Button loading=busy on_click=move |_| on_save.run(())>{t!("settings.save")}</Button>
            </div>
        </Show>
    }
}

/// Destructive confirmation that requires typing `expected`.
#[component]
pub fn TypeToConfirm(
    #[prop(into)] title: String,
    #[prop(into)] body: String,
    #[prop(into)] expected: String,
    #[prop(into)] confirm_label: String,
    #[prop(into)] on_confirm: Callback<()>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let typed = RwSignal::new(String::new());
    let exp = expected.clone();
    let ok = Signal::derive(move || typed.get().trim() == exp.trim());
    view! {
        <Modal on_close=on_close size=ModalSize::Sm title=title sticky=true>
            <div class="modal-body col">
                <p class="muted">{body}</p>
                <Input value=typed label=t!("admin.type_to_confirm") placeholder=expected.clone() autofocus=true/>
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button variant=Variant::Danger disabled=Signal::derive(move || !ok.get()) on_click=move |_| {
                    on_confirm.run(());
                    on_close.run(());
                }>{confirm_label}</Button>
            </div>
        </Modal>
    }
}

/// Multi-select of roles rendered as removable chips plus an "add" select.
#[component]
pub fn RoleChips(
    guild: GuildId,
    selected: RwSignal<Vec<RoleId>>,
    /// Include `@everyone` in the options.
    #[prop(optional)]
    with_everyone: bool,
    #[prop(optional)] label: Option<&'static str>,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    let ctx = use_app();
    let roles = move || guild_roles(ctx, guild);
    let options = move || {
        let sel = selected.get();
        let mut v: Vec<(String, String)> = vec![(String::new(), t!("admin.add_role").to_string())];
        v.extend(
            roles()
                .into_iter()
                .filter(|r| with_everyone || !r.id.is_everyone_of(guild))
                .filter(|r| !sel.contains(&r.id))
                .map(|r| (r.id.to_string(), r.name)),
        );
        v
    };
    view! {
        <div class="field">
            {label.map(|l| view! { <span class="field-label">{l}</span> })}
            <div class="chip-row">
                {move || {
                    let rs = roles();
                    selected.get().into_iter().map(|id| {
                        let r = rs.iter().find(|r| r.id == id).cloned();
                        let name = r.as_ref().map(|r| r.name.clone()).unwrap_or_else(|| "deleted role".into());
                        let color = r.as_ref().map(role_color).unwrap_or_default();
                        view! {
                            <span class="chip">
                                <span class="role-dot" style=format!("background:{color}")></span>
                                {name}
                                <button type="button" class="chip-x" aria-label=t!("admin.remove") disabled=move || disabled.get()
                                    on:click=move |_| selected.update(|v| v.retain(|x| *x != id))>
                                    <Icon name=IconName::X class="icon-xs"/>
                                </button>
                            </span>
                        }
                    }).collect_view()
                }}
                {move || {
                    let opts = options();
                    (opts.len() > 1).then(|| view! {
                        <select class="select select-sm chip-add" aria-label=t!("admin.add_role") disabled=move || disabled.get()
                            on:change=move |ev| {
                                let v = event_target_value(&ev);
                                if let Ok(u) = uuid::Uuid::parse_str(&v) {
                                    selected.update(|s| if !s.contains(&RoleId(u)) { s.push(RoleId(u)) });
                                }
                            }>
                            {opts.into_iter().map(|(v, l)| view! { <option value=v.clone() selected=v.is_empty()>{l}</option> }).collect_view()}
                        </select>
                    })
                }}
            </div>
        </div>
    }
}

/// Multi-select of channels as chips.
#[component]
pub fn ChannelChips(
    guild: GuildId,
    selected: RwSignal<Vec<ChannelId>>,
    #[prop(optional)] label: Option<&'static str>,
    /// Only text-like channels.
    #[prop(optional)]
    text_only: bool,
) -> impl IntoView {
    let ctx = use_app();
    let channels = move || {
        guild_channels(ctx, guild)
            .into_iter()
            .filter(|c| c.kind != ChannelKind::Category)
            .filter(|c| {
                !text_only
                    || matches!(
                        c.kind,
                        ChannelKind::Text | ChannelKind::Announcement | ChannelKind::Forum
                    )
            })
            .collect::<Vec<_>>()
    };
    view! {
        <div class="field">
            {label.map(|l| view! { <span class="field-label">{l}</span> })}
            <div class="chip-row">
                {move || {
                    let cs = channels();
                    selected.get().into_iter().map(|id| {
                        let name = cs.iter().find(|c| c.id == id).map(|c| c.name.clone()).unwrap_or_else(|| "deleted".into());
                        view! {
                            <span class="chip">
                                <Icon name=IconName::Hash class="icon-xs"/>{name}
                                <button type="button" class="chip-x" aria-label=t!("admin.remove") on:click=move |_| selected.update(|v| v.retain(|x| *x != id))>
                                    <Icon name=IconName::X class="icon-xs"/>
                                </button>
                            </span>
                        }
                    }).collect_view()
                }}
                <select class="select select-sm chip-add" aria-label=t!("admin.add_channel")
                    on:change=move |ev| {
                        let v = event_target_value(&ev);
                        if let Ok(u) = uuid::Uuid::parse_str(&v) {
                            selected.update(|s| if !s.contains(&ChannelId(u)) { s.push(ChannelId(u)) });
                        }
                    }>
                    <option value="" selected=true>{t!("admin.add_channel")}</option>
                    {move || {
                        let sel = selected.get();
                        channels().into_iter().filter(|c| !sel.contains(&c.id)).map(|c| view! {
                            <option value=c.id.to_string()>{format!("# {}", c.name)}</option>
                        }).collect_view()
                    }}
                </select>
            </div>
        </div>
    }
}

/// Single channel select with a "none" option.
#[component]
pub fn ChannelSelect(
    guild: GuildId,
    #[prop(into)] value: Signal<Option<ChannelId>>,
    #[prop(into)] on_change: Callback<Option<ChannelId>>,
    label: &'static str,
    /// Which channels to offer.
    filter: fn(&Channel) -> bool,
    #[prop(optional)] none_label: Option<&'static str>,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    let ctx = use_app();
    let options = Signal::derive(move || {
        let mut v = vec![(
            String::new(),
            none_label.unwrap_or(t!("admin.none")).to_string(),
        )];
        v.extend(
            guild_channels(ctx, guild)
                .into_iter()
                .filter(|c| c.kind != ChannelKind::Category && filter(c))
                .map(|c| (c.id.to_string(), c.name)),
        );
        v
    });
    view! {
        {move || view! {
            <Select
                label=label
                value=Signal::derive(move || value.get().map(|c| c.to_string()).unwrap_or_default())
                options=options.get()
                disabled=disabled
                on_change=move |v: String| on_change.run(uuid::Uuid::parse_str(&v).ok().map(ChannelId))
            />
        }}
    }
}

pub fn is_text_channel(c: &Channel) -> bool {
    matches!(c.kind, ChannelKind::Text | ChannelKind::Announcement)
}

pub fn is_voice_channel(c: &Channel) -> bool {
    matches!(c.kind, ChannelKind::Voice | ChannelKind::Stage)
}

pub fn any_channel(c: &Channel) -> bool {
    c.kind != ChannelKind::Category
}

// ── permission editors ───────────────────────────────────────────────────

/// Two-state role permission editor with search, categories and lock
/// explanations. `lock(flag)` returns why a toggle is disabled.
#[component]
pub fn PermGrid(
    #[prop(into)] value: Signal<Permissions>,
    #[prop(into)] on_change: Callback<Permissions>,
    lock: Callback<Permissions, Option<&'static str>>,
) -> impl IntoView {
    let query = RwSignal::new(String::new());
    view! {
        <div class="perm-editor">
            <Input value=query placeholder=t!("admin.perm_search").to_string() icon=IconName::Search class="perm-search"/>
            {move || {
                let q = query.get();
                let groups = admin_perms::filtered(&q, false);
                if groups.is_empty() {
                    return view! { <p class="faint">{t!("admin.perm_none")}</p> }.into_any();
                }
                groups.into_iter().map(|(cat, perms)| view! {
                    <section class="perm-group" aria-label=cat.title>
                        <h4>{cat.title}</h4>
                        {perms.into_iter().map(|info| {
                            let flag = info.flag;
                            let why = Signal::derive(move || lock.run(flag));
                            view! {
                                <div class=move || if why.get().is_some() { "perm-row locked" } else { "perm-row" }>
                                    <div class="perm-text">
                                        <div class="perm-name">{info.name}</div>
                                        <div class="perm-desc">{info.desc}</div>
                                        {move || why.get().map(|w| view! { <div class="perm-lock"><Icon name=IconName::Lock class="icon-xs"/>{w}</div> })}
                                    </div>
                                    <Switch
                                        label=info.name
                                        checked=Signal::derive(move || value.get().contains(flag))
                                        disabled=Signal::derive(move || why.get().is_some())
                                        on_toggle=move |on: bool| {
                                            let mut p = value.get_untracked();
                                            p.set(flag, on);
                                            on_change.run(p);
                                        }
                                    />
                                </div>
                            }
                        }).collect_view()}
                    </section>
                }).collect_view().into_any()
            }}
        </div>
    }
}

/// Tri-state (deny / inherit / allow) channel overwrite editor.
#[component]
pub fn TriGrid(
    #[prop(into)] allow: Signal<Permissions>,
    #[prop(into)] deny: Signal<Permissions>,
    #[prop(into)] on_change: Callback<(Permissions, Permissions)>,
    lock: Callback<Permissions, Option<&'static str>>,
) -> impl IntoView {
    let query = RwSignal::new(String::new());
    view! {
        <div class="perm-editor">
            <Input value=query placeholder=t!("admin.perm_search").to_string() icon=IconName::Search class="perm-search"/>
            {move || {
                let q = query.get();
                admin_perms::filtered(&q, true).into_iter().map(|(cat, perms)| view! {
                    <section class="perm-group" aria-label=cat.title>
                        <h4>{cat.title}</h4>
                        {perms.into_iter().map(|info| {
                            let flag = info.flag;
                            let why = Signal::derive(move || lock.run(flag));
                            let state = Signal::derive(move || admin_perms::tri_of(allow.get(), deny.get(), flag));
                            let set = move |t: Tri| {
                                let (a, d) = admin_perms::with_tri(allow.get_untracked(), deny.get_untracked(), flag, t);
                                on_change.run((a, d));
                            };
                            let btn = move |t: Tri, icon: Option<IconName>, label: &'static str, cls: &'static str| view! {
                                <button
                                    type="button"
                                    class=move || format!("tri-btn {cls}{}", if state.get() == t { " on" } else { "" })
                                    role="radio"
                                    aria-checked=move || if state.get() == t { "true" } else { "false" }
                                    aria-label=format!("{}: {label}", info.name)
                                    title=label
                                    disabled=move || why.get().is_some()
                                    on:click=move |_| set(t)
                                >
                                    {match icon {
                                        Some(i) => view! { <Icon name=i class="icon-sm"/> }.into_any(),
                                        None => view! { <span class="tri-slash" aria-hidden="true">"/"</span> }.into_any(),
                                    }}
                                </button>
                            };
                            view! {
                                <div class=move || if why.get().is_some() { "perm-row locked" } else { "perm-row" }>
                                    <div class="perm-text">
                                        <div class="perm-name">{info.name}</div>
                                        <div class="perm-desc">{info.desc}</div>
                                        {move || why.get().map(|w| view! { <div class="perm-lock"><Icon name=IconName::Lock class="icon-xs"/>{w}</div> })}
                                    </div>
                                    <div class="tri" role="radiogroup" aria-label=info.name>
                                        {btn(Tri::Deny, Some(IconName::X), "Deny", "deny")}
                                        {btn(Tri::Neutral, None, "Inherit", "neutral")}
                                        {btn(Tri::Allow, Some(IconName::Check), "Allow", "allow")}
                                    </div>
                                </div>
                            }
                        }).collect_view()}
                    </section>
                }).collect_view()
            }}
        </div>
    }
}
