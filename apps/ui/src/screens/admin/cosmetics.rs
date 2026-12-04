//! Cosmetics manager (profile effects with a live preview through the
//! bundled renderers, avatar decorations) and the instance's default
//! soundboard sounds.

use super::kit::{FileButton, Load, load_into, media, render_load, upload_file};
use crate::components::*;
use crate::effects::ProfileEffectLayer;
use crate::screens::guild_settings::SoundUpload;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::models::{Asset, Color, CosmeticsCatalog, EffectRenderer, Sound};
use miackalvin_proto::rest::{CreateDecorationRequest, CreateEffectRequest, UploadKind};

const MOTIONS: &[&str] = &[
    "rise", "fall", "orbit", "burst", "drift", "sway", "float", "twinkle", "swirl",
];
const SHAPES: &[&str] = &[
    "circle",
    "star",
    "sparkle",
    "petal",
    "heart",
    "snowflake",
    "spark",
    "confetti",
    "bubble",
    "orb",
    "leaf",
];

#[component]
pub fn Cosmetics() -> impl IntoView {
    let ctx = use_app();
    let catalog = RwSignal::new(Load::<CosmeticsCatalog>::Loading);
    let reload = move || load_into(ctx, catalog, |c| async move { c.http().cosmetics().await });
    reload();
    let creating = RwSignal::new(false);
    let adding_deco = RwSignal::new(false);
    view! {
        <div class="row"><h1 class="grow">{t!("admin.cosmetics")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/>
        </div>
        <div class="settings-section">
            <div class="row"><h3 class="grow">{t!("admin.effects")}</h3>
                <Button icon=IconName::Plus on_click=move |_| creating.set(true)>{t!("admin.effect_create")}</Button></div>
            {move || render_load(catalog.get(), move |c: CosmeticsCatalog| view! {
                <div class="cosmetic-admin-grid">
                    {c.effects.into_iter().map(|e| {
                        let id = e.id;
                        view! {
                            <div class="cosmetic-admin-tile">
                                <div class="fx-stage small"><ProfileEffectLayer renderer=e.renderer.clone()/></div>
                                <div class="row"><b class="grow ellipsis" title=e.description.clone()>{e.name.clone()}</b>
                                    <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true on_click=move |_| ctx.spawn("Couldn't delete effect", move |c| async move {
                                        c.http().admin_delete_effect(id).await?;
                                        catalog.update(|l| if let Load::Ready(v) = l { v.effects.retain(|x| x.id != id) });
                                        Ok(())
                                    })/></div>
                                <span class="faint">{e.pack.clone()}</span>
                            </div>
                        }
                    }).collect_view()}
                </div>
            })}
        </div>
        <div class="settings-section">
            <div class="row"><h3 class="grow">{t!("admin.decorations")}</h3>
                <Button icon=IconName::Upload on_click=move |_| adding_deco.set(true)>{t!("admin.decoration_upload")}</Button></div>
            {move || render_load(catalog.get(), move |c: CosmeticsCatalog| view! {
                <div class="cosmetic-admin-grid">
                    {c.decorations.into_iter().map(|d| {
                        let id = d.id;
                        view! {
                            <div class="cosmetic-admin-tile">
                                <div class="deco-stage">
                                    <Avatar name=d.name.clone() size=64 hue=262u16 decoration=media(ctx, &d.image.key)/>
                                </div>
                                <div class="row"><b class="grow ellipsis">{d.name.clone()}</b>
                                    <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true on_click=move |_| ctx.spawn("Couldn't delete decoration", move |c| async move {
                                        c.http().admin_delete_decoration(id).await?;
                                        catalog.update(|l| if let Load::Ready(v) = l { v.decorations.retain(|x| x.id != id) });
                                        Ok(())
                                    })/></div>
                                <span class="faint">{d.pack.clone()}</span>
                            </div>
                        }
                    }).collect_view()}
                </div>
            })}
        </div>
        <Show when=move || creating.get()>
            <EffectEditor on_close=Callback::new(move |_| creating.set(false))
                on_created=Callback::new(move |e| catalog.update(|l| if let Load::Ready(v) = l { v.effects.push(e) }))/>
        </Show>
        <Show when=move || adding_deco.get()>
            <DecorationUpload on_close=Callback::new(move |_| adding_deco.set(false))
                on_created=Callback::new(move |d| catalog.update(|l| if let Load::Ready(v) = l { v.decorations.push(d) }))/>
        </Show>
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Particles,
    Gradient,
    Overlay,
}

#[component]
fn EffectEditor(
    on_close: Callback<()>,
    on_created: Callback<miackalvin_proto::models::ProfileEffect>,
) -> impl IntoView {
    let ctx = use_app();
    let kind = RwSignal::new(Kind::Particles);
    let name = RwSignal::new(String::new());
    let desc = RwSignal::new(String::new());
    let pack = RwSignal::new("Custom".to_string());
    let colors = RwSignal::new(vec![
        "#ffd24a".to_string(),
        "#ffffff".to_string(),
        "#7565ff".to_string(),
    ]);
    let rate = RwSignal::new(12.0f32);
    let motion = RwSignal::new("fall".to_string());
    let size = RwSignal::new(1.0f32);
    let shape = RwSignal::new("star".to_string());
    let glow = RwSignal::new(true);
    let spin = RwSignal::new(1.5f32);
    let speed = RwSignal::new(0.8f32);
    let angle = RwSignal::new(120.0f32);
    let overlay = RwSignal::new(None::<Asset>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let renderer = Signal::derive(move || {
        let cols: Vec<Color> = colors
            .get()
            .iter()
            .filter_map(|c| Color::parse_css(&c.chars().take(7).collect::<String>()))
            .collect();
        match kind.get() {
            Kind::Particles => Some(EffectRenderer::Particles {
                sprite: None,
                colors: cols,
                rate: rate.get(),
                motion: motion.get(),
                size: size.get(),
                shape: shape.get(),
                glow: glow.get(),
                spin: spin.get(),
            }),
            Kind::Gradient => Some(EffectRenderer::Gradient {
                colors: cols,
                speed: speed.get(),
                angle: angle.get(),
            }),
            Kind::Overlay => overlay.get().map(|image| EffectRenderer::Overlay { image }),
        }
    });
    let upload_overlay = move |f: web_sys::File| {
        let Some(c) = ctx.client() else { return };
        leptos::task::spawn_local(async move {
            match upload_file(&c, UploadKind::Cosmetic, f).await {
                Ok(u) => overlay.set(Some(Asset {
                    key: u.key,
                    animated: u.animated,
                })),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let submit = move |_| {
        let n = name.get_untracked().trim().to_string();
        if n.is_empty() {
            error.set(Some("Give the effect a name.".into()));
            return;
        }
        let Some(r) = renderer.get_untracked() else {
            error.set(Some("Upload an overlay image first.".into()));
            return;
        };
        let req = CreateEffectRequest {
            name: n,
            description: desc.get_untracked(),
            renderer: r,
            pack: pack.get_untracked(),
        };
        busy.set(true);
        ctx.spawn("Couldn't create effect", move |c| async move {
            let res = c.http().admin_create_effect(&req).await;
            busy.set(false);
            match res {
                Ok(e) => {
                    on_created.run(e);
                    on_close.run(());
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            Ok(())
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Xl title=t!("admin.effect_create").to_string() sticky=true>
            <div class="modal-body effect-editor">
                <div class="col" style="gap:12px;min-width:0">
                    <div class="row" style="gap:12px;align-items:flex-start">
                        <Input value=name label=t!("gs.name") maxlength=64usize required=true class="grow"/>
                        <Input value=pack label=t!("admin.pack") maxlength=64usize class="grow"/>
                    </div>
                    <Input value=desc label=t!("gs.description") maxlength=200usize/>
                    <Tabs tabs=vec![TabItem::new("particles", "Particles"), TabItem::new("gradient", "Gradient"), TabItem::new("overlay", "Overlay")]
                        selected=Signal::derive(move || match kind.get() { Kind::Particles => "particles", Kind::Gradient => "gradient", Kind::Overlay => "overlay" })
                        on_select=move |id: &'static str| kind.set(match id { "gradient" => Kind::Gradient, "overlay" => Kind::Overlay, _ => Kind::Particles })/>
                    <Show when=move || kind.get() != Kind::Overlay>
                        <div class="field">
                            <span class="field-label">{t!("admin.colors")}</span>
                            <div class="row" style="flex-wrap:wrap">
                                {move || (0..colors.with(Vec::len)).map(|i| view! {
                                    <div class="row" style="gap:2px">
                                        <ColorPicker compact=true label="Colour"
                                            value=Signal::derive(move || colors.with(|c| c.get(i).cloned().unwrap_or_default()))
                                            on_change=move |v: String| colors.update(|c| if let Some(x) = c.get_mut(i) { *x = v })/>
                                        <IconButton icon=IconName::X label=t!("admin.remove") small=true disabled=Signal::derive(move || colors.with(|c| c.len() <= 1))
                                            on_click=move |_| colors.update(|c| { if c.len() > 1 { c.remove(i); } })/>
                                    </div>
                                }).collect_view()}
                                <Button size=Size::Sm variant=Variant::Ghost icon=IconName::Plus disabled=Signal::derive(move || colors.with(|c| c.len() >= 6))
                                    on_click=move |_| colors.update(|c| c.push("#3fc8c0".into()))>{t!("admin.add_color")}</Button>
                            </div>
                        </div>
                    </Show>
                    {move || match kind.get() {
                        Kind::Particles => view! {
                            <div class="field"><span class="field-label">{t!("admin.fx_rate")}</span>
                                <Slider value=Signal::derive(move || rate.get()) min=1.0 max=60.0 step=1.0 label=t!("admin.fx_rate") format=|v| format!("{v:.0}/s") on_input=move |v| rate.set(v)/></div>
                            <div class="field"><span class="field-label">{t!("admin.fx_size")}</span>
                                <Slider value=Signal::derive(move || size.get()) min=0.3 max=3.0 step=0.1 label=t!("admin.fx_size") format=|v| format!("{v:.1}×") on_input=move |v| size.set(v)/></div>
                            <Select label=t!("admin.fx_motion") value=Signal::derive(move || motion.get())
                                options=MOTIONS.iter().map(|m| (m.to_string(), m.to_string())).collect()
                                on_change=move |v: String| motion.set(v)/>
                            <Select label="Shape" value=Signal::derive(move || shape.get())
                                options=SHAPES.iter().map(|m| (m.to_string(), m.to_string())).collect()
                                on_change=move |v: String| shape.set(v)/>
                            <div class="field"><span class="field-label">"Spin"</span>
                                <Slider value=Signal::derive(move || spin.get()) min=0.0 max=6.0 step=0.5 label="Spin" format=|v| format!("{v:.1}") on_input=move |v| spin.set(v)/></div>
                            <Checkbox label="Glow".to_string() checked=Signal::derive(move || glow.get()) on_toggle=move |v| glow.set(v)/>
                        }.into_any(),
                        Kind::Gradient => view! {
                            <div class="field"><span class="field-label">{t!("admin.fx_speed")}</span>
                                <Slider value=Signal::derive(move || speed.get()) min=0.1 max=5.0 step=0.1 label=t!("admin.fx_speed") format=|v| format!("{v:.1}×") on_input=move |v| speed.set(v)/></div>
                            <div class="field"><span class="field-label">{t!("admin.fx_angle")}</span>
                                <Slider value=Signal::derive(move || angle.get()) min=0.0 max=360.0 step=5.0 label=t!("admin.fx_angle") format=|v| format!("{v:.0}°") on_input=move |v| angle.set(v)/></div>
                        }.into_any(),
                        Kind::Overlay => view! {
                            <p class="muted">{t!("admin.fx_overlay.body")}</p>
                            <FileButton label=t!("admin.choose_file") accept="image/png,image/apng,image/webp,image/gif" variant=Variant::Secondary on_file=Callback::new(upload_overlay)/>
                        }.into_any(),
                    }}
                    {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
                </div>
                <div class="col" style="gap:8px">
                    <span class="field-label">{t!("gs.preview")}</span>
                    <div class="fx-stage">
                        <div class="fx-card">
                            <div class="fx-banner"></div>
                            <div class="fx-avatar"><Avatar name="You" size=72 hue=262u16/></div>
                            <div class="fx-lines"><b>{move || { let n = name.get(); if n.is_empty() { "Effect preview".to_string() } else { n } }}</b><span></span><span></span></div>
                        </div>
                        {move || renderer.get().map(|r| view! { <ProfileEffectLayer renderer=r/> })}
                    </div>
                </div>
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=submit>{t!("admin.effect_create")}</Button>
            </div>
        </Modal>
    }
}

#[component]
fn DecorationUpload(
    on_close: Callback<()>,
    on_created: Callback<miackalvin_proto::models::AvatarDecoration>,
) -> impl IntoView {
    let ctx = use_app();
    let name = RwSignal::new(String::new());
    let pack = RwSignal::new("Custom".to_string());
    let file = RwSignal::new_local(None::<web_sys::File>);
    let preview = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let pick = move |f: web_sys::File| {
        if let Err(e) =
            crate::logic::admin::check_upload(UploadKind::Cosmetic, f.size() as u64, &f.type_())
        {
            error.set(Some(e));
            return;
        }
        error.set(None);
        if name.get_untracked().is_empty() {
            name.set(
                f.name()
                    .rsplit_once('.')
                    .map_or(f.name(), |(s, _)| s.to_string()),
            );
        }
        preview.set(crate::platform::object_url(&f));
        file.set(Some(f));
    };
    let submit = move |_| {
        let Some(f) = file.get_untracked() else {
            error.set(Some("Choose an image first.".into()));
            return;
        };
        let n = name.get_untracked().trim().to_string();
        if n.is_empty() {
            error.set(Some("Give it a name.".into()));
            return;
        }
        let p = pack.get_untracked();
        let Some(c) = ctx.client() else { return };
        busy.set(true);
        leptos::task::spawn_local(async move {
            let res = async {
                let up = upload_file(&c, UploadKind::Cosmetic, f).await?;
                c.http()
                    .admin_create_decoration(&CreateDecorationRequest {
                        name: n,
                        upload_id: up.upload_id,
                        pack: p,
                    })
                    .await
                    .map_err(|e| e.user_message())
            }
            .await;
            busy.set(false);
            match res {
                Ok(d) => {
                    on_created.run(d);
                    on_close.run(());
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Md title=t!("admin.decoration_upload").to_string() sticky=true>
            <div class="modal-body col">
                <p class="muted">{t!("admin.decoration.body")}</p>
                <div class="deco-stage big">
                    <Avatar name="You" size=96 hue=262u16 decoration=Signal::derive(move || preview.get())/>
                </div>
                <FileButton label=t!("admin.choose_file") accept="image/png,image/apng,image/webp,image/gif" variant=Variant::Secondary on_file=Callback::new(pick)/>
                <div class="row" style="gap:12px;align-items:flex-start">
                    <Input value=name label=t!("gs.name") maxlength=64usize required=true class="grow"/>
                    <Input value=pack label=t!("admin.pack") maxlength=64usize class="grow"/>
                </div>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=submit>{t!("admin.upload")}</Button>
            </div>
        </Modal>
    }
}

#[component]
pub fn DefaultSounds() -> impl IntoView {
    let ctx = use_app();
    let list = RwSignal::new(Load::<Vec<Sound>>::Loading);
    let reload = move || {
        load_into(
            ctx,
            list,
            |c| async move { c.http().default_sounds().await },
        )
    };
    reload();
    let adding = RwSignal::new(false);
    view! {
        <div class="row"><h1 class="grow">{t!("admin.sounds")}</h1>
            <IconButton icon=IconName::Refresh label=t!("admin.refresh") on_click=move |_| reload()/>
            <Button icon=IconName::Upload on_click=move |_| adding.set(true)>{t!("gs.sound_upload")}</Button>
        </div>
        <p class="muted gs-lead">{t!("admin.sounds.body")}</p>
        {move || render_load(list.get(), move |v: Vec<Sound>| {
            if v.is_empty() {
                return view! { <EmptyState title=t!("gs.sound_none").to_string()/> }.into_any();
            }
            view! {
                <div class="sound-list">
                    {v.into_iter().map(|s| view! {
                        <div class="sound-row">
                            <span class="sound-emoji">{crate::screens::guild_settings::emoji_text(&s.emoji)}</span>
                            <div class="col grow" style="gap:4px;min-width:0">
                                <div class="row"><b>{s.name.clone()}</b><span class="faint">{format!("{:.1}s · volume {:.0}%", s.duration_ms as f32 / 1000.0, s.volume * 100.0)}</span></div>
                                {media(ctx, &s.key).map(|u| view! { <audio class="sound-audio" controls=true preload="none" src=u></audio> })}
                            </div>
                        </div>
                    }).collect_view()}
                </div>
            }.into_any()
        })}
        <Show when=move || adding.get()>
            <SoundUpload on_close=Callback::new(move |_| adding.set(false))
                on_submit=Callback::new(move |req| ctx.spawn("Couldn't add sound", move |c| async move {
                    let s = c.http().admin_create_sound(&req).await?;
                    list.update(|l| if let Load::Ready(v) = l { v.push(s) });
                    Ok(())
                }))/>
        </Show>
    }
}
