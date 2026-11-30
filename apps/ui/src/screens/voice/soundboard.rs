//! Soundboard panel: favourites, this server's sounds, the instance
//! defaults (`/sounds/default`) and — with `USE_EXTERNAL_SOUNDS` — sounds
//! from your other servers. Search, local preview, favourites, volume and
//! a per-user "mute soundboard" switch.

use crate::components::*;
use crate::logic::voice_media::filter_sounds;
use crate::logic::voice_settings::percent;
use crate::screens::shell::media;
use crate::state::{SettingsSection, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{ReactionEmoji, Sound};
use miackalvin_proto::{Permissions, SoundId};

#[derive(Clone, Debug, PartialEq)]
struct Section {
    title: String,
    sounds: Vec<Sound>,
}

fn emoji_label(e: &Option<ReactionEmoji>) -> String {
    match e {
        Some(ReactionEmoji::Unicode { value }) => value.clone(),
        Some(ReactionEmoji::Custom { name, .. }) => name.clone(),
        None => String::new(),
    }
}

#[component]
pub fn SoundboardPanel(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ctx = use_app();
    let query = RwSignal::new(String::new());
    let channel = Memo::new(move |_| ctx.voice.current_channel(&ctx));
    let blocked = Memo::new(move |_| {
        let vs = ctx.store(Slices::VOICE, |s| s.my_voice_state().cloned());
        ctx.voice.muted.get()
            || ctx.voice.deafened.get()
            || vs.is_some_and(|v| v.mute || v.deaf || v.suppress || v.self_mute || v.self_deaf)
    });
    let sections = Memo::new(move |_| {
        let Some(ch) = channel.get() else {
            return vec![];
        };
        let defaults = ctx.voice.default_sounds.get().unwrap_or_default();
        let favourites = ctx.voice.prefs.with(|p| p.favourite_sounds.clone());
        let (here, mut others, external) = ctx.store(
            Slices::EXPRESSIONS | Slices::GUILDS | Slices::CHANNELS | Slices::ROLES,
            |s| {
                let g = s.channel(ch).and_then(|c| c.guild_id);
                let here: Option<(String, Vec<Sound>)> = g.and_then(|g| {
                    s.guild(g)
                        .map(|gs| (gs.guild.name.clone(), gs.sounds.clone()))
                });
                let others: Vec<(String, Vec<Sound>)> = s
                    .guilds()
                    .filter(|gs| Some(gs.guild.id) != g && !gs.sounds.is_empty())
                    .map(|gs| (gs.guild.name.clone(), gs.sounds.clone()))
                    .collect();
                (here, others, s.can(ch, Permissions::USE_EXTERNAL_SOUNDS))
            },
        );
        others.sort_by_key(|a| a.0.to_lowercase());
        // Everything usable here, for favourites.
        let mut usable: Vec<Sound> = defaults.clone();
        if let Some((_, s)) = &here {
            usable.extend(s.iter().cloned());
        }
        if external {
            for (_, s) in &others {
                usable.extend(s.iter().cloned());
            }
        }
        let mut out = vec![];
        let favs: Vec<Sound> = favourites
            .iter()
            .filter_map(|id| usable.iter().find(|s| s.id == *id).cloned())
            .collect();
        if !favs.is_empty() {
            out.push(Section {
                title: t!("voice.sb.favourites").to_string(),
                sounds: favs,
            });
        }
        if let Some((name, s)) = here
            && !s.is_empty()
        {
            out.push(Section {
                title: name,
                sounds: s,
            });
        }
        if !defaults.is_empty() {
            out.push(Section {
                title: t!("voice.sb.defaults").to_string(),
                sounds: defaults,
            });
        }
        if external {
            for (name, s) in others {
                out.push(Section {
                    title: name,
                    sounds: s,
                });
            }
        }
        out
    });
    let filtered = move || {
        let q = query.get();
        sections
            .get()
            .into_iter()
            .filter_map(|sec| {
                let labels: Vec<String> =
                    sec.sounds.iter().map(|s| emoji_label(&s.emoji)).collect();
                let idx = filter_sounds(
                    &q,
                    sec.sounds
                        .iter()
                        .zip(labels.iter())
                        .map(|(s, l)| (s.name.as_str(), l.as_str())),
                );
                let sounds: Vec<Sound> = idx.into_iter().map(|i| sec.sounds[i].clone()).collect();
                (!sounds.is_empty()).then_some(Section {
                    title: sec.title,
                    sounds,
                })
            })
            .collect::<Vec<_>>()
    };
    let loading = move || {
        ctx.voice
            .default_sounds
            .with(|d| d.as_ref().is_none_or(|d| d.is_empty()))
            && sections.with(|s| s.is_empty())
    };
    let volume = Signal::derive(move || ctx.voice.prefs.with(|p| p.soundboard_volume));
    let sb_muted = Signal::derive(move || ctx.voice.prefs.with(|p| p.soundboard_muted));
    view! {
        <div class="soundboard" role="dialog" aria-label=t!("voice.sb.title")>
            <header class="sb-head">
                <h3>{t!("voice.sb.title")}</h3>
                <IconButton icon=IconName::Settings label=t!("voice.sb.settings") small=true on_click=move |_| { on_close.run(()); ctx.ui.settings.set(Some(SettingsSection::Voice)); }/>
                <IconButton icon=IconName::X label=t!("common.close") small=true on_click=move |_| on_close.run(())/>
            </header>
            <label class="sb-search">
                <Icon name=IconName::Search class="icon-sm"/>
                <input
                    placeholder=t!("voice.sb.search")
                    aria-label=t!("voice.sb.search")
                    prop:value=move || query.get()
                    on:input=move |ev| query.set(event_target_value(&ev))
                    autofocus=true
                />
            </label>
            <Show when=move || blocked.get()>
                <p class="sb-blocked" role="note"><Icon name=IconName::MicOff class="icon-xs"/>{t!("voice.sb.blocked")}</p>
            </Show>
            <div class="sb-body">
                {move || {
                    let list = filtered();
                    if list.is_empty() {
                        let msg = if !query.get().trim().is_empty() {
                            t!("voice.sb.no_results")
                        } else if loading() {
                            t!("common.loading")
                        } else {
                            t!("voice.sb.empty")
                        };
                        return view! { <p class="faint sb-empty">{msg}</p> }.into_any();
                    }
                    list.into_iter().map(|sec| view! {
                        <section class="sb-section">
                            <h4>{sec.title}</h4>
                            <div class="sb-grid" role="list">
                                {sec.sounds.into_iter().map(|s| view! { <SoundButton sound=s blocked=blocked/> }).collect_view()}
                            </div>
                        </section>
                    }).collect_view().into_any()
                }}
            </div>
            <footer class="sb-foot">
                <span class="sb-foot-label">{t!("voice.sb.volume")}</span>
                <Slider value=volume min=0.0 max=1.0 step=0.05 label=t!("voice.sb.volume") format=percent on_input=move |v: f32| ctx.voice.update_prefs(&ctx, |p| p.soundboard_volume = v)/>
                <Switch checked=sb_muted label=t!("voice.sb.mute") on_toggle=move |v| ctx.voice.update_prefs(&ctx, |p| p.soundboard_muted = v)/>
                <span class="sb-foot-label">{t!("voice.sb.mute_short")}</span>
            </footer>
        </div>
    }
}

#[component]
fn SoundButton(sound: Sound, blocked: Memo<bool>) -> impl IntoView {
    let ctx = use_app();
    let id: SoundId = sound.id;
    let fav = move || ctx.voice.prefs.with(|p| p.is_favourite(id));
    let glyph = match &sound.emoji {
        Some(ReactionEmoji::Unicode { value }) => {
            view! { <span class="sb-emoji" aria-hidden="true">{value.clone()}</span> }.into_any()
        }
        Some(ReactionEmoji::Custom { id, name, .. }) => {
            let src = ctx
                .peek(|s| s.find_emoji(*id).map(|e| e.key.clone()))
                .and_then(|k| media(&k));
            match src {
                Some(src) => {
                    view! { <img class="sb-emoji custom-emoji" src=src alt=format!(":{name}:")/> }
                        .into_any()
                }
                None => view! { <span class="sb-emoji" aria-hidden="true">"🔊"</span> }.into_any(),
            }
        }
        None => view! { <span class="sb-emoji" aria-hidden="true">"🔊"</span> }.into_any(),
    };
    let name = sound.name.clone();
    let secs = format!("{:.1}s", f64::from(sound.duration_ms) / 1000.0);
    let s1 = StoredValue::new(sound);
    view! {
        <div class="sb-sound" role="listitem">
            <button
                type="button"
                class="sb-play"
                title=format!("{name} · {secs}")
                disabled=move || blocked.get()
                on:click=move |_| s1.with_value(|s| ctx.voice.play_sound(&ctx, s))
            >
                {glyph}
                <span class="sb-name ellipsis">{name.clone()}</span>
            </button>
            <div class="sb-mini-row">
                <button type="button" class="sb-mini" aria-label=t!("voice.sb.preview") data-tooltip=t!("voice.sb.preview") on:click=move |_| s1.with_value(|s| ctx.voice.preview_sound(&ctx, s))>
                    <Icon name=IconName::Volume class="icon-xs"/>
                </button>
                <button
                    type="button"
                    class=move || if fav() { "sb-mini fav on" } else { "sb-mini fav" }
                    aria-pressed=move || if fav() { "true" } else { "false" }
                    aria-label=t!("voice.sb.favourite")
                    data-tooltip=t!("voice.sb.favourite")
                    on:click=move |_| ctx.voice.update_prefs(&ctx, |p| p.toggle_favourite(id))
                >
                    <Icon name=IconName::Heart class="icon-xs"/>
                </button>
            </div>
        </div>
    }
}
