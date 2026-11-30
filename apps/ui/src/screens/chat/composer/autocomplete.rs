//! Autocomplete sources: `@` members / roles / everyone, `#` channels,
//! `:` emoji (Unicode + usable custom), `/` slash commands.
//!
//! E2EE channels: the server can't see mentions there, so only what
//! recipients detect locally after decrypting is offered — members, plus
//! `@everyone` / `@here` in group DMs (not roles or guild-wide pings, which
//! nobody could authorise client-side).

use crate::components::*;
use crate::logic::composer::{commands, emoji};
use crate::logic::format::hue_of;
use crate::logic::fuzzy::rank;
use crate::logic::mentions::{Trigger, TriggerKind};
use crate::screens::shell::media;
use crate::state::AppCtx;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{ApplicationCommand, ChannelKind};
use miackalvin_proto::{ChannelId, GuildId, Permissions, UserId};

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub label: String,
    pub sub: String,
    /// Markdown inserted in place of the trigger token.
    pub insert: String,
    pub avatar: Option<(String, Option<String>, u16)>,
    pub glyph: Option<String>,
    pub img: Option<String>,
    /// Slash command index (into the guild command list).
    pub command: Option<usize>,
    pub color: Option<String>,
}

impl Suggestion {
    fn plain(label: String, insert: String) -> Self {
        Self {
            label,
            sub: String::new(),
            insert,
            avatar: None,
            glyph: None,
            img: None,
            command: None,
            color: None,
        }
    }
}

pub fn title(kind: TriggerKind) -> &'static str {
    match kind {
        TriggerKind::User => crate::t!("composer.ac.members"),
        TriggerKind::Channel => crate::t!("composer.ac.channels"),
        TriggerKind::Emoji => crate::t!("composer.ac.emoji"),
        TriggerKind::Command => crate::t!("composer.ac.commands"),
    }
}

fn everyone_suggestions(q: &str, out: &mut Vec<Suggestion>) {
    for (word, sub) in [
        ("everyone", crate::t!("composer.ac.everyone")),
        ("here", crate::t!("composer.ac.here")),
    ] {
        if word.starts_with(&q.to_lowercase()) {
            out.push(Suggestion {
                sub: sub.to_string(),
                glyph: Some("@".into()),
                ..Suggestion::plain(format!("@{word}"), format!("@{word}"))
            });
        }
    }
}

fn users(ctx: AppCtx, channel: ChannelId, guild: Option<GuildId>, q: &str) -> Vec<Suggestion> {
    ctx.store(
        Slices::MEMBERS | Slices::USERS | Slices::CHANNELS | Slices::ROLES,
        |s| {
            let (e2ee, group_dm) = s
                .channel(channel)
                .map(|c| (c.e2ee, c.kind == ChannelKind::GroupDm))
                .unwrap_or_default();
            let mut people: Vec<(UserId, String, String, Option<String>)> = Vec::new();
            if let Some(g) = guild.and_then(|g| s.guild(g)) {
                for m in g.members.values() {
                    people.push((
                        m.user.id,
                        m.shown_name().to_string(),
                        m.user.username.clone(),
                        m.user.avatar.as_ref().map(|a| a.key.clone()),
                    ));
                }
            } else if let Some(c) = s.channel(channel) {
                for u in &c.recipients {
                    people.push((
                        u.id,
                        u.shown_name().to_string(),
                        u.username.clone(),
                        u.avatar.as_ref().map(|a| a.key.clone()),
                    ));
                }
                if let Some(me) = s.me() {
                    let u = &me.profile.user;
                    people.push((
                        u.id,
                        u.shown_name().to_string(),
                        u.username.clone(),
                        u.avatar.as_ref().map(|a| a.key.clone()),
                    ));
                }
            }
            let items: Vec<(usize, String)> = people
                .iter()
                .enumerate()
                .map(|(i, p)| (i, format!("{} {}", p.1, p.2)))
                .collect();
            let mut out: Vec<Suggestion> = rank(q, &items, 8)
                .into_iter()
                .map(|(i, _)| {
                    let (id, name, user, avatar) = people[i].clone();
                    Suggestion {
                        sub: format!("@{user}"),
                        avatar: Some((name.clone(), avatar.and_then(|k| media(&k)), hue_of(&id.0))),
                        ..Suggestion::plain(name, format!("<@{id}>"))
                    }
                })
                .collect();
            if e2ee && group_dm {
                everyone_suggestions(q, &mut out);
            }
            if let Some(g) = guild.and_then(|g| s.guild(g)).filter(|_| !e2ee) {
                let can_everyone = s.can(channel, Permissions::MENTION_EVERYONE);
                let roles: Vec<(usize, String)> = g
                    .roles
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.id.0 != g.guild.id.0 && (r.mentionable || can_everyone))
                    .map(|(i, r)| (i, r.name.clone()))
                    .collect();
                for (i, _) in rank(q, &roles, 4) {
                    let r = &g.roles[i];
                    out.push(Suggestion {
                        sub: crate::t!("composer.ac.role").to_string(),
                        glyph: Some("@".into()),
                        color: r.color.as_ref().map(|c| c.primary.to_css()),
                        ..Suggestion::plain(format!("@{}", r.name), format!("<@&{}>", r.id))
                    });
                }
                if can_everyone {
                    everyone_suggestions(q, &mut out);
                }
            }
            out
        },
    )
}

