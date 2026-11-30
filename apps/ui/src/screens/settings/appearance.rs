//! Appearance: theme gallery with live previews, full token editor,
//! `.mtheme` import/export, accent quick-pick, font scale, density,
//! reduced motion and saturation. Persisted to `UserSettings` (debounced)
//! and cached locally for instant boot.

use crate::app::persist_appearance;
use crate::components::*;
use crate::state::{AppCtx, use_app};
use crate::t;
use crate::theme::{self, Appearance, builtin};
use leptos::prelude::*;
use miackalvin_proto::theme::{SAFE_FONTS, Theme, TokenKind, token_kind};

fn update(ctx: AppCtx, f: impl FnOnce(&mut Appearance)) {
    ctx.appearance.update(f);
    persist_appearance(ctx);
}

/// Edit one token, turning the active theme into a custom one.
fn set_token(ctx: AppCtx, name: &'static str, value: String) {
    if miackalvin_proto::theme::validate_token(name, &value).is_err() {
        return;
    }
    update(ctx, |a| {
        if let Some(id) = a.theme_id.take()
            && let Some(b) = builtin::by_id(&id)
        {
            a.theme.name = format!("{} (custom)", b.name);
            a.theme.author = String::new();
        }
        a.theme.tokens.insert(name.to_string(), value);
    });
}

fn preview_style(t: &Theme) -> String {
    let g = |k: &str| t.tokens.get(k).cloned().unwrap_or_default();
    format!(
        "--p-chat:{};--p-rail:{};--p-side:{};--p-accent:{};--p-accent-grad:{};--p-text:{};--p-muted:{};--p-input:{};--p-radius:{};--p-font:{}",
        g("bg-chat"),
        g("bg-rail"),
        g("bg-sidebar"),
        g("accent"),
        g("accent-gradient"),
        g("text-normal"),
        g("text-muted"),
        g("bg-input"),
        g("radius-avatar"),
        g("font-body"),
    )
}

#[component]
fn ThemePreview(theme: Theme, #[prop(optional)] selected: bool) -> impl IntoView {
    view! {
        <div class="theme-preview" style=preview_style(&theme) aria-hidden="true">
            <div class="p-rail"><i></i><i></i><i></i></div>
            <div class="p-side"><i style="width:80%"></i><i style="width:60%"></i><i style="width:70%"></i><i style="width:50%"></i></div>
            <div class="p-chat">
                <div class="p-msg"><b></b><span style="width:70%"></span></div>
                <div class="p-msg"><b></b><span style="width:45%"></span></div>
                <div class="p-msg"><b></b><span style="width:60%"></span></div>
                <div class="p-input"></div>
            </div>
            {selected.then(|| view! { <span class="p-check"><Icon name=IconName::Check class="icon-xs"/></span> })}
        </div>
    }
}

