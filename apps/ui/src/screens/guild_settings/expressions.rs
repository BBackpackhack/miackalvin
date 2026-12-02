//! Emoji, sticker and soundboard managers: upload (validated client-side,
//! previewed before saving), rename, delete, emoji role restrictions and
//! sound volume / emoji. Lists come from the store (kept fresh by the
//! `*_UPDATE` gateway events).

use crate::components::*;
use crate::logic::admin::{check_upload, emoji_name_from_file};
use crate::screens::admin::kit::{
    FileButton, RoleChips, guild_roles, media, role_color, upload_file,
};
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{Emoji, ReactionEmoji, Sound, Sticker};
use miackalvin_proto::permissions::Permissions;
use miackalvin_proto::rest::{
    CreateEmojiRequest, CreateSoundRequest, CreateStickerRequest, Patch, UpdateEmojiRequest,
    UpdateSoundRequest, UploadKind,
};
use miackalvin_proto::{GuildId, RoleId, UserId, limits, validate};

/// Can the current user edit / delete an expression created by `creator`?
fn can_manage(ctx: AppCtx, guild: GuildId, creator: Option<UserId>) -> bool {
    let (p, me) = ctx.store(Slices::GUILDS | Slices::ROLES | Slices::ME, |s| {
        (s.guild_permissions(guild), s.my_user_id())
    });
    p.contains(Permissions::MANAGE_EXPRESSIONS)
        || (p.contains(Permissions::CREATE_EXPRESSIONS) && creator.is_some() && creator == me)
}

fn can_create(ctx: AppCtx, guild: GuildId) -> bool {
    ctx.store(Slices::GUILDS | Slices::ROLES | Slices::ME, |s| {
        s.guild_permissions(guild)
    })
    .intersects(Permissions::CREATE_EXPRESSIONS | Permissions::MANAGE_EXPRESSIONS)
}

fn creator_name(ctx: AppCtx, guild: GuildId, u: Option<UserId>) -> String {
    u.map(|u| {
        ctx.store(Slices::USERS | Slices::MEMBERS, |s| {
            s.display_name(Some(guild), u)
        })
    })
    .unwrap_or_else(|| "—".into())
}

// ── emoji ────────────────────────────────────────────────────────────────

#[component]
pub fn EmojiManager(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let emojis = move || {
        ctx.store(Slices::EXPRESSIONS, |s| {
            s.guild(guild).map(|g| g.emojis.clone()).unwrap_or_default()
        })
    };
    let uploading = RwSignal::new(0usize);
    let filter = RwSignal::new(String::new());
    let on_files = move |ev: web_sys::Event| {
        let input: web_sys::HtmlInputElement = event_target(&ev);
        let Some(list) = input.files() else { return };
        let files: Vec<web_sys::File> = (0..list.length()).filter_map(|i| list.get(i)).collect();
        input.set_value("");
        let Some(c) = ctx.client() else { return };
        for f in files {
            let name = emoji_name_from_file(&f.name());
            if let Err(e) = check_upload(UploadKind::Emoji, f.size() as u64, &f.type_()) {
                ctx.toaster
                    .error(format!("{}: {}", f.name(), t!("admin.upload_failed")), e);
                continue;
            }
            uploading.update(|n| *n += 1);
            let c = c.clone();
            leptos::task::spawn_local(async move {
                let res = async {
                    let up = upload_file(&c, UploadKind::Emoji, f).await?;
                    c.http()
                        .create_emoji(
                            guild,
                            &CreateEmojiRequest {
                                name: name.clone(),
                                upload_id: up.upload_id,
                                roles: vec![],
                            },
                        )
                        .await
                        .map_err(|e| e.user_message())
                }
                .await;
                if let Err(e) = res {
                    ctx.toaster
                        .error(format!(":{name}: {}", t!("admin.upload_failed")), e);
                }
                uploading.update(|n| *n = n.saturating_sub(1));
            });
        }
    };
    view! {
        <h1>{t!("gs.emoji")}</h1>
        <p class="muted gs-lead">{t!("gs.emoji.body")}</p>
        <div class="card gs-upload-card">
            <div class="grow">
                <div class="setting-title">{t!("gs.emoji_upload")}</div>
                <div class="setting-desc">{format!("PNG, GIF or WebP · up to {} KB · names become :like_this:", limits::EMOJI_MAX_BYTES / 1024)}</div>
            </div>
            <label class=move || if can_create(ctx, guild) { "btn btn-primary" } else { "btn btn-primary is-disabled" }>
                {move || if uploading.get() > 0 { view! { <span class="spinner" aria-hidden="true"></span> }.into_any() } else { view! { <Icon name=IconName::Upload class="icon-sm"/> }.into_any() }}
                <span>{t!("gs.emoji_upload")}</span>
                <input type="file" multiple=true accept="image/png,image/gif,image/webp,image/jpeg" class="visually-hidden-file"
                    disabled=move || !can_create(ctx, guild) on:change=on_files/>
            </label>
        </div>
        <div class="row gs-toolbar">
            <Input value=filter placeholder=t!("common.search").to_string() icon=IconName::Search class="grow"/>
            <span class="faint">{move || format!("{} / {}", emojis().len(), expression_limits(ctx).emojis_per_guild)}</span>
        </div>
        <div class="expr-table" role="table">
            <div class="expr-head" role="row"><span>{t!("gs.image")}</span><span>{t!("gs.name")}</span><span>{t!("gs.emoji_roles")}</span><span>{t!("gs.uploaded_by")}</span><span></span></div>
            <For each=move || {
                let q = filter.get().to_lowercase();
                emojis().into_iter().filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q)).collect::<Vec<_>>()
            } key=|e| (e.id, e.name.clone(), e.roles.clone()) let:e>
                <EmojiRow guild=guild emoji=e/>
            </For>
            <Show when=move || emojis().is_empty()>
                <p class="faint" style="padding:16px">{t!("gs.emoji_none")}</p>
            </Show>
        </div>
    }
}