fn channels(ctx: AppCtx, guild: Option<GuildId>, q: &str) -> Vec<Suggestion> {
    ctx.store(Slices::CHANNELS, |s| {
        let Some(g) = guild else { return vec![] };
        let chans: Vec<(ChannelId, String)> = s
            .navigable_channels(g)
            .into_iter()
            .filter_map(|c| {
                s.channel(c)
                    .filter(|c| c.kind.is_text())
                    .map(|c| (c.id, c.name.clone()))
            })
            .collect();
        rank(q, &chans, 8)
            .into_iter()
            .map(|(id, _)| {
                let name = chans
                    .iter()
                    .find(|(i, _)| *i == id)
                    .map(|(_, n)| n.clone())
                    .unwrap_or_default();
                Suggestion {
                    glyph: Some("#".into()),
                    ..Suggestion::plain(name, format!("<#{id}>"))
                }
            })
            .collect()
    })
}

fn emojis(ctx: AppCtx, channel: ChannelId, guild: Option<GuildId>, q: &str) -> Vec<Suggestion> {
    let tone = ctx.store(Slices::SETTINGS, |s| emoji::read_tone(&s.settings().extra));
    let mut out: Vec<Suggestion> =
        ctx.store(Slices::EXPRESSIONS | Slices::GUILDS | Slices::ROLES, |s| {
            let external = s.can(channel, Permissions::USE_EXTERNAL_EMOJIS);
            let mut custom = vec![];
            for g in s.guilds() {
                for e in &g.emojis {
                    if emoji::custom_usable(g.guild.id, &e.roles, &g.me.roles, guild, external)
                        == emoji::Usable::Yes
                    {
                        custom.push(e.clone());
                    }
                }
            }
            let items: Vec<(usize, String)> = custom
                .iter()
                .enumerate()
                .map(|(i, e)| (i, e.name.clone()))
                .collect();
            rank(q, &items, 5)
                .into_iter()
                .map(|(i, _)| {
                    let e = &custom[i];
                    Suggestion {
                        img: media(&e.key),
                        ..Suggestion::plain(
                            format!(":{}:", e.name),
                            format!(
                                "<{}:{}:{}>",
                                if e.animated { "a" } else { "" },
                                e.name,
                                e.id
                            ),
                        )
                    }
                })
                .collect()
        });
    for e in emoji::search(q, 10) {
        let glyph = if e.tones {
            emoji::with_tone(e.glyph, tone)
        } else {
            e.glyph.to_string()
        };
        out.push(Suggestion {
            glyph: Some(glyph.clone()),
            ..Suggestion::plain(format!(":{}:", e.shortcode_for(q)), glyph)
        });
    }
    out.truncate(10);
    out
}

fn command_list(cmds: &[ApplicationCommand], q: &str) -> Vec<Suggestion> {
    commands::matching(cmds, q, 8)
        .into_iter()
        .map(|c| {
            let idx = cmds.iter().position(|x| x.id == c.id);
            Suggestion {
                sub: c.description.clone(),
                glyph: Some("/".into()),
                command: idx,
                ..Suggestion::plain(format!("/{}", c.name), String::new())
            }
        })
        .collect()
}

/// Suggestions for the active trigger.
pub fn suggestions(
    ctx: AppCtx,
    channel: ChannelId,
    guild: Option<GuildId>,
    trigger: &Trigger,
    cmds: &[ApplicationCommand],
) -> Vec<Suggestion> {
    match trigger.kind {
        TriggerKind::User => users(ctx, channel, guild, &trigger.query),
        TriggerKind::Channel => channels(ctx, guild, &trigger.query),
        TriggerKind::Emoji => emojis(ctx, channel, guild, &trigger.query),
        TriggerKind::Command => command_list(cmds, &trigger.query),
    }
}

/// The popup above the composer.
#[component]
pub fn AutocompletePopup(
    #[prop(into)] items: Signal<Vec<Suggestion>>,
    #[prop(into)] kind: Signal<Option<TriggerKind>>,
    active: RwSignal<usize>,
    #[prop(into)] on_pick: Callback<Suggestion>,
) -> impl IntoView {
    move || {
        let list = items.get();
        (!list.is_empty()).then(|| {
            let heading = kind.get().map(title).unwrap_or_default();
            let cur = active.get().min(list.len().saturating_sub(1));
            view! {
                <div class="autocomplete xc-ac" role="listbox" aria-label=heading>
                    <h4>{heading}</h4>
                    {list.into_iter().enumerate().map(|(i, s)| {
                        let s2 = s.clone();
                        let style = s.color.clone().map(|c| format!("color:{c}"));
                        view! {
                            <button
                                type="button"
                                class=if i == cur { "ac-item active" } else { "ac-item" }
                                role="option"
                                aria-selected=if i == cur { "true" } else { "false" }
                                on:mousedown=move |ev| { ev.prevent_default(); on_pick.run(s2.clone()); }
                                on:mouseenter=move |_| active.set(i)
                            >
                                {s.avatar.clone().map(|(name, src, hue)| view! { <Avatar name=name src=src size=24 hue=hue/> })}
                                {s.img.clone().map(|src| view! { <img class="xc-ac-img" src=src alt="" draggable="false"/> })}
                                {s.glyph.clone().map(|g| view! { <span class="xc-ac-glyph" style=style.clone()>{g}</span> })}
                                <span class="xc-ac-label">{s.label.clone()}</span>
                                <span class="ac-sub ellipsis">{s.sub.clone()}</span>
                            </button>
                        }
                    }).collect_view()}
                </div>
            }
        })
    }
}