#[component]
pub fn AppearanceSettings() -> impl IntoView {
    let ctx = use_app();
    let a = ctx.appearance;
    let editor_open = RwSignal::new(false);
    view! {
        <h1>{t!("settings.appearance")}</h1>
        <div class="settings-section">
            <h3>{t!("appearance.preview")}</h3>
            <LivePreview/>
        </div>
        <div class="settings-section">
            <h3>{t!("appearance.theme")}</h3>
            <p>{t!("appearance.theme.body")}</p>
            <div class="theme-grid" role="radiogroup" aria-label=t!("appearance.theme")>
                {builtin::BUILTIN.iter().map(|b| {
                    let id = b.id;
                    let th = b.theme();
                    let selected = move || a.with(|a| a.theme_id.as_deref() == Some(id));
                    view! {
                        <button
                            class="theme-card"
                            role="radio"
                            aria-checked=move || if selected() { "true" } else { "false" }
                            aria-pressed=move || if selected() { "true" } else { "false" }
                            title=b.description
                            on:click=move |_| {
                                update(ctx, |ap| {
                                    ap.theme = th.clone();
                                    ap.theme_id = Some(id.to_string());
                                });
                            }
                        >
                            {move || view! { <ThemePreview theme=b.theme() selected=selected()/> }}
                            <span class="tc-name">{b.name}</span>
                        </button>
                    }
                }).collect_view()}
                {move || a.with(|ap| ap.theme_id.is_none()).then(|| {
                    let th = a.with(|ap| ap.theme.clone());
                    view! {
                        <button class="theme-card" role="radio" aria-checked="true" aria-pressed="true" on:click=move |_| editor_open.set(true)>
                            <ThemePreview theme=th.clone() selected=true/>
                            <span class="tc-name">{th.name.clone()}</span>
                        </button>
                    }
                })}
            </div>
            <ThemeToolbar editor_open=editor_open/>
        </div>
        <div class="settings-section">
            <h3>{t!("appearance.accent")}</h3>
            <ColorPicker
                value=Signal::derive(move || a.with(|ap| ap.theme.tokens.get("accent").cloned().unwrap_or_default()))
                presets=theme::ACCENT_PRESETS
                label=t!("appearance.accent")
                on_change=move |hex: String| {
                    let t = a.with_untracked(|ap| theme::with_accent(&ap.theme, &hex));
                    if let Some(t) = t {
                        update(ctx, |ap| {
                            if let Some(id) = ap.theme_id.take()
                                && let Some(b) = builtin::by_id(&id)
                            {
                                ap.theme.name = format!("{} (custom)", b.name);
                            }
                            ap.theme.tokens = t.tokens;
                        });
                    }
                }
            />
        </div>
        <Show when=move || editor_open.get()>
            <ThemeEditor/>
        </Show>
        <div class="settings-section">
            <h3>{t!("appearance.density")}</h3>
            <div class="density-options" role="radiogroup">
                {[(false, t!("appearance.cozy"), t!("appearance.cozy.body")), (true, t!("appearance.compact"), t!("appearance.compact.body"))]
                    .into_iter()
                    .map(|(compact, title, body)| view! {
                        <button
                            class="density-option"
                            role="radio"
                            aria-checked=move || if a.with(|ap| ap.compact == compact) { "true" } else { "false" }
                            aria-pressed=move || if a.with(|ap| ap.compact == compact) { "true" } else { "false" }
                            on:click=move |_| update(ctx, |ap| ap.compact = compact)
                        >
                            <div class="t">{title}</div>
                            <div class="d">{body}</div>
                        </button>
                    })
                    .collect_view()}
            </div>
        </div>
        <div class="settings-section">
            <h3>{t!("appearance.font_scale")}</h3>
            <Slider
                value=Signal::derive(move || a.with(|ap| ap.font_scale))
                min=theme::FONT_SCALE_MIN
                max=theme::FONT_SCALE_MAX
                step=0.05
                label=t!("appearance.font_scale")
                format=|v| format!("{}px", (15.0 * v).round())
                on_input=move |v: f32| update(ctx, |ap| ap.font_scale = v)
            />
            <h3 style="margin-top:12px">{t!("appearance.saturation")}</h3>
            <Slider
                value=Signal::derive(move || a.with(|ap| ap.saturation))
                min=0.0
                max=1.5
                step=0.05
                label=t!("appearance.saturation")
                format=|v| format!("{}%", (v * 100.0).round())
                on_input=move |v: f32| update(ctx, |ap| ap.saturation = v)
            />
            <SwitchRow
                title=t!("appearance.reduced_motion")
                description=t!("appearance.reduced_motion.body")
                checked=Signal::derive(move || a.with(|ap| ap.reduced_motion))
                on_toggle=move |v| update(ctx, |ap| ap.reduced_motion = v)
            />
        </div>
    }
}

