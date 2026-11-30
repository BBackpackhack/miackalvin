//! Overview: name, icon / banner / invite splash (uploaded first, previewed
//! un-cropped), description, vanity URL, system / rules / AFK channels, AFK
//! timeout, verification level, discovery, and the guild theme (built-in
//! picker, accent quick-pick, token editor, `.mtheme` import / export, live
//! preview — all through the shared theme engine).

use crate::components::*;
use crate::logic::admin::{AFK_TIMEOUTS, fmt_duration};
use crate::screens::admin::kit::{
    ChannelSelect, FileButton, SaveBar, is_text_channel, is_voice_channel, media, upload_file,
};
use crate::state::use_app;
use crate::t;
use crate::theme::{self, builtin};
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{Guild, VerificationLevel};
use miackalvin_proto::rest::{Patch, UpdateGuildRequest, UploadKind};
use miackalvin_proto::theme::{Theme, ThemeBase, TokenKind, token_kind};
use miackalvin_proto::{ChannelId, GuildId, limits, validate};

#[derive(Clone, Debug, PartialEq)]
enum Img {
    Keep,
    Clear,
    /// (upload id, preview url)
    Set(String, String),
}

#[derive(Clone, Debug, PartialEq)]
struct Draft {
    name: String,
    description: String,
    vanity: String,
    system: Option<ChannelId>,
    rules: Option<ChannelId>,
    afk: Option<ChannelId>,
    afk_timeout: u32,
    verification: VerificationLevel,
    discoverable: bool,
    theme: Option<Theme>,
    icon: Img,
    banner: Img,
    splash: Img,
}

fn draft_of(g: &Guild) -> Draft {
    Draft {
        name: g.name.clone(),
        description: g.description.clone().unwrap_or_default(),
        vanity: g.vanity_code.clone().unwrap_or_default(),
        system: g.system_channel_id,
        rules: g.rules_channel_id,
        afk: g.afk_channel_id,
        afk_timeout: g.afk_timeout_secs,
        verification: g.verification_level,
        discoverable: g.discoverable,
        theme: g.theme.clone(),
        icon: Img::Keep,
        banner: Img::Keep,
        splash: Img::Keep,
    }
}

fn text_patch(new: &str, old: Option<&str>) -> Patch<String> {
    let new = new.trim();
    if Some(new) == old || (new.is_empty() && old.is_none()) {
        Patch::Keep
    } else if new.is_empty() {
        Patch::Clear
    } else {
        Patch::Set(new.to_string())
    }
}

fn opt_patch<T: PartialEq + Clone>(new: &Option<T>, old: &Option<T>) -> Patch<T> {
    match (new, old) {
        (a, b) if a == b => Patch::Keep,
        (None, _) => Patch::Clear,
        (Some(v), _) => Patch::Set(v.clone()),
    }
}

fn img_patch(i: &Img) -> Patch<String> {
    match i {
        Img::Keep => Patch::Keep,
        Img::Clear => Patch::Clear,
        Img::Set(id, _) => Patch::Set(id.clone()),
    }
}

/// Build the PATCH body from the changes between `d` and the saved guild.
fn request(d: &Draft, g: &Guild) -> UpdateGuildRequest {
    UpdateGuildRequest {
        name: (d.name.trim() != g.name).then(|| d.name.trim().to_string()),
        icon: img_patch(&d.icon),
        banner: img_patch(&d.banner),
        splash: img_patch(&d.splash),
        description: text_patch(&d.description, g.description.as_deref()),
        vanity_code: text_patch(&d.vanity, g.vanity_code.as_deref()),
        afk_channel_id: opt_patch(&d.afk, &g.afk_channel_id),
        afk_timeout_secs: (d.afk_timeout != g.afk_timeout_secs).then_some(d.afk_timeout),
        system_channel_id: opt_patch(&d.system, &g.system_channel_id),
        rules_channel_id: opt_patch(&d.rules, &g.rules_channel_id),
        discoverable: (d.discoverable != g.discoverable).then_some(d.discoverable),
        theme: opt_patch(&d.theme, &g.theme),
        verification_level: (d.verification != g.verification_level).then_some(d.verification),
        owner_id: None,
    }
}

