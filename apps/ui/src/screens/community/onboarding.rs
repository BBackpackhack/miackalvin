//! Onboarding for joining members: welcome, prompts (→ roles), rules, then
//! `POST /guilds/{id}/onboarding/complete`. Until then members are
//! read-only and see [`PendingBanner`].

use super::community;
use crate::components::*;
use crate::logic::format::hue_of;
use crate::render::render_markdown;
use crate::screens::shell::media;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::GuildId;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{Onboarding, OnboardingPrompt, ReactionEmoji};
use miackalvin_proto::rest::CompleteOnboardingRequest;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Welcome,
    Prompts,
    Rules,
}

fn steps(ob: &Onboarding) -> Vec<Step> {
    let mut v = vec![Step::Welcome];
    if ob.enabled && !ob.prompts.is_empty() {
        v.push(Step::Prompts);
    }
    if ob.enabled && !ob.rules.is_empty() {
        v.push(Step::Rules);
    }
    v
}

fn emoji_text(e: &Option<ReactionEmoji>) -> Option<String> {
    match e {
        Some(ReactionEmoji::Unicode { value }) => Some(value.clone()),
        _ => None,
    }
}

/// Whether every required prompt has a choice.
fn prompts_ok(ob: &Onboarding, selected: &HashSet<u32>) -> bool {
    ob.prompts
        .iter()
        .filter(|p| p.required)
        .all(|p| p.options.iter().any(|o| selected.contains(&o.id)))
}

fn toggle_option(p: &OnboardingPrompt, option: u32, selected: &mut HashSet<u32>) {
    if selected.remove(&option) {
        return;
    }
    if p.single_select {
        for o in &p.options {
            selected.remove(&o.id);
        }
    }
    selected.insert(option);
}