#[component]
fn ThemeToolbar(editor_open: RwSignal<bool>) -> impl IntoView {
    let ctx = use_app();
    let file_input = NodeRef::<leptos::html::Input>::new();
    let on_file = move |ev: web_sys::Event| {
        let input: web_sys::HtmlInputElement = event_target(&ev);
        let Some(file) = input.files().and_then(|l| l.get(0)) else {
            return;
        };
        input.set_value("");
        leptos::task::spawn_local(async move {
            let Some(text) = crate::platform::read_file_text(&file).await else {
                ctx.toaster.error(
                    t!("appearance.import_failed", error = "unreadable file"),
                    "",
                );
                return;
            };
            match theme::import(&text) {
                Ok(t) => {
                    let name = t.name.clone();
                    let id = builtin::identify(&t).map(str::to_string);
                    update(ctx, |ap| {
                        ap.theme = t;
                        ap.theme_id = id;
                    });
                    ctx.toaster.success(t!("appearance.imported", name = name));
                }
                Err(errs) => ctx.toaster.error(
                    t!(
                        "appearance.import_failed",
                        error = errs.first().cloned().unwrap_or_default()
                    ),
                    errs.iter()
                        .skip(1)
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("; "),
                ),
            }
        });
    };
    view! {
        <div class="editor-toolbar">
            <Button variant=Variant::Secondary icon=IconName::Sliders on_click=move |_| editor_open.update(|v| *v = !*v)>
                {move || if editor_open.get() { "Hide editor" } else { t!("appearance.edit_theme") }}
            </Button>
            <Button variant=Variant::Secondary icon=IconName::Upload on_click=move |_| { if let Some(i) = file_input.get_untracked() { i.click(); } }>{t!("appearance.import")}</Button>
            <Button variant=Variant::Secondary icon=IconName::Download on_click=move |_| {
                let th = ctx.appearance.get_untracked().theme;
                crate::platform::download_text(&theme::export_filename(&th), &theme::export(&th), "application/json");
            }>{t!("appearance.export")}</Button>
            <input type="file" accept=".mtheme,application/json" style="display:none" node_ref=file_input on:change=on_file/>
        </div>
    }
}

#[component]
fn ThemeEditor() -> impl IntoView {
    let ctx = use_app();
    let a = ctx.appearance;
    let name = RwSignal::new(a.with_untracked(|ap| ap.theme.name.clone()));
    let author = RwSignal::new(a.with_untracked(|ap| ap.theme.author.clone()));
    Effect::new(move |_| {
        let n = name.get();
        let au = author.get();
        let changed = a.with_untracked(|ap| ap.theme.name != n || ap.theme.author != au);
        if changed && !n.trim().is_empty() && n.chars().count() <= 64 && au.chars().count() <= 64 {
            update(ctx, |ap| {
                ap.theme.name = n;
                ap.theme.author = au;
                ap.theme_id = None;
            });
        }
    });
    let reset = move |_| {
        let base = a.with_untracked(|ap| ap.theme.base);
        let b = match base {
            miackalvin_proto::theme::ThemeBase::Dark => builtin::by_id("midnight"),
            miackalvin_proto::theme::ThemeBase::Light => builtin::by_id("daylight"),
        };
        if let Some(b) = b {
            name.set(b.name.to_string());
            update(ctx, |ap| {
                ap.theme = b.theme();
                ap.theme_id = Some(b.id.to_string());
            });
        }
    };
    view! {
        <div class="settings-section">
            <div class="row"><h3 class="grow">{t!("appearance.editor")}</h3><Button variant=Variant::Ghost icon=IconName::Refresh on_click=reset>{t!("settings.reset")}</Button></div>
            <p>{t!("appearance.editor.body")}</p>
            <div class="card col" style="gap:4px">
                <div class="row" style="gap:12px;align-items:flex-start">
                    <Input value=name label=t!("appearance.theme_name") maxlength=64usize class="grow"/>
                    <Input value=author label=t!("appearance.theme_author") maxlength=64usize class="grow"/>
                </div>
                <div class="field">
                    <span class="field-label">"Base"</span>
                    <Tabs
                        tabs=vec![TabItem::new("dark", "Dark"), TabItem::new("light", "Light")]
                        selected=Signal::derive(move || if a.with(|ap| ap.theme.base == miackalvin_proto::theme::ThemeBase::Light) { "light" } else { "dark" })
                        on_select=move |id: &'static str| update(ctx, |ap| {
                            ap.theme.base = if id == "light" { miackalvin_proto::theme::ThemeBase::Light } else { miackalvin_proto::theme::ThemeBase::Dark };
                            ap.theme_id = None;
                        })
                    />
                </div>
                {theme::GROUPS.iter().map(|(group, tokens)| view! {
                    <div class="token-group">
                        <h4>{*group}</h4>
                        {tokens.iter().map(|tok| view! { <TokenRow name=tok/> }).collect_view()}
                    </div>
                }).collect_view()}
            </div>
        </div>
    }
}

