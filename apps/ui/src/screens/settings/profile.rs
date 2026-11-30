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

    view! {
        <h1>{t!("settings.profile")}</h1>
        <div class="profile-editor">
            <div class="col" style="gap:20px">
                <Input value=display label=t!("profile.display_name") maxlength=limits::DISPLAY_NAME_MAX/>
                <Input value=pronouns label=t!("profile.pronouns") maxlength=limits::PRONOUNS_MAX placeholder="they/them"/>
                <div class="row" style="gap:16px;flex-wrap:wrap">
                    <div class="field">
                        <span class="field-label">{t!("profile.avatar")}</span>
                        <label class="btn btn-secondary btn-sm">{t!("profile.change")}<input type="file" accept="image/*" style="display:none" on:change=move |ev| upload(UploadKind::Avatar, ev)/></label>
                    </div>
                    <div class="field">
                        <span class="field-label">{t!("profile.banner")}</span>
                        <label class="btn btn-secondary btn-sm">{t!("profile.change")}<input type="file" accept="image/*" style="display:none" on:change=move |ev| upload(UploadKind::Banner, ev)/></label>
                    </div>
                </div>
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
                    <span class="field-label">{t!("profile.theme_colors")}</span>
                    <div class="row">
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
                        <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| draft.update(|d| d.theme_colors = None)>{t!("profile.remove")}</Button>
                    </div>
                </div>
                <TextArea value=bio label=t!("profile.bio") maxlength=limits::BIO_MAX rows=4 auto_grow=true/>
                <div class="field">
                    <span class="field-label">{t!("profile.name_style")}</span>
                    <div class="row" style="flex-wrap:wrap">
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
                        <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| draft.update(|d| d.name_style.color = None)>{t!("profile.remove")}</Button>
                    </div>
                </div>
                <div class="row" style="gap:16px;flex-wrap:wrap;align-items:flex-start">
                    <Select
                        label=t!("profile.name_effect")
                        value=Signal::derive(move || draft.with(|d| format!("{:?}", d.name_style.effect)))
                        options=NAME_EFFECTS.iter().map(|(e, l)| (format!("{e:?}"), l.to_string())).collect()
                        on_change=move |v: String| draft.update(|d| {
                            if let Some((e, _)) = NAME_EFFECTS.iter().find(|(e, _)| format!("{e:?}") == v) { d.name_style.effect = *e; }
                        })
                    />
                    <Select
                        label=t!("profile.name_font")
                        value=Signal::derive(move || draft.with(|d| d.name_style.font.clone().unwrap_or_else(|| "default".into())))
                        options=NAME_FONTS.iter().map(|(k, l)| (k.to_string(), l.to_string())).collect()
                        on_change=move |v: String| draft.update(|d| d.name_style.font = (v != "default").then_some(v))
                    />
                </div>
                <div class="field">
                    <span class="field-label">{t!("profile.effect")}</span>
                    <div class="cosmetic-grid">
                        <button class="cosmetic-tile" aria-pressed=move || if draft.with(|d| d.effect.is_none()) { "true" } else { "false" } on:click=move |_| draft.update(|d| d.effect = None)>
                            <span class="tile-art"><Icon name=IconName::X/></span>{t!("profile.none")}
                        </button>
                        {move || catalog.get().map(|c| c.effects.into_iter().map(|e| {
                            let id = e.id;
                            view! {
                                <button class="cosmetic-tile" title=e.description.clone() aria-pressed=move || if draft.with(|d| d.effect == Some(id)) { "true" } else { "false" } on:click=move |_| draft.update(|d| d.effect = Some(id))>
                                    <span class="tile-art"><ProfileEffectLayer renderer=e.renderer.clone()/></span>
                                    <span class="ellipsis" style="max-width:100%">{e.name.clone()}</span>
                                </button>
                            }
                        }).collect_view())}
                    </div>
                </div>
                <div class="field">
                    <span class="field-label">{t!("profile.decoration")}</span>
                    <div class="cosmetic-grid">
                        <button class="cosmetic-tile" aria-pressed=move || if draft.with(|d| d.decoration.is_none()) { "true" } else { "false" } on:click=move |_| draft.update(|d| d.decoration = None)>
                            <span class="tile-art"><Icon name=IconName::X/></span>{t!("profile.none")}
                        </button>
                        {move || catalog.get().map(|c| c.decorations.into_iter().map(|dec| {
                            let id = dec.id;
                            let src = media(&dec.image.key);
                            view! {
                                <button class="cosmetic-tile" aria-pressed=move || if draft.with(|d| d.decoration == Some(id)) { "true" } else { "false" } on:click=move |_| draft.update(|d| d.decoration = Some(id))>
                                    <span class="tile-art">{src.map(|s| view! { <img src=s alt="" style="width:100%;height:100%;object-fit:contain"/> })}</span>
                                    <span class="ellipsis" style="max-width:100%">{dec.name.clone()}</span>
                                </button>
                            }
                        }).collect_view())}
                    </div>
                </div>
            </div>
            <div class="preview-sticky">
                <h4>{t!("profile.preview")}</h4>
                <ProfileCard data=preview/>
                <Show when=dirty>
                    <div class="card col" style="gap:8px">
                        <span class="muted" style="font-size:.85rem">{t!("settings.unsaved")}</span>
                        <div class="row">
                            <Button variant=Variant::Ghost on_click=reset>{t!("settings.reset")}</Button>
                            <Button loading=busy on_click=save>{t!("settings.save")}</Button>
                        </div>
                    </div>
                </Show>
            </div>
        </div>
    }
    .into_any()
}