#[component]
pub fn OnboardingFlow(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let ob = RwSignal::new(None::<Result<Onboarding, String>>);
    let step = RwSignal::new(0usize);
    let selected = RwSignal::new(HashSet::<u32>::new());
    let accepted = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    match ctx.peek(|s| s.guild(guild).and_then(|g| g.onboarding.clone())) {
        Some(o) => ob.set(Some(Ok(o))),
        None => {
            if let Some(c) = ctx.client() {
                leptos::task::spawn_local(async move {
                    ob.set(Some(
                        c.http()
                            .onboarding(guild)
                            .await
                            .map_err(|e| e.user_message()),
                    ));
                });
            }
        }
    }
    let info = ctx.peek(|s| {
        s.guild(guild).map(|g| {
            (
                g.guild.name.clone(),
                g.guild.icon.as_ref().map(|a| a.key.clone()),
                g.guild
                    .banner
                    .as_ref()
                    .or(g.guild.splash.as_ref())
                    .map(|a| a.key.clone()),
            )
        })
    });
    let (name, icon, banner) = info.unwrap_or_default();
    let skip = move || {
        cm.onboarding_skipped.update(|s| {
            s.insert(guild);
        });
        cm.onboarding.set(None);
    };
    let finish = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let Some(c) = ctx.client() else { return };
        let req = CompleteOnboardingRequest {
            accepted_rules: accepted.get_untracked(),
            options: selected.get_untracked().into_iter().collect(),
        };
        leptos::task::spawn_local(async move {
            match c.http().complete_onboarding(guild, &req).await {
                Ok(member) => {
                    c.store().apply(&Event::MemberUpdate(member));
                    cm.onboarding.set(None);
                    ctx.toaster.success(t!("cm.onboarding.done"));
                }
                Err(e) => {
                    busy.set(false);
                    error.set(Some(e.user_message()));
                }
            }
        });
    };
    let banner_style = banner
        .and_then(|k| media(&k))
        .map(|src| format!("background-image:url('{src}')"));
    let title_name = name.clone();
    view! {
        <div class="cm-onboarding" role="dialog" aria-modal="true" aria-label=t!("cm.onboarding.title")>
            <div class="cm-onboarding-card">
                <div class="cm-onboarding-banner" style=banner_style></div>
                <div class="cm-onboarding-icon">
                    <Avatar name=name.clone() src=icon.and_then(|k| media(&k)) size=72 hue=hue_of(&guild.0)/>
                </div>
                {move || match ob.get() {
                    None => view! { <div class="history-loading"><Spinner/></div> }.into_any(),
                    Some(Err(e)) => view! {
                        <div class="cm-onboarding-body">
                            <div class="form-error">{e}</div>
                            <div class="cm-onboarding-foot"><Button variant=Variant::Ghost on_click=move |_| skip()>{t!("cm.onboarding.skip")}</Button></div>
                        </div>
                    }.into_any(),
                    Some(Ok(o)) => {
                        let all = steps(&o);
                        let o = StoredValue::new(o);
                        let total = all.len();
                        let name = title_name.clone();
                        view! {
                            <div class="cm-onboarding-body">
                                <div class="cm-steps" aria-hidden="true">
                                    {(0..total).map(|i| view! { <span class=move || if i <= step.get() { "on" } else { "" }></span> }).collect_view()}
                                </div>
                                {move || match all.get(step.get()).copied().unwrap_or(Step::Welcome) {
                                    Step::Welcome => o.with_value(|o| {
                                        let featured = o.featured_channels.clone();
                                        view! {
                                            <h2>{t!("cm.onboarding.welcome", guild = name.clone())}</h2>
                                            <div class="cm-onboarding-text">
                                                {if o.welcome_message.trim().is_empty() {
                                                    view! { <p class="muted">{t!("cm.onboarding.default_welcome")}</p> }.into_any()
                                                } else {
                                                    render_markdown(&o.welcome_message)
                                                }}
                                            </div>
                                            {(!featured.is_empty()).then(|| view! {
                                                <h4>{t!("cm.onboarding.featured")}</h4>
                                                <div class="cm-featured">
                                                    {featured.into_iter().map(|f| {
                                                        let ch = ctx.peek(|s| s.channel_name(f.channel_id));
                                                        view! {
                                                            <div class="cm-featured-item">
                                                                <span class="cm-featured-emoji">{emoji_text(&f.emoji).unwrap_or_else(|| "#".into())}</span>
                                                                <div class="grow"><b>{format!("#{ch}")}</b><div class="muted">{f.description.clone()}</div></div>
                                                            </div>
                                                        }
                                                    }).collect_view()}
                                                </div>
                                            })}
                                        }.into_any()
                                    }),
                                    Step::Prompts => o.with_value(|o| {
                                        o.prompts.iter().cloned().map(|p| {
                                            let p = StoredValue::new(p);
                                            view! {
                                                <section class="cm-prompt">
                                                    <h3>
                                                        {p.with_value(|p| p.title.clone())}
                                                        {p.with_value(|p| p.required).then(|| view! { <span class="req">" *"</span> })}
                                                    </h3>
                                                    <p class="faint">{if p.with_value(|p| p.single_select) { t!("cm.onboarding.pick_one") } else { t!("cm.onboarding.pick_many") }}</p>
                                                    <div class="cm-options">
                                                        {p.with_value(|pp| pp.options.clone()).into_iter().map(|opt| {
                                                            let oid = opt.id;
                                                            let on = move || selected.with(|s| s.contains(&oid));
                                                            view! {
                                                                <button
                                                                    class=move || if on() { "cm-option active" } else { "cm-option" }
                                                                    aria-pressed=move || if on() { "true" } else { "false" }
                                                                    on:click=move |_| p.with_value(|pp| selected.update(|s| toggle_option(pp, oid, s)))
                                                                >
                                                                    {emoji_text(&opt.emoji).map(|e| view! { <span class="cm-option-emoji">{e}</span> })}
                                                                    <span class="cm-option-text">
                                                                        <b>{opt.label.clone()}</b>
                                                                        {opt.description.clone().map(|d| view! { <span class="muted">{d}</span> })}
                                                                    </span>
                                                                    {move || on().then(|| view! { <Icon name=IconName::CheckCircle class="icon-sm"/> })}
                                                                </button>
                                                            }
                                                        }).collect_view()}
                                                    </div>
                                                </section>
                                            }
                                        }).collect_view().into_any()
                                    }),
                                    Step::Rules => o.with_value(|o| view! {
                                        <h2>{t!("cm.onboarding.rules")}</h2>
                                        <ol class="cm-rules">
                                            {o.rules.iter().map(|r| view! { <li>{r.clone()}</li> }).collect_view()}
                                        </ol>
                                        <Checkbox checked=accepted on_toggle=move |v| accepted.set(v) label=t!("cm.onboarding.accept").to_string()/>
                                    }.into_any()),
                                }}
                                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
                                <div class="cm-onboarding-foot">
                                    <Button variant=Variant::Ghost on_click=move |_| skip()>{t!("cm.onboarding.skip")}</Button>
                                    <span class="grow"></span>
                                    <Show when=move || { step.get() > 0 }>
                                        <Button variant=Variant::Secondary on_click=move |_| step.update(|s| *s = s.saturating_sub(1))>{t!("auth.back")}</Button>
                                    </Show>
                                    {move || {
                                        let cur = step.get();
                                        let last = cur + 1 >= total;
                                        let here = o.with_value(|o| steps(o).get(cur).copied());
                                        let blocked = Signal::derive(move || match here {
                                            Some(Step::Prompts) => !o.with_value(|o| selected.with(|s| prompts_ok(o, s))),
                                            Some(Step::Rules) => !accepted.get(),
                                            _ => false,
                                        });
                                        if last {
                                            view! { <Button loading=busy disabled=blocked on_click=move |_| finish()>{t!("cm.onboarding.finish")}</Button> }.into_any()
                                        } else {
                                            view! { <Button disabled=blocked on_click=move |_| step.update(|s| *s += 1)>{t!("cm.onboarding.next")}</Button> }.into_any()
                                        }
                                    }}
                                </div>
                            </div>
                        }.into_any()
                    }
                }}
            </div>
        </div>
    }
}

