//! Profile editor with live preview: avatar/banner upload, banner & theme
//! colours, bio, pronouns, display-name style, profile effect and avatar
//! decoration pickers (from `GET /cosmetics`).

use crate::components::*;
use crate::effects::ProfileEffectLayer;
use crate::screens::modals::profile::{CardData, ProfileCard, use_catalog};
use crate::screens::shell::media;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_client_core::{UploadData, UploadFile};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::{Patch, UpdateProfileRequest, UploadKind};
use miackalvin_proto::{DecorationId, EffectId, limits};

#[derive(Clone, Debug, PartialEq)]
struct Draft {
    display_name: String,
    pronouns: String,
    bio: String,
    accent: Option<ColorStyle>,
    theme_colors: Option<ColorStyle>,
    name_style: NameStyle,
    effect: Option<EffectId>,
    decoration: Option<DecorationId>,
    /// (upload id, storage key)
    avatar_upload: Option<(String, String)>,
    banner_upload: Option<(String, String)>,
}

fn draft_from(me: &CurrentUser) -> Draft {
    let p = &me.profile;
    Draft {
        display_name: p.user.display_name.clone().unwrap_or_default(),
        pronouns: p.pronouns.clone().unwrap_or_default(),
        bio: p.bio.clone(),
        accent: p.accent_color,
        theme_colors: p.theme_colors,
        name_style: p.user.name_style.clone(),
        effect: p.profile_effect,
        decoration: p.user.avatar_decoration,
        avatar_upload: None,
        banner_upload: None,
    }
}

const NAME_EFFECTS: &[(NameEffect, &str)] = &[
    (NameEffect::None, "None"),
    (NameEffect::Shimmer, "Shimmer"),
    (NameEffect::Glow, "Glow"),
    (NameEffect::Rainbow, "Rainbow"),
    (NameEffect::Pulse, "Pulse"),
];

const NAME_FONTS: &[(&str, &str)] = &[
    ("default", "Default"),
    ("rounded", "Rounded"),
    ("serif", "Serif"),
    ("mono", "Mono"),
    ("display", "Display"),
    ("handwritten", "Handwritten"),
    ("pixel", "Pixel"),
];

fn hex(c: Option<Color>) -> String {
    c.map(|c| c.to_css()).unwrap_or_else(|| "#7565ff".into())
}

fn parse(c: &str) -> Option<Color> {
    let rgba = crate::theme::color::Rgba::parse(c)?;
    Color::parse_css(&rgba.to_hex6())
}