fn validate_draft(d: &Draft) -> Option<String> {
    if let Err(e) = validate::display_text(&d.name, limits::GUILD_NAME_MIN, limits::GUILD_NAME_MAX)
    {
        return Some(format!("Name {e}."));
    }
    if d.description.chars().count() > limits::GUILD_DESCRIPTION_MAX {
        return Some("Description is too long.".into());
    }
    if !d.vanity.trim().is_empty()
        && let Err(e) = validate::vanity_code(d.vanity.trim())
    {
        return Some(format!("Vanity URL {e}."));
    }
    if let Some(t) = &d.theme
        && let Err(errs) = t.validate()
    {
        return Some(format!("Theme: {}", errs.join("; ")));
    }
    None
}

const VERIFICATION: &[(VerificationLevel, &str, &str)] = &[
    (VerificationLevel::None, "None", "Unrestricted"),
    (VerificationLevel::Low, "Low", "Must have a verified email"),
    (
        VerificationLevel::Medium,
        "Medium",
        "Account older than 5 minutes",
    ),
    (
        VerificationLevel::High,
        "High",
        "Member of this server for 10 minutes",
    ),
];

#[component]
pub fn Overview(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let saved = move || ctx.store(Slices::GUILDS, |s| s.guild(guild).map(|g| g.guild.clone()));
    let Some(g0) = saved() else {
        return view! { <Spinner/> }.into_any();
    };
    let draft = RwSignal::new(draft_of(&g0));
    let base = StoredValue::new(draft_of(&g0));
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let name = RwSignal::new(g0.name.clone());
    let description = RwSignal::new(g0.description.clone().unwrap_or_default());
    let vanity = RwSignal::new(g0.vanity_code.clone().unwrap_or_default());
    Effect::new(move |_| {
        let (n, d, v) = (name.get(), description.get(), vanity.get());
        draft.update(|x| {
            x.name = n;
            x.description = d;
            x.vanity = v;
        });
    });
    // Track external updates (another admin saved) while nothing is edited.
    Effect::new(move |_| {
        if let Some(g) = saved() {
            let fresh = draft_of(&g);
            if draft.get_untracked() == base.get_value() && fresh != base.get_value() {
                name.set(fresh.name.clone());
                description.set(fresh.description.clone());
                vanity.set(fresh.vanity.clone());
                draft.set(fresh.clone());
                base.set_value(fresh);
            }
        }
    });
    let dirty = Signal::derive(move || draft.get() != base.get_value());

    let reset = move |_| {
        let b = base.get_value();
        name.set(b.name.clone());
        description.set(b.description.clone());
        vanity.set(b.vanity.clone());
        draft.set(b);
        error.set(None);
    };
    let save = move |_| {
        let d = draft.get_untracked();
        if let Some(e) = validate_draft(&d) {
            error.set(Some(e));
            return;
        }
        let Some(g) = ctx.peek(|s| s.guild(guild).map(|g| g.guild.clone())) else {
            return;
        };
        let req = request(&d, &g);
        let Some(c) = ctx.client() else { return };
        busy.set(true);
        error.set(None);
        leptos::task::spawn_local(async move {
            match c.http().update_guild(guild, &req).await {
                Ok(updated) => {
                    c.store()
                        .apply(&miackalvin_proto::gateway::Event::GuildUpdate(
                            updated.clone(),
                        ));
                    let fresh = draft_of(&updated);
                    base.set_value(fresh.clone());
                    draft.set(fresh);
                    ctx.toaster.success(t!("admin.saved"));
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            busy.set(false);
        });
    };

    let pick = move |kind: UploadKind, f: web_sys::File| {
        let Some(c) = ctx.client() else { return };
        let preview = crate::platform::object_url(&f).unwrap_or_default();
        leptos::task::spawn_local(async move {
            match upload_file(&c, kind, f).await {
                Ok(u) => draft.update(|d| {
                    let v = Img::Set(u.upload_id.to_string(), preview);
                    match kind {
                        UploadKind::GuildIcon => d.icon = v,
                        UploadKind::GuildBanner => d.banner = v,
                        _ => d.splash = v,
                    }
                }),
                Err(e) => ctx.toaster.error(t!("admin.upload_failed"), e),
            }
        });
    };

    let image_url = move |kind: UploadKind| {
        let d = draft.get();
        let g = saved();
        let (edit, current) = match kind {
            UploadKind::GuildIcon => (d.icon, g.and_then(|g| g.icon.map(|a| a.key))),
            UploadKind::GuildBanner => (d.banner, g.and_then(|g| g.banner.map(|a| a.key))),
            _ => (d.splash, g.and_then(|g| g.splash.map(|a| a.key))),
        };
        match edit {
            Img::Set(_, url) => Some(url),
            Img::Clear => None,
            Img::Keep => current.and_then(|k| media(ctx, &k)),
        }
    };
    let image_block = move |kind: UploadKind,
                            label: &'static str,
                            hint: &'static str,
                            cls: &'static str| {
        view! {
            <div class="gs-image-field">
                <span class="field-label">{label}</span>
                <div class=format!("gs-image-preview {cls}")>
                    {move || match image_url(kind) {
                        Some(u) => view! { <img src=u alt=""/> }.into_any(),
                        None => view! { <span class="faint"><Icon name=IconName::Image/></span> }.into_any(),
                    }}
                </div>
                <p class="field-hint">{hint}</p>
                <div class="row">
                    <FileButton label=t!("admin.upload") accept="image/png,image/jpeg,image/gif,image/webp" small=true variant=Variant::Secondary
                        on_file=Callback::new(move |f: web_sys::File| pick(kind, f))/>
                    <Show when=move || image_url(kind).is_some()>
                        <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| draft.update(|d| {
                            match kind {
                                UploadKind::GuildIcon => d.icon = Img::Clear,
                                UploadKind::GuildBanner => d.banner = Img::Clear,
                                _ => d.splash = Img::Clear,
                            }
                        })>{t!("admin.remove")}</Button>
                    </Show>
                </div>
            </div>
        }
    };

    view! {
        <h1>{t!("gs.overview")}</h1>
        <div class="settings-section">
            <div class="gs-overview-top">
                {image_block(UploadKind::GuildIcon, t!("gs.icon"), "Square, at least 128×128. Animated GIF/WebP allowed.", "icon")}
                <div class="col grow" style="gap:12px">
                    <Input value=name label=t!("gs.name") maxlength=limits::GUILD_NAME_MAX required=true/>
                    <TextArea value=description label=t!("gs.description") maxlength=limits::GUILD_DESCRIPTION_MAX rows=3 hint="Shown on invites and in server discovery."/>
                </div>
            </div>
        </div>
        <div class="settings-section">
            <div class="gs-images">
                {image_block(UploadKind::GuildBanner, t!("gs.banner"), "Shown above the channel list. 16:9, up to 1920 px wide.", "banner")}
                {image_block(UploadKind::GuildSplash, t!("gs.splash"), "Background of invite pages.", "banner")}
            </div>
        </div>
        <div class="settings-section">
            <h3>{t!("gs.vanity")}</h3>
            <p>{t!("gs.vanity.body")}</p>
            <Input value=vanity placeholder="my-community" maxlength=limits::VANITY_MAX/>
            {move || {
                let v = vanity.get();
                (!v.trim().is_empty()).then(|| view! { <p class="field-hint mono">{format!("{}/invite/{}", crate::platform::origin(), v.trim())}</p> })
            }}
        </div>
        <div class="settings-section">
            <h3>{t!("gs.channels")}</h3>
            <div class="gs-grid-2">
                <ChannelSelect guild=guild label=t!("gs.system_channel") filter=is_text_channel none_label=t!("gs.no_system")
                    value=Signal::derive(move || draft.with(|d| d.system))
                    on_change=Callback::new(move |v| draft.update(|d| d.system = v))/>
                <ChannelSelect guild=guild label=t!("gs.rules_channel") filter=is_text_channel
                    value=Signal::derive(move || draft.with(|d| d.rules))
                    on_change=Callback::new(move |v| draft.update(|d| d.rules = v))/>
                <ChannelSelect guild=guild label=t!("gs.afk_channel") filter=is_voice_channel none_label=t!("gs.no_afk")
                    value=Signal::derive(move || draft.with(|d| d.afk))
                    on_change=Callback::new(move |v| draft.update(|d| d.afk = v))/>
                <Select label=t!("gs.afk_timeout")
                    value=Signal::derive(move || draft.with(|d| d.afk_timeout.to_string()))
                    options=AFK_TIMEOUTS.iter().map(|s| (s.to_string(), fmt_duration(*s as u64))).collect()
                    on_change=move |v: String| if let Ok(n) = v.parse() { draft.update(|d| d.afk_timeout = n) }/>
            </div>
        </div>
        <div class="settings-section">
            <h3>{t!("gs.safety")}</h3>
            <div class="option-cards" role="radiogroup" aria-label=t!("gs.verification")>
                {VERIFICATION.iter().map(|(lvl, title, body)| {
                    let lvl = *lvl;
                    let on = move || draft.with(|d| d.verification == lvl);
                    view! {
                        <button type="button" class="option-card" role="radio"
                            aria-checked=move || if on() { "true" } else { "false" }
                            on:click=move |_| draft.update(|d| d.verification = lvl)>
                            <span class="t">{*title}</span><span class="d">{*body}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
            <SwitchRow title=t!("gs.discoverable") description=t!("gs.discoverable.body")
                checked=Signal::derive(move || draft.with(|d| d.discoverable))
                on_toggle=move |v| draft.update(|d| d.discoverable = v)/>
        </div>
        <GuildThemeEditor draft_theme=Signal::derive(move || draft.with(|d| d.theme.clone()))
            on_change=Callback::new(move |t: Option<Theme>| draft.update(|d| d.theme = t))/>
        {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
        <SaveBar dirty=dirty busy=busy on_reset=Callback::new(reset) on_save=Callback::new(save)/>
    }
    .into_any()
}

fn preview_vars(t: &Theme) -> String {
    t.to_css_vars()
}

/// Guild accent theme: pick a built-in base, recolour, fine-tune tokens,
/// import / export, with a scoped live preview.
#[component]
fn GuildThemeEditor(
    #[prop(into)] draft_theme: Signal<Option<Theme>>,
    #[prop(into)] on_change: Callback<Option<Theme>>,
) -> impl IntoView {
    let ctx = use_app();
    let advanced = RwSignal::new(false);
    let set = move |f: &dyn Fn(&mut Theme)| {
        let mut t = draft_theme
            .get_untracked()
            .unwrap_or_else(builtin::default_theme);
        f(&mut t);
        on_change.run(Some(t));
    };
    let on_import = move |f: web_sys::File| {
        leptos::task::spawn_local(async move {
            let Some(text) = crate::platform::read_file_text(&f).await else {
                return;
            };
            match theme::import(&text) {
                Ok(t) => on_change.run(Some(t)),
                Err(errs) => ctx
                    .toaster
                    .error(t!("admin.theme_invalid"), errs.join("; ")),
            }
        });
    };
    view! {
        <div class="settings-section">
            <h3>{t!("gs.theme")}</h3>
            <p>{t!("gs.theme.body")}</p>
            <div class="theme-grid gs-theme-grid" role="radiogroup" aria-label=t!("gs.theme")>
                <button class="theme-card" role="radio"
                    aria-checked=move || if draft_theme.with(|t| t.is_none()) { "true" } else { "false" }
                    aria-pressed=move || if draft_theme.with(|t| t.is_none()) { "true" } else { "false" }
                    on:click=move |_| on_change.run(None)>
                    <div class="gs-theme-none"><Icon name=IconName::X/></div>
                    <span class="tc-name">{t!("gs.theme.none")}</span>
                </button>
                {builtin::BUILTIN.iter().map(|b| {
                    let th = b.theme();
                    let sel_tokens = StoredValue::new(th.tokens.clone());
                    let selected = move || draft_theme.with(|t| t.as_ref().is_some_and(|t| sel_tokens.with_value(|s| t.tokens == *s)));
                    let style = preview_vars(&th);
                    view! {
                        <button class="theme-card" role="radio" title=b.description
                            aria-checked=move || if selected() { "true" } else { "false" }
                            aria-pressed=move || if selected() { "true" } else { "false" }
                            on:click=move |_| on_change.run(Some(th.clone()))>
                            <div class="gs-theme-swatch" style=style>
                                <i class="s1"></i><i class="s2"></i><i class="s3"></i><b></b>
                            </div>
                            <span class="tc-name">{b.name}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
            <Show when=move || draft_theme.with(|t| t.is_some())>
                <div class="gs-theme-editor">
                    <div class="col" style="gap:12px">
                        <div class="field">
                            <span class="field-label">{t!("appearance.accent")}</span>
                            <ColorPicker
                                value=Signal::derive(move || draft_theme.with(|t| t.as_ref().and_then(|t| t.tokens.get("accent").cloned()).unwrap_or_default()))
                                presets=theme::ACCENT_PRESETS
                                label=t!("appearance.accent")
                                on_change=move |hex: String| {
                                    if let Some(t) = draft_theme.get_untracked().and_then(|t| theme::with_accent(&t, &hex)) {
                                        on_change.run(Some(t));
                                    }
                                }
                            />
                        </div>
                        <div class="row" style="flex-wrap:wrap">
                            <Tabs
                                tabs=vec![TabItem::new("dark", "Dark"), TabItem::new("light", "Light")]
                                selected=Signal::derive(move || if draft_theme.with(|t| t.as_ref().is_some_and(|t| t.base == ThemeBase::Light)) { "light" } else { "dark" })
                                on_select=move |id: &'static str| set(&|t: &mut Theme| t.base = if id == "light" { ThemeBase::Light } else { ThemeBase::Dark })
                            />
                            <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Sliders on_click=move |_| advanced.update(|v| *v = !*v)>
                                {move || if advanced.get() { t!("admin.hide_tokens") } else { t!("admin.edit_tokens") }}
                            </Button>
                            <FileButton label=t!("appearance.import") accept=".mtheme,application/json" small=true variant=Variant::Secondary on_file=Callback::new(on_import)/>
                            <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Download on_click=move |_| {
                                if let Some(t) = draft_theme.get_untracked() {
                                    crate::platform::download_text(&theme::export_filename(&t), &theme::export(&t), "application/json");
                                }
                            }>{t!("appearance.export")}</Button>
                        </div>
                        <Show when=move || advanced.get()>
                            <div class="gs-token-list">
                                {theme::GROUPS.iter().map(|(group, tokens)| view! {
                                    <div class="token-group">
                                        <h4>{*group}</h4>
                                        {tokens.iter().filter(|t| token_kind(t) == Some(TokenKind::Color)).map(|tok| {
                                            let tok: &'static str = tok;
                                            view! {
                                                <div class="token-row">
                                                    <div><div class="token-name">{theme::token_label(tok)}</div><div class="token-key">{format!("--{tok}")}</div></div>
                                                    <div class="token-control">
                                                        <ColorPicker compact=true label=tok
                                                            value=Signal::derive(move || draft_theme.with(|t| t.as_ref().and_then(|t| t.tokens.get(tok).cloned()).unwrap_or_default()))
                                                            on_change=move |v: String| {
                                                                if miackalvin_proto::theme::validate_token(tok, &v).is_ok() {
                                                                    set(&|t: &mut Theme| { t.tokens.insert(tok.to_string(), v.clone()); });
                                                                }
                                                            }/>
                                                    </div>
                                                    <span></span>
                                                </div>
                                            }
                                        }).collect_view()}
                                    </div>
                                }).collect_view()}
                            </div>
                        </Show>
                    </div>
                    <div class="gs-theme-live" style=move || draft_theme.with(|t| t.as_ref().map(preview_vars).unwrap_or_default())>
                        <div class="gs-live-side">
                            <div class="gs-live-ch"><Icon name=IconName::Hash class="icon-xs"/>"general"</div>
                            <div class="gs-live-ch on"><Icon name=IconName::Hash class="icon-xs"/>"announcements"</div>
                            <div class="gs-live-ch"><Icon name=IconName::Volume class="icon-xs"/>"Lounge"</div>
                        </div>
                        <div class="gs-live-chat">
                            <div class="gs-live-msg"><b style="color:var(--accent)">"Robin"</b><span>"Welcome to the server! 🎉"</span></div>
                            <div class="gs-live-msg"><b>"Kai"</b><span>"Ping " <span class="mention">"@you"</span> " — check the " <a href="#" on:click=|ev| ev.prevent_default()>"rules"</a></span></div>
                            <div class="gs-live-input">"Message #general"</div>
                            <span class="gs-live-btn">"Join voice"</span>
                        </div>
                    </div>
                </div>
            </Show>
        </div>
    }
}