#[component]
fn EmojiRow(guild: GuildId, emoji: Emoji) -> impl IntoView {
    let ctx = use_app();
    let id = emoji.id;
    let editable = can_manage(ctx, guild, emoji.creator_id);
    let name = RwSignal::new(emoji.name.clone());
    let original = StoredValue::new(emoji.name.clone());
    let roles = RwSignal::new(emoji.roles.clone());
    let roles_open = RwSignal::new(false);
    let confirm = RwSignal::new(false);
    let src = media(ctx, &emoji.key);
    let rename = move || {
        let n = name.get_untracked();
        if original.with_value(|o| *o == n) {
            return;
        }
        if let Err(e) = validate::emoji_name(&n) {
            ctx.toaster.error(t!("gs.emoji_bad_name"), e);
            return;
        }
        ctx.spawn("Couldn't rename emoji", move |c| async move {
            c.http()
                .update_emoji(
                    guild,
                    id,
                    &UpdateEmojiRequest {
                        name: Some(n.clone()),
                        roles: None,
                    },
                )
                .await?;
            original.set_value(n);
            Ok(())
        });
    };
    let save_roles = move |_| {
        let r: Vec<RoleId> = roles.get_untracked();
        ctx.spawn("Couldn't update roles", move |c| async move {
            c.http()
                .update_emoji(
                    guild,
                    id,
                    &UpdateEmojiRequest {
                        name: None,
                        roles: Some(r),
                    },
                )
                .await?;
            roles_open.set(false);
            Ok(())
        });
    };
    let all_roles = move || guild_roles(ctx, guild);
    let creator = creator_name(ctx, guild, emoji.creator_id);
    view! {
        <div class="expr-row" role="row">
            <span class="expr-img">{src.map(|s| view! { <img src=s alt=format!(":{}:", emoji.name) loading="lazy"/> })}</span>
            <span class="expr-name">
                <span class="faint">":"</span>
                <input class="input input-inline" aria-label=t!("gs.name") prop:value=move || name.get() disabled=!editable maxlength="32"
                    on:input=move |ev| name.set(event_target_value(&ev))
                    on:blur=move |_| rename()
                    on:keydown=move |ev: web_sys::KeyboardEvent| if ev.key() == "Enter" { rename() }/>
                <span class="faint">":"</span>
            </span>
            <span class="expr-roles">
                {move || {
                    let rs = all_roles();
                    let sel = roles.get();
                    if sel.is_empty() {
                        view! { <span class="faint">{t!("gs.emoji_everyone")}</span> }.into_any()
                    } else {
                        sel.into_iter().filter_map(|id| rs.iter().find(|r| r.id == id).cloned()).map(|r| view! {
                            <span class="role-pill"><span class="role-dot" style=format!("background:{}", role_color(&r))></span>{r.name}</span>
                        }).collect_view().into_any()
                    }
                }}
                {editable.then(|| view! { <IconButton icon=IconName::Pencil label=t!("gs.emoji_restrict") small=true on_click=move |_| roles_open.set(true)/> })}
            </span>
            <span class="faint ellipsis">{creator}</span>
            <span>{editable.then(|| view! { <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true on_click=move |_| confirm.set(true)/> })}</span>
        </div>
        <Show when=move || roles_open.get()>
            <Modal on_close=move |_| roles_open.set(false) size=ModalSize::Sm title=t!("gs.emoji_restrict").to_string() subtitle=t!("gs.emoji_restrict.body").to_string()>
                <div class="modal-body"><RoleChips guild=guild selected=roles/></div>
                <div class="modal-footer">
                    <Button variant=Variant::Ghost on_click=move |_| roles.set(vec![])>{t!("gs.emoji_everyone")}</Button>
                    <Button on_click=save_roles>{t!("settings.save")}</Button>
                </div>
            </Modal>
        </Show>
        <Show when=move || confirm.get()>
            <ConfirmDialog title=t!("admin.delete").to_string() body=format!("Delete :{}:? Messages that used it will show its name instead.", name.get_untracked())
                confirm_label=t!("admin.delete").to_string() danger=true
                on_confirm=Callback::new(move |_| ctx.spawn("Couldn't delete emoji", move |c| async move { c.http().delete_emoji(guild, id).await }))
                on_close=Callback::new(move |_| confirm.set(false))/>
        </Show>
    }
}