#[component]
fn TokenRow(name: &'static str) -> impl IntoView {
    let ctx = use_app();
    let value = Signal::derive(move || {
        ctx.appearance
            .with(|ap| ap.theme.tokens.get(name).cloned().unwrap_or_default())
    });
    let kind = token_kind(name).unwrap_or(TokenKind::Color);
    let control = match kind {
        TokenKind::Color => view! {
            <ColorPicker value=value compact=true label=name on_change=move |v: String| set_token(ctx, name, v)/>
        }
        .into_any(),
        TokenKind::Gradient => view! { <GradientControl name=name value=value/> }.into_any(),
        TokenKind::Font => {
            let opts: Vec<(String, String)> = SAFE_FONTS.iter().map(|f| (f.to_string(), f.to_string())).collect();
            view! { <Select value=value options=opts on_change=move |v: String| set_token(ctx, name, v)/> }.into_any()
        }
        TokenKind::Length | TokenKind::Number | TokenKind::Duration => {
            let (min, max, step, unit) = theme::numeric_range(name).unwrap_or((0.0, 10.0, 1.0, ""));
            let num = Signal::derive(move || theme::numeric_value(&value.get()).unwrap_or(min));
            view! {
                <Slider
                    value=num
                    min=min
                    max=max
                    step=step
                    label=name
                    on_input=move |v: f32| {
                        let s = if unit.is_empty() { format!("{v:.2}") } else { format!("{}{unit}", v.round()) };
                        set_token(ctx, name, s);
                    }
                />
            }
            .into_any()
        }
    };
    view! {
        <div class="token-row">
            <div>
                <div class="token-name">{theme::token_label(name)}</div>
                <div class="token-key">{format!("--{name}")}</div>
            </div>
            <div class="token-control">{control}</div>
            <span></span>
        </div>
    }
}

#[component]
fn GradientControl(name: &'static str, value: Signal<String>) -> impl IntoView {
    let ctx = use_app();
    let parsed = move || {
        theme::parse_gradient(&value.get())
            .unwrap_or((135.0, vec!["#000000".into(), "#ffffff".into()]))
    };
    let set = move |angle: f32, colors: Vec<String>| {
        set_token(ctx, name, theme::format_gradient(angle, &colors))
    };
    view! {
        <span class="gradient-preview" style=move || format!("background:{}", value.get())></span>
        <div class="col grow" style="gap:6px">
            <Slider
                value=Signal::derive(move || parsed().0)
                min=0.0
                max=360.0
                step=5.0
                label="Angle"
                format=|v| format!("{v}°")
                on_input=move |v: f32| { let (_, c) = parsed(); set(v, c); }
            />
            <div class="row" style="flex-wrap:wrap">
                {move || {
                    let (_, colors) = parsed();
                    colors.iter().enumerate().map(|(i, c)| {
                        let c = c.clone();
                        view! {
                            <ColorPicker
                                value=c
                                compact=true
                                label="Stop"
                                on_change=move |v: String| {
                                    let (angle, mut cs) = parsed();
                                    if let Some(slot) = cs.get_mut(i) { *slot = v; }
                                    set(angle, cs);
                                }
                            />
                        }
                    }).collect_view()
                }}
            </div>
        </div>
    }
}

/// A miniature chat rendered with the live theme.
#[component]
fn LivePreview() -> impl IntoView {
    view! {
        <div class="live-preview" aria-hidden="true">
            <div class="message head" style="content-visibility:visible">
                <div class="message-gutter"><Avatar name="Robin" hue=262u16 size=40/></div>
                <div class="message-body">
                    <div class="message-header"><span class="message-author" style="color:var(--accent)">"Robin"</span><span class="message-time">"Today at 09:41"</span></div>
                    <div class="message-content">"Look at this theme — every colour is a token ✨"</div>
                </div>
            </div>
            <div class="message head mentioned" style="content-visibility:visible">
                <div class="message-gutter"><Avatar name="Kai" hue=170u16 size=40/></div>
                <div class="message-body">
                    <div class="message-header"><span class="message-author">"Kai"</span><span class="bot-tag">"BOT"</span><span class="message-time">"Today at 09:42"</span></div>
                    <div class="message-content">"Hey " <span class="mention">"@you"</span> ", check " <a href="#">"the docs"</a> " and " <code style="background:var(--code-bg);padding:1px 5px;border-radius:4px">"cargo run"</code></div>
                    <div class="reactions"><span class="reaction me"><span class="emoji">"🎉"</span>"4"</span><span class="reaction"><span class="emoji">"🦀"</span>"2"</span></div>
                </div>
            </div>
        </div>
    }
}