#[component]
pub fn ProfileSettings() -> impl IntoView {
    let ctx = use_app();
    let me = ctx.peek(|s| s.me().cloned());
    let Some(me) = me else {
        return view! { <Spinner/> }.into_any();
    };
    let original = StoredValue::new(draft_from(&me));
    let draft = RwSignal::new(draft_from(&me));
    let busy = RwSignal::new(false);
    let catalog = use_catalog();
    let dirty = move || draft.with(|d| *d != original.get_value());

    let display = RwSignal::new(draft.with_untracked(|d| d.display_name.clone()));
    let pronouns = RwSignal::new(draft.with_untracked(|d| d.pronouns.clone()));
    let bio = RwSignal::new(draft.with_untracked(|d| d.bio.clone()));
    Effect::new(move |_| {
        let (a, b, c) = (display.get(), pronouns.get(), bio.get());
        draft.update(|d| {
            d.display_name = a;
            d.pronouns = b;
            d.bio = c;
        });
    });

    // Live preview data.
    let preview = Signal::derive(move || {
        let me = ctx.store(Slices::ME, |s| s.me().cloned());
        let d = draft.get();
        let mut user = me
            .as_ref()
            .map(|m| m.profile.user.clone())
            .unwrap_or_else(|| User {
                id: miackalvin_proto::UserId::NIL,
                username: "you".into(),
                display_name: None,
                avatar: None,
                flags: Default::default(),
                avatar_decoration: None,
                name_style: Default::default(),
            });
        user.display_name = (!d.display_name.trim().is_empty()).then(|| d.display_name.clone());
        user.name_style = d.name_style.clone();
        user.avatar_decoration = d.decoration;
        if let Some((_, key)) = &d.avatar_upload {
            user.avatar = Some(Asset {
                key: key.clone(),
                animated: false,
            });
        }
        let mut profile = me.map(|m| m.profile);
        if let Some(p) = profile.as_mut() {
            if let Some((_, key)) = &d.banner_upload {
                p.banner = Some(Asset {
                    key: key.clone(),
                    animated: false,
                });
            }
            p.user = user.clone();
            p.bio = d.bio.clone();
            p.pronouns = (!d.pronouns.is_empty()).then(|| d.pronouns.clone());
            p.accent_color = d.accent;
            p.theme_colors = d.theme_colors;
            p.profile_effect = d.effect;
        }
        CardData {
            user,
            profile,
            guild: None,
        }
    });

    let upload = move |kind: UploadKind, ev: web_sys::Event| {
        let input: web_sys::HtmlInputElement = event_target(&ev);
        let Some(file) = input.files().and_then(|l| l.get(0)) else {
            return;
        };
        input.set_value("");
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            #[cfg(target_arch = "wasm32")]
            let data = UploadData::Blob(file.clone().into());
            #[cfg(not(target_arch = "wasm32"))]
            let data = UploadData::Bytes(vec![]);
            match c
                .http()
                .upload(
                    kind,
                    UploadFile {
                        filename: file.name(),
                        content_type: file.type_(),
                        data,
                    },
                )
                .await
            {
                Ok(u) => {
                    draft.update(|d| {
                        let v = Some((u.upload_id.to_string(), u.key.clone()));
                        if kind == UploadKind::Avatar {
                            d.avatar_upload = v
                        } else {
                            d.banner_upload = v
                        }
                    });
                }
                Err(e) => ctx.toaster.error("Upload failed", e.user_message()),
            }
        });
    };

    let save = move |_| {
        let d = draft.get_untracked();
        let o = original.get_value();
        let text_patch = |new: &str, old: &str| {
            if new == old {
                Patch::Keep
            } else if new.trim().is_empty() {
                Patch::Clear
            } else {
                Patch::Set(new.trim().to_string())
            }
        };
        let opt_patch = |new: Option<ColorStyle>, old: Option<ColorStyle>| match (new, old) {
            (a, b) if a == b => Patch::Keep,
            (None, _) => Patch::Clear,
            (Some(v), _) => Patch::Set(v),
        };
        let req = UpdateProfileRequest {
            display_name: text_patch(&d.display_name, &o.display_name),
            pronouns: text_patch(&d.pronouns, &o.pronouns),
            bio: if d.bio == o.bio {
                Patch::Keep
            } else if d.bio.is_empty() {
                Patch::Clear
            } else {
                Patch::Set(d.bio.clone())
            },
            accent_color: opt_patch(d.accent, o.accent),
            theme_colors: opt_patch(d.theme_colors, o.theme_colors),
            avatar: d
                .avatar_upload
                .clone()
                .map(|(id, _)| Patch::Set(id))
                .unwrap_or(Patch::Keep),
            banner: d
                .banner_upload
                .clone()
                .map(|(id, _)| Patch::Set(id))
                .unwrap_or(Patch::Keep),
            profile_effect: if d.effect == o.effect {
                Patch::Keep
            } else {
                d.effect.map(Patch::Set).unwrap_or(Patch::Clear)
            },
            avatar_decoration: if d.decoration == o.decoration {
                Patch::Keep
            } else {
                d.decoration.map(Patch::Set).unwrap_or(Patch::Clear)
            },
            name_style: (d.name_style != o.name_style).then(|| d.name_style.clone()),
            email: None,
        };
        let Some(c) = ctx.client() else { return };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match c.http().update_me(&req).await {
                Ok(me) => {
                    c.store()
                        .apply(&miackalvin_proto::gateway::Event::CurrentUserUpdate(
                            Box::new(me.clone()),
                        ));
                    let nd = draft_from(&me);
                    original.set_value(nd.clone());
                    draft.set(nd);
                    ctx.toaster.success(t!("profile.saved"));
                }
                Err(e) => ctx.toaster.error("Couldn't save profile", e.user_message()),
            }
            busy.set(false);
        });
    };

    let reset = move |_| {
        let o = original.get_value();
        display.set(o.display_name.clone());
        pronouns.set(o.pronouns.clone());
        bio.set(o.bio.clone());
        draft.set(o);
    };

    // Bits of the preview reused by the picker tiles.
    let my_name = Signal::derive(move || {
        preview.with(|p| {
            p.user
                .display_name
                .clone()
                .unwrap_or_else(|| p.user.username.clone())
        })
    });
    let my_avatar = Signal::derive(move || {
        preview.with(|p| p.user.avatar.as_ref().and_then(|a| media(&a.key)))
    });
    let my_hue =
        Signal::derive(move || preview.with(|p| crate::logic::format::hue_of(&p.user.id.0)));
    let banner_bg = Signal::derive(move || {
        draft.with(|d| {
            d.accent
                .map(|c| crate::logic::format::color_style_bg(&c))
                .unwrap_or_else(|| "var(--bg-active)".into())
        })
    });
    let name_sample = move |effect: NameEffect, font: Option<String>| {
        let style = draft.with(|d| NameStyle {
            color: d.name_style.color,
            effect,
            font,
        });
        crate::logic::format::name_style(&style, None)
    };

    view! {
        <h1>{t!("settings.profile")}</h1>
        <div class="profile-editor">
            <div class="pe-form">
                <section class="pe-section">
                    <h3 class="pe-title">"Identity"</h3>
                    <div class="pe-grid2">
                        <Input value=display label=t!("profile.display_name") maxlength=limits::DISPLAY_NAME_MAX/>
                        <Input value=pronouns label=t!("profile.pronouns") maxlength=limits::PRONOUNS_MAX placeholder="they/them"/>
                    </div>
                    <div class="pe-media">
                        <label class="pe-media-btn">
                            <span class="pe-media-art round">
                                <Avatar name=my_name src=my_avatar hue=my_hue size=48/>
                            </span>
                            <span class="pe-media-text">
                                <strong>{t!("profile.avatar")}</strong>
                                <span class="muted">"PNG, JPG, GIF or WebP"</span>
                            </span>
                            <span class="btn btn-secondary btn-sm">{t!("profile.change")}</span>
                            <input type="file" accept="image/*" hidden on:change=move |ev| upload(UploadKind::Avatar, ev)/>
                        </label>
                        <label class="pe-media-btn">
                            <span class="pe-media-art banner" style=move || {
                                let img = preview.with(|p| p.profile.as_ref().and_then(|p| p.banner.as_ref()).and_then(|b| media(&b.key)));
                                match img {
                                    Some(u) => format!("background:center/cover url(\"{u}\")"),
                                    None => format!("background:{}", banner_bg.get()),
                                }
                            }></span>
                            <span class="pe-media-text">
                                <strong>{t!("profile.banner")}</strong>
                                <span class="muted">"Wide images work best"</span>
                            </span>
                            <span class="btn btn-secondary btn-sm">{t!("profile.change")}</span>
                            <input type="file" accept="image/*" hidden on:change=move |ev| upload(UploadKind::Banner, ev)/>
                        </label>
                    </div>
                </section>

                <section class="pe-section">
                    <h3 class="pe-title">"Colours"</h3>
                    <div class="field">
                        <span class="field-label">{t!("profile.accent")}</span>
                        <ColorPicker
                            value=Signal::derive(move || hex(draft.with(|d| d.accent.map(|c| c.primary))))
                            presets=crate::theme::ACCENT_PRESETS
                            label=t!("profile.accent")
                            on_change=move |v: String| draft.update(|d| d.accent = parse(&v).map(|c| ColorStyle { primary: c, secondary: None }))
                        />
                    </div>
                    <div class="field">
                        <div class="pe-label-row">
                            <span class="field-label">{t!("profile.theme_colors")}</span>
                            <Show when=move || draft.with(|d| d.theme_colors.is_some())>
                                <button type="button" class="btn-link pe-clear" on:click=move |_| draft.update(|d| d.theme_colors = None)>{t!("profile.remove")}</button>
                            </Show>
                        </div>
                        <div class="pe-pair">
                            <ColorPicker
                                value=Signal::derive(move || hex(draft.with(|d| d.theme_colors.map(|c| c.primary))))
                                compact=true
                                label="Primary"
                                on_change=move |v: String| draft.update(|d| {
                                    let sec = d.theme_colors.and_then(|c| c.secondary);
                                    d.theme_colors = parse(&v).map(|c| ColorStyle { primary: c, secondary: sec });
                                })
                            />
                            <ColorPicker
                                value=Signal::derive(move || hex(draft.with(|d| d.theme_colors.and_then(|c| c.secondary))))
                                compact=true
                                label="Secondary"
                                on_change=move |v: String| draft.update(|d| {
                                    let prim = d.theme_colors.map(|c| c.primary).or_else(|| parse("#1b2130"));
                                    if let Some(p) = prim { d.theme_colors = Some(ColorStyle { primary: p, secondary: parse(&v) }); }
                                })
                            />
                        </div>
                    </div>
                </section>

                <section class="pe-section">
                    <h3 class="pe-title">{t!("profile.bio")}</h3>
                    <TextArea value=bio maxlength=limits::BIO_MAX rows=4 auto_grow=true placeholder="Tell people a little about yourself. Markdown works."/>
                </section>

                <section class="pe-section">
                    <h3 class="pe-title">{t!("profile.name_style")}</h3>
                    <div class="field">
                        <div class="pe-label-row">
                            <span class="field-label">"Colour"</span>
                            <Show when=move || draft.with(|d| d.name_style.color.is_some())>
                                <button type="button" class="btn-link pe-clear" on:click=move |_| draft.update(|d| d.name_style.color = None)>{t!("profile.remove")}</button>
                            </Show>
                        </div>
                        <div class="pe-pair">
                            <ColorPicker
                                value=Signal::derive(move || hex(draft.with(|d| d.name_style.color.map(|c| c.primary))))
                                compact=true
                                label="Name colour"
                                on_change=move |v: String| draft.update(|d| {
                                    let sec = d.name_style.color.and_then(|c| c.secondary);
                                    d.name_style.color = parse(&v).map(|c| ColorStyle { primary: c, secondary: sec });
                                })
                            />
                            <ColorPicker
                                value=Signal::derive(move || hex(draft.with(|d| d.name_style.color.and_then(|c| c.secondary))))
                                compact=true
                                label="Gradient end"
                                on_change=move |v: String| draft.update(|d| {
                                    let prim = d.name_style.color.map(|c| c.primary).or_else(|| parse("#7565ff"));
                                    if let Some(p) = prim { d.name_style.color = Some(ColorStyle { primary: p, secondary: parse(&v) }); }
                                })
                            />
                        </div>
                    </div>
                    <div class="field">
                        <span class="field-label">{t!("profile.name_effect")}</span>
                        <div class="pe-chips" role="radiogroup" aria-label=t!("profile.name_effect")>
                            {NAME_EFFECTS.iter().map(|(e, label)| {
                                let e = *e;
                                view! {
                                    <button type="button" class="pe-chip" role="radio"
                                        aria-checked=move || if draft.with(|d| d.name_style.effect == e) { "true" } else { "false" }
                                        on:click=move |_| draft.update(|d| d.name_style.effect = e)>
                                        <span class=move || name_sample(e, draft.with(|d| d.name_style.font.clone())).1
                                            style=move || name_sample(e, draft.with(|d| d.name_style.font.clone())).0>{move || my_name.get()}</span>
                                        <small>{*label}</small>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    </div>
                    <div class="field">
                        <span class="field-label">{t!("profile.name_font")}</span>
                        <div class="pe-chips" role="radiogroup" aria-label=t!("profile.name_font")>
                            {NAME_FONTS.iter().map(|(k, label)| {
                                let key = (*k != "default").then(|| k.to_string());
                                let k2 = key.clone();
                                let k3 = key.clone();
                                let k4 = key.clone();
                                view! {
                                    <button type="button" class="pe-chip" role="radio"
                                        aria-checked=move || if draft.with(|d| d.name_style.font == k2) { "true" } else { "false" }
                                        on:click=move |_| { let k = key.clone(); draft.update(|d| d.name_style.font = k) }>
                                        <span class=move || name_sample(NameEffect::None, k3.clone()).1
                                            style=move || name_sample(NameEffect::None, k4.clone()).0>{move || my_name.get()}</span>
                                        <small>{*label}</small>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    </div>
                </section>

                <section class="pe-section">
                    <h3 class="pe-title">{t!("profile.decoration")}</h3>
                    <div class="cosmetic-grid">
                        <button type="button" class="cosmetic-tile" aria-pressed=move || if draft.with(|d| d.decoration.is_none()) { "true" } else { "false" } on:click=move |_| draft.update(|d| d.decoration = None)>
                            <span class="tile-art"><Avatar name=my_name src=my_avatar hue=my_hue size=56/></span>
                            <span class="cosmetic-name">{t!("profile.none")}</span>
                        </button>
                        {move || catalog.get().map(|c| c.decorations.into_iter().map(|dec| {
                            let id = dec.id;
                            let src = media(&dec.image.key);
                            view! {
                                <button type="button" class="cosmetic-tile" title=dec.name.clone() aria-pressed=move || if draft.with(|d| d.decoration == Some(id)) { "true" } else { "false" } on:click=move |_| draft.update(|d| d.decoration = Some(id))>
                                    <span class="tile-art"><Avatar name=my_name src=my_avatar hue=my_hue size=56 decoration=src.clone()/></span>
                                    <span class="cosmetic-name">{dec.name.clone()}</span>
                                </button>
                            }
                        }).collect_view())}
                    </div>
                </section>

                <section class="pe-section">
                    <h3 class="pe-title">{t!("profile.effect")}</h3>
                    <div class="cosmetic-grid effects">
                        <button type="button" class="cosmetic-tile" aria-pressed=move || if draft.with(|d| d.effect.is_none()) { "true" } else { "false" } on:click=move |_| draft.update(|d| d.effect = None)>
                            <span class="tile-art fx-tile"><span class="fx-tile-banner" style=move || format!("background:{}", banner_bg.get())></span></span>
                            <span class="cosmetic-name">{t!("profile.none")}</span>
                        </button>
                        {move || catalog.get().map(|c| c.effects.into_iter().map(|e| {
                            let id = e.id;
                            view! {
                                <button type="button" class="cosmetic-tile" title=e.description.clone() aria-pressed=move || if draft.with(|d| d.effect == Some(id)) { "true" } else { "false" } on:click=move |_| draft.update(|d| d.effect = Some(id))>
                                    <span class="tile-art fx-tile">
                                        <span class="fx-tile-banner" style=move || format!("background:{}", banner_bg.get())></span>
                                        <ProfileEffectLayer renderer=e.renderer.clone()/>
                                    </span>
                                    <span class="cosmetic-name">{e.name.clone()}</span>
                                </button>
                            }
                        }).collect_view())}
                    </div>
                </section>
            </div>
            <aside class="preview-sticky">
                <h4 class="pe-title">{t!("profile.preview")}</h4>
                <ProfileCard data=preview/>
            </aside>
        </div>
        <Show when=dirty>
            <div class="unsaved-bar" role="region" aria-label=t!("settings.unsaved")>
                <span>{t!("settings.unsaved")}</span>
                <div class="row">
                    <Button variant=Variant::Ghost size=Size::Sm on_click=reset>{t!("settings.reset")}</Button>
                    <Button size=Size::Sm loading=busy on_click=save>{t!("settings.save")}</Button>
                </div>
            </div>
        </Show>
    }
    .into_any()
}