// ── stickers ─────────────────────────────────────────────────────────────

#[component]
pub fn StickerManager(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let stickers = move || {
        ctx.store(Slices::EXPRESSIONS, |s| {
            s.guild(guild)
                .map(|g| g.stickers.clone())
                .unwrap_or_default()
        })
    };
    let adding = RwSignal::new(false);
    view! {
        <h1>{t!("gs.stickers")}</h1>
        <p class="muted gs-lead">{t!("gs.stickers.body")}</p>
        <div class="card gs-upload-card">
            <div class="grow">
                <div class="setting-title">{t!("gs.sticker_upload")}</div>
                <div class="setting-desc">{format!("PNG, APNG, WebP or GIF · up to {} KB · 320×320", limits::STICKER_MAX_BYTES / 1024)}</div>
            </div>
            <Button icon=IconName::Upload disabled=Signal::derive(move || !can_create(ctx, guild)) on_click=move |_| adding.set(true)>{t!("gs.sticker_upload")}</Button>
        </div>
        <p class="faint">{move || format!("{} / {}", stickers().len(), expression_limits(ctx).stickers_per_guild)}</p>
        <div class="sticker-grid">
            <For each=stickers key=|s| s.id let:s>
                <StickerTile guild=guild sticker=s/>
            </For>
        </div>
        <Show when=move || stickers().is_empty()>
            <EmptyState title=t!("gs.sticker_none").to_string()/>
        </Show>
        <Show when=move || adding.get()>
            <StickerUpload guild=guild on_close=Callback::new(move |_| adding.set(false))/>
        </Show>
    }
}