/// Read-only notice for members who skipped onboarding.
#[component]
pub fn PendingBanner(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let pending = Memo::new(move |_| {
        ctx.store(Slices::GUILDS | Slices::MEMBERS, |s| {
            s.guild(guild).is_some_and(|g| g.me.pending)
        })
    });
    view! {
        <Show when=move || pending.get()>
            <div class="cm-pending-banner" role="status">
                <Icon name=IconName::Lock class="icon-sm"/>
                <span class="grow">{t!("cm.onboarding.pending")}</span>
                <Button size=Size::Sm on_click=move |_| {
                    cm.onboarding_skipped.update(|s| { s.remove(&guild); });
                    cm.onboarding.set(Some(guild));
                }>{t!("cm.onboarding.complete")}</Button>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_proto::models::OnboardingOption;

    fn opt(id: u32) -> OnboardingOption {
        OnboardingOption {
            id,
            label: format!("o{id}"),
            description: None,
            emoji: None,
            role_ids: vec![],
        }
    }

    fn prompt(id: u32, single: bool, required: bool, opts: &[u32]) -> OnboardingPrompt {
        OnboardingPrompt {
            id,
            title: format!("p{id}"),
            single_select: single,
            required,
            options: opts.iter().map(|o| opt(*o)).collect(),
        }
    }

    #[test]
    fn steps_and_selection() {
        let mut ob = Onboarding {
            enabled: true,
            prompts: vec![
                prompt(1, true, true, &[10, 11]),
                prompt(2, false, false, &[20, 21]),
            ],
            rules: vec!["be kind".into()],
            ..Default::default()
        };
        assert_eq!(steps(&ob), vec![Step::Welcome, Step::Prompts, Step::Rules]);
        let mut sel = HashSet::new();
        assert!(!prompts_ok(&ob, &sel));
        toggle_option(&ob.prompts[0], 10, &mut sel);
        toggle_option(&ob.prompts[0], 11, &mut sel);
        assert_eq!(sel, HashSet::from([11]), "single select replaces");
        toggle_option(&ob.prompts[1], 20, &mut sel);
        toggle_option(&ob.prompts[1], 21, &mut sel);
        assert_eq!(sel, HashSet::from([11, 20, 21]), "multi select adds");
        toggle_option(&ob.prompts[1], 20, &mut sel);
        assert!(!sel.contains(&20), "toggling again removes");
        assert!(prompts_ok(&ob, &sel));
        ob.enabled = false;
        assert_eq!(steps(&ob), vec![Step::Welcome]);
    }
}