#[component]
fn StickerTile(guild: GuildId, sticker: Sticker) -> impl IntoView {
    let ctx = use_app();
    let id = sticker.id;
    let confirm = RwSignal::new(false);
    let editable = can_manage(ctx, guild, None);
    view! {
        <div class="sticker-tile" title=sticker.description.clone()>
            {media(ctx, &sticker.key).map(|s| view! { <img src=s alt=sticker.name.clone() loading="lazy"/> })}
            <div class="row"><span class="grow ellipsis">{sticker.name.clone()}</span><span>{sticker.tags.clone()}</span></div>
            {editable.then(|| view! { <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true class="tile-del" on_click=move |_| confirm.set(true)/> })}
            <Show when=move || confirm.get()>
                <ConfirmDialog title=t!("admin.delete").to_string() body=t!("gs.sticker_delete.body").to_string()
                    confirm_label=t!("admin.delete").to_string() danger=true
                    on_confirm=Callback::new(move |_| ctx.spawn("Couldn't delete sticker", move |c| async move { c.http().delete_sticker(guild, id).await }))
                    on_close=Callback::new(move |_| confirm.set(false))/>
            </Show>
        </div>
    }
}

#[component]
fn StickerUpload(guild: GuildId, on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let file = RwSignal::new_local(None::<web_sys::File>);
    let preview = RwSignal::new(None::<String>);
    let name = RwSignal::new(String::new());
    let desc = RwSignal::new(String::new());
    let tags = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let pick = move |f: web_sys::File| {
        if let Err(e) = check_upload(UploadKind::Sticker, f.size() as u64, &f.type_()) {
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
        if let Some(old) = preview.get_untracked() {
            crate::platform::revoke_object_url(&old);
        }
        preview.set(crate::platform::object_url(&f));
        file.set(Some(f));
    };
    let submit = move |_| {
        let Some(f) = file.get_untracked() else {
            error.set(Some("Choose a file first.".into()));
            return;
        };
        let n = name.get_untracked().trim().to_string();
        if let Err(e) = validate::display_text(&n, 2, 30) {
            error.set(Some(format!("Name {e}.")));
            return;
        }
        let Some(c) = ctx.client() else { return };
        let (d, tg) = (desc.get_untracked(), tags.get_untracked());
        busy.set(true);
        leptos::task::spawn_local(async move {
            let res = async {
                let up = upload_file(&c, UploadKind::Sticker, f).await?;
                c.http()
                    .create_sticker(
                        guild,
                        &CreateStickerRequest {
                            name: n,
                            description: d,
                            tags: tg,
                            upload_id: up.upload_id,
                        },
                    )
                    .await
                    .map_err(|e| e.user_message())
            }
            .await;
            busy.set(false);
            match res {
                Ok(_) => on_close.run(()),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Md title=t!("gs.sticker_upload").to_string() sticky=true>
            <div class="modal-body col">
                <div class="sticker-preview">
                    {move || match preview.get() {
                        Some(p) => view! { <img src=p alt=""/> }.into_any(),
                        None => view! { <span class="faint">{t!("gs.preview")}</span> }.into_any(),
                    }}
                </div>
                <FileButton label=t!("admin.choose_file") accept="image/png,image/apng,image/webp,image/gif" variant=Variant::Secondary on_file=Callback::new(pick)/>
                <Input value=name label=t!("gs.name") maxlength=30usize required=true/>
                <Input value=desc label=t!("gs.description") maxlength=100usize/>
                <Input value=tags label=t!("gs.sticker_tags") placeholder="😄" maxlength=50usize hint="A related emoji, used for suggestions."/>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=submit>{t!("admin.upload")}</Button>
            </div>
        </Modal>
    }
}

// ── soundboard ───────────────────────────────────────────────────────────

#[component]
pub fn SoundManager(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let sounds = move || {
        ctx.store(Slices::EXPRESSIONS, |s| {
            s.guild(guild).map(|g| g.sounds.clone()).unwrap_or_default()
        })
    };
    let adding = RwSignal::new(false);
    view! {
        <h1>{t!("gs.soundboard")}</h1>
        <p class="muted gs-lead">{t!("gs.soundboard.body")}</p>
        <div class="card gs-upload-card">
            <div class="grow">
                <div class="setting-title">{t!("gs.sound_upload")}</div>
                <div class="setting-desc">{format!("MP3, OGG/Opus, WAV, FLAC or M4A · up to {} KB · {:.1} s", limits::SOUND_MAX_BYTES / 1024, limits::SOUND_MAX_MS as f32 / 1000.0)}</div>
            </div>
            <Button icon=IconName::Upload disabled=Signal::derive(move || !can_create(ctx, guild)) on_click=move |_| adding.set(true)>{t!("gs.sound_upload")}</Button>
        </div>
        <p class="faint">{move || format!("{} / {}", sounds().len(), expression_limits(ctx).sounds_per_guild)}</p>
        <div class="sound-list">
            <For each=sounds key=|s| (s.id, s.name.clone(), s.emoji.clone().map(|e| e.key()), (s.volume * 100.0) as i32) let:s>
                <SoundRow guild=guild sound=s/>
            </For>
        </div>
        <Show when=move || sounds().is_empty()>
            <EmptyState title=t!("gs.sound_none").to_string()/>
        </Show>
        <Show when=move || adding.get()>
            <SoundUpload on_close=Callback::new(move |_| adding.set(false))
                on_submit=Callback::new(move |req: CreateSoundRequest| ctx.spawn("Couldn't add sound", move |c| async move {
                    c.http().create_sound(guild, &req).await?;
                    Ok(())
                }))/>
        </Show>
    }
}

pub fn emoji_text(e: &Option<ReactionEmoji>) -> String {
    match e {
        Some(ReactionEmoji::Unicode { value }) => value.clone(),
        Some(ReactionEmoji::Custom { name, .. }) => format!(":{name}:"),
        None => String::new(),
    }
}

#[component]
fn SoundRow(guild: GuildId, sound: Sound) -> impl IntoView {
    let ctx = use_app();
    let id = sound.id;
    let editable = can_manage(ctx, guild, sound.creator_id);
    let name = RwSignal::new(sound.name.clone());
    let emoji = RwSignal::new(emoji_text(&sound.emoji));
    let volume = RwSignal::new(sound.volume);
    let confirm = RwSignal::new(false);
    let original = StoredValue::new(sound.clone());
    let save = move |_| {
        let o = original.get_value();
        let n = name.get_untracked().trim().to_string();
        let e = emoji.get_untracked().trim().to_string();
        let req = UpdateSoundRequest {
            name: (n != o.name).then_some(n),
            emoji: if e == emoji_text(&o.emoji) {
                Patch::Keep
            } else if e.is_empty() {
                Patch::Clear
            } else {
                Patch::Set(ReactionEmoji::Unicode { value: e })
            },
            volume: ((volume.get_untracked() - o.volume).abs() > 0.001)
                .then_some(volume.get_untracked()),
        };
        ctx.spawn("Couldn't update sound", move |c| async move {
            c.http().update_sound(guild, id, &req).await?;
            ctx.toaster.success(t!("admin.saved"));
            Ok(())
        });
    };
    let dirty = move || {
        let o = original.get_value();
        name.get().trim() != o.name
            || emoji.get().trim() != emoji_text(&o.emoji)
            || (volume.get() - o.volume).abs() > 0.001
    };
    let src = media(ctx, &sound.key);
    view! {
        <div class="sound-row">
            <span class="sound-emoji">{move || { let e = emoji.get(); if e.is_empty() { "🔊".to_string() } else { e } }}</span>
            <div class="col grow" style="gap:6px;min-width:0">
                <div class="row" style="flex-wrap:wrap">
                    <input class="input input-inline" aria-label=t!("gs.name") prop:value=move || name.get() disabled=!editable maxlength="32" on:input=move |ev| name.set(event_target_value(&ev))/>
                    <input class="input input-inline emoji-input" aria-label=t!("gs.sound_emoji") placeholder="🔊" prop:value=move || emoji.get() disabled=!editable maxlength="8" on:input=move |ev| emoji.set(event_target_value(&ev))/>
                    <span class="faint">{format!("{:.1}s", sound.duration_ms as f32 / 1000.0)}</span>
                </div>
                {src.map(|s| view! { <audio class="sound-audio" controls=true preload="none" src=s></audio> })}
            </div>
            <div class="sound-volume">
                <Slider value=Signal::derive(move || volume.get() * 100.0) min=0.0 max=100.0 step=5.0 label=t!("gs.sound_volume")
                    format=|v| format!("{v:.0}%")
                    on_input=move |v: f32| if editable { volume.set((v / 100.0).clamp(0.0, 1.0)) }/>
            </div>
            <Show when=move || editable && dirty()>
                <Button size=Size::Sm on_click=save>{t!("settings.save")}</Button>
            </Show>
            {editable.then(|| view! { <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true on_click=move |_| confirm.set(true)/> })}
            <Show when=move || confirm.get()>
                <ConfirmDialog title=t!("admin.delete").to_string() body=format!("Delete the sound “{}”?", name.get_untracked())
                    confirm_label=t!("admin.delete").to_string() danger=true
                    on_confirm=Callback::new(move |_| ctx.spawn("Couldn't delete sound", move |c| async move { c.http().delete_sound(guild, id).await }))
                    on_close=Callback::new(move |_| confirm.set(false))/>
            </Show>
        </div>
    }
}

/// Upload dialog shared by guild sounds and instance default sounds.
#[component]
pub fn SoundUpload(
    on_close: Callback<()>,
    on_submit: Callback<CreateSoundRequest>,
) -> impl IntoView {
    let ctx = use_app();
    let file = RwSignal::new_local(None::<web_sys::File>);
    let preview = RwSignal::new(None::<String>);
    let name = RwSignal::new(String::new());
    let emoji = RwSignal::new(String::new());
    let volume = RwSignal::new(1.0f32);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let pick = move |f: web_sys::File| {
        if let Err(e) = check_upload(UploadKind::Sound, f.size() as u64, &f.type_()) {
            error.set(Some(e));
            return;
        }
        error.set(None);
        if name.get_untracked().is_empty() {
            let stem = f
                .name()
                .rsplit_once('.')
                .map_or(f.name(), |(s, _)| s.to_string());
            name.set(stem.chars().take(32).collect());
        }
        preview.set(crate::platform::object_url(&f));
        file.set(Some(f));
    };
    let submit = move |_| {
        let Some(f) = file.get_untracked() else {
            error.set(Some("Choose a file first.".into()));
            return;
        };
        let n = name.get_untracked().trim().to_string();
        if let Err(e) = validate::display_text(&n, 1, 32) {
            error.set(Some(format!("Name {e}.")));
            return;
        }
        let e = emoji.get_untracked().trim().to_string();
        let vol = volume.get_untracked();
        let Some(c) = ctx.client() else { return };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match upload_file(&c, UploadKind::Sound, f).await {
                Ok(up) => {
                    on_submit.run(CreateSoundRequest {
                        name: n,
                        upload_id: up.upload_id,
                        emoji: (!e.is_empty()).then_some(ReactionEmoji::Unicode { value: e }),
                        volume: vol,
                    });
                    on_close.run(());
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Md title=t!("gs.sound_upload").to_string() sticky=true>
            <div class="modal-body col">
                <FileButton label=t!("admin.choose_file") accept="audio/*,.opus,.ogg,.mp3,.wav,.flac,.m4a" variant=Variant::Secondary on_file=Callback::new(pick)/>
                {move || preview.get().map(|p| view! { <audio controls=true src=p class="sound-audio"></audio> })}
                <div class="row" style="gap:12px;align-items:flex-start">
                    <Input value=name label=t!("gs.name") maxlength=32usize required=true class="grow"/>
                    <Input value=emoji label=t!("gs.sound_emoji") placeholder="🔊" maxlength=8usize class="emoji-input"/>
                </div>
                <div class="field">
                    <span class="field-label">{t!("gs.sound_volume")}</span>
                    <Slider value=Signal::derive(move || volume.get() * 100.0) min=0.0 max=100.0 step=5.0 label=t!("gs.sound_volume")
                        format=|v| format!("{v:.0}%") on_input=move |v: f32| volume.set((v / 100.0).clamp(0.0, 1.0))/>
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

/// This instance's expression caps (defaults until READY arrives).
fn expression_limits(ctx: crate::state::AppCtx) -> miackalvin_proto::models::ExpressionLimits {
    ctx.store(miackalvin_client_core::store::Slices::INSTANCE, |s| {
        s.instance()
            .map(|i| i.expression_limits)
            .unwrap_or_default()
    })
}
