//! Onboarding editor: enable toggle, welcome message, rules, prompts with
//! options that grant roles, featured channels, and a live preview of the
//! welcome screen new members see. Each row owns its own signals (keyed
//! lists), so typing never re-renders sibling inputs.

use crate::components::*;
use crate::screens::admin::kit::{
    ChannelSelect, Load, RoleChips, SaveBar, any_channel, guild_roles, role_color,
};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{
    Onboarding, OnboardingOption, OnboardingPrompt, ReactionEmoji, WelcomeChannel,
};
use miackalvin_proto::{ChannelId, GuildId, RoleId};

#[derive(Clone, Copy)]
struct RuleRow {
    key: u32,
    text: RwSignal<String>,
}

#[derive(Clone, Copy)]
struct OptRow {
    id: u32,
    label: RwSignal<String>,
    desc: RwSignal<String>,
    emoji: RwSignal<String>,
    roles: RwSignal<Vec<RoleId>>,
}

#[derive(Clone, Copy)]
struct PromptRow {
    id: u32,
    title: RwSignal<String>,
    single: RwSignal<bool>,
    required: RwSignal<bool>,
    options: RwSignal<Vec<OptRow>>,
}

#[derive(Clone, Copy)]
struct FeatRow {
    key: u32,
    channel: RwSignal<Option<ChannelId>>,
    desc: RwSignal<String>,
    emoji: RwSignal<String>,
}

#[derive(Clone, Copy)]
struct Form {
    enabled: RwSignal<bool>,
    welcome: RwSignal<String>,
    rules: RwSignal<Vec<RuleRow>>,
    prompts: RwSignal<Vec<PromptRow>>,
    featured: RwSignal<Vec<FeatRow>>,
    next_key: RwSignal<u32>,
}

fn emoji_of(e: &Option<ReactionEmoji>) -> String {
    match e {
        Some(ReactionEmoji::Unicode { value }) => value.clone(),
        _ => String::new(),
    }
}

fn emoji_from(s: &str) -> Option<ReactionEmoji> {
    let s = s.trim();
    (!s.is_empty()).then(|| ReactionEmoji::Unicode {
        value: s.to_string(),
    })
}

impl Form {
    fn new() -> Self {
        Self {
            enabled: RwSignal::new(false),
            welcome: RwSignal::new(String::new()),
            rules: RwSignal::new(vec![]),
            prompts: RwSignal::new(vec![]),
            featured: RwSignal::new(vec![]),
            next_key: RwSignal::new(1),
        }
    }

    fn key(&self) -> u32 {
        let k = self.next_key.get_untracked();
        self.next_key.set(k + 1);
        k
    }

    fn load(&self, o: &Onboarding) {
        self.enabled.set(o.enabled);
        self.welcome.set(o.welcome_message.clone());
        let max_id = o
            .prompts
            .iter()
            .flat_map(|p| std::iter::once(p.id).chain(p.options.iter().map(|x| x.id)))
            .max()
            .unwrap_or(0);
        self.next_key.set(max_id + 1);
        self.rules.set(
            o.rules
                .iter()
                .map(|r| RuleRow {
                    key: self.key(),
                    text: RwSignal::new(r.clone()),
                })
                .collect(),
        );
        self.prompts.set(
            o.prompts
                .iter()
                .map(|p| PromptRow {
                    id: p.id,
                    title: RwSignal::new(p.title.clone()),
                    single: RwSignal::new(p.single_select),
                    required: RwSignal::new(p.required),
                    options: RwSignal::new(
                        p.options
                            .iter()
                            .map(|x| OptRow {
                                id: x.id,
                                label: RwSignal::new(x.label.clone()),
                                desc: RwSignal::new(x.description.clone().unwrap_or_default()),
                                emoji: RwSignal::new(emoji_of(&x.emoji)),
                                roles: RwSignal::new(x.role_ids.clone()),
                            })
                            .collect(),
                    ),
                })
                .collect(),
        );
        self.featured.set(
            o.featured_channels
                .iter()
                .map(|f| FeatRow {
                    key: self.key(),
                    channel: RwSignal::new(Some(f.channel_id)),
                    desc: RwSignal::new(f.description.clone()),
                    emoji: RwSignal::new(emoji_of(&f.emoji)),
                })
                .collect(),
        );
    }

    /// Snapshot as the wire type (tracked: used by the preview).
    fn value(&self) -> Onboarding {
        Onboarding {
            enabled: self.enabled.get(),
            welcome_message: self.welcome.get(),
            rules: self
                .rules
                .get()
                .iter()
                .map(|r| r.text.get().trim().to_string())
                .filter(|r| !r.is_empty())
                .collect(),
            prompts: self
                .prompts
                .get()
                .iter()
                .map(|p| OnboardingPrompt {
                    id: p.id,
                    title: p.title.get().trim().to_string(),
                    single_select: p.single.get(),
                    required: p.required.get(),
                    options: p
                        .options
                        .get()
                        .iter()
                        .map(|x| OnboardingOption {
                            id: x.id,
                            label: x.label.get().trim().to_string(),
                            description: Some(x.desc.get().trim().to_string())
                                .filter(|d| !d.is_empty()),
                            emoji: emoji_from(&x.emoji.get()),
                            role_ids: x.roles.get(),
                        })
                        .collect(),
                })
                .collect(),
            featured_channels: self
                .featured
                .get()
                .iter()
                .filter_map(|f| {
                    f.channel.get().map(|c| WelcomeChannel {
                        channel_id: c,
                        description: f.desc.get().trim().to_string(),
                        emoji: emoji_from(&f.emoji.get()),
                    })
                })
                .collect(),
        }
    }
}

fn validate(o: &Onboarding) -> Option<String> {
    if o.prompts.iter().any(|p| p.title.is_empty()) {
        return Some("Every prompt needs a question.".into());
    }
    if o.prompts.iter().any(|p| p.options.is_empty()) {
        return Some("Every prompt needs at least one option.".into());
    }
    if o.prompts
        .iter()
        .flat_map(|p| &p.options)
        .any(|x| x.label.is_empty())
    {
        return Some("Every option needs a label.".into());
    }
    None
}

fn move_item<T: Copy>(v: &mut [T], i: usize, up: bool) {
    let j = if up {
        i.checked_sub(1)
    } else {
        (i + 1 < v.len()).then_some(i + 1)
    };
    if let Some(j) = j {
        v.swap(i, j);
    }
}

#[component]
pub fn OnboardingEditor(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let form = Form::new();
    let state = RwSignal::new(Load::<()>::Loading);
    let saved = StoredValue::new(Onboarding::default());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    if let Some(c) = ctx.client() {
        leptos::task::spawn_local(async move {
            match c.http().onboarding(guild).await {
                Ok(o) => {
                    form.load(&o);
                    saved.set_value(o);
                    let _ = state.try_set(Load::Ready(()));
                }
                Err(e) if e.is_not_found() => {
                    let _ = state.try_set(Load::Ready(()));
                }
                Err(e) => {
                    let _ = state.try_set(Load::Failed(e.user_message()));
                }
            }
        });
    }
    let dirty = Signal::derive(move || {
        state.with(|s| s.ready().is_some()) && form.value() != saved.get_value()
    });
    let reset = move |_| {
        form.load(&saved.get_value());
        error.set(None);
    };
    let save = move |_| {
        let o = form.value();
        if let Some(e) = validate(&o) {
            error.set(Some(e));
            return;
        }
        error.set(None);
        busy.set(true);
        ctx.spawn("Couldn't save onboarding", move |c| async move {
            let r = c.http().put_onboarding(guild, &o).await;
            busy.set(false);
            let o = r?;
            form.load(&o);
            saved.set_value(o);
            ctx.toaster.success(t!("admin.saved"));
            Ok(())
        });
    };

    let add_rule = move |_| {
        let k = form.key();
        form.rules.update(|v| {
            v.push(RuleRow {
                key: k,
                text: RwSignal::new(String::new()),
            })
        });
    };
    let add_prompt = move |_| {
        let id = form.key();
        let oid = form.key();
        form.prompts.update(|v| {
            v.push(PromptRow {
                id,
                title: RwSignal::new(String::new()),
                single: RwSignal::new(false),
                required: RwSignal::new(false),
                options: RwSignal::new(vec![OptRow {
                    id: oid,
                    label: RwSignal::new(String::new()),
                    desc: RwSignal::new(String::new()),
                    emoji: RwSignal::new(String::new()),
                    roles: RwSignal::new(vec![]),
                }]),
            })
        });
    };
    let add_featured = move |_| {
        let k = form.key();
        form.featured.update(|v| {
            v.push(FeatRow {
                key: k,
                channel: RwSignal::new(None),
                desc: RwSignal::new(String::new()),
                emoji: RwSignal::new(String::new()),
            })
        });
    };

    view! {
        <h1>{t!("gs.onboarding")}</h1>
        <p class="muted gs-lead">{t!("gs.onboarding.body")}</p>
        {move || match state.get() {
            Load::Loading => view! { <Skeleton height="120px"/> }.into_any(),
            Load::Failed(e) => view! { <div class="form-error">{e}</div> }.into_any(),
            Load::Ready(()) => ().into_any(),
        }}
        <Show when=move || state.with(|s| s.ready().is_some())>
            <div class="onboarding-layout">
                <div class="col" style="gap:20px;min-width:0">
                    <SwitchRow title=t!("gs.onboarding_enabled") description=t!("gs.onboarding_enabled.body")
                        checked=Signal::derive(move || form.enabled.get()) on_toggle=move |v| form.enabled.set(v)/>
                    <TextArea value=form.welcome label=t!("gs.onboarding_welcome") rows=4 maxlength=2000usize hint="Markdown supported."/>

                    <section class="col">
                        <div class="row"><h3 class="grow">{t!("gs.onboarding_rules")}</h3>
                            <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Plus on_click=add_rule>{t!("gs.onboarding_add_rule")}</Button></div>
                        <For each={move || form.rules.get().into_iter().enumerate().collect::<Vec<_>>()} key={|item: &(usize, RuleRow)| (item.1.key, item.0)} let:item>
                            {
                                let (i, r) = item;
                                view! {
                                    <div class="row ob-rule">
                                        <span class="ob-num">{i + 1}</span>
                                        <input class="input grow" aria-label=format!("Rule {}", i + 1) maxlength="300" prop:value=move || r.text.get() on:input=move |ev| r.text.set(event_target_value(&ev))/>
                                        <IconButton icon=IconName::ChevronDown label=t!("gs.move_up") small=true class="flip-y" on_click=move |_| form.rules.update(|v| move_item(v, i, true))/>
                                        <IconButton icon=IconName::ChevronDown label=t!("gs.move_down") small=true on_click=move |_| form.rules.update(|v| move_item(v, i, false))/>
                                        <IconButton icon=IconName::Trash label=t!("admin.remove") small=true danger=true on_click=move |_| form.rules.update(|v| { v.retain(|x| x.key != r.key); })/>
                                    </div>
                                }
                            }
                        </For>
                    </section>

                    <section class="col">
                        <div class="row"><h3 class="grow">{t!("gs.onboarding_prompts")}</h3>
                            <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Plus on_click=add_prompt>{t!("gs.onboarding_add_prompt")}</Button></div>
                        <For each=move || form.prompts.get() key=|p| p.id let:p>
                            <div class="card col ob-prompt">
                                <div class="row">
                                    <input class="input grow" placeholder=t!("gs.onboarding_question") aria-label=t!("gs.onboarding_question") maxlength="100" prop:value=move || p.title.get() on:input=move |ev| p.title.set(event_target_value(&ev))/>
                                    <IconButton icon=IconName::Trash label=t!("admin.remove") small=true danger=true on_click=move |_| form.prompts.update(|v| v.retain(|x| x.id != p.id))/>
                                </div>
                                <div class="row" style="gap:16px;flex-wrap:wrap">
                                    <Checkbox label=t!("gs.onboarding_single").to_string() checked=Signal::derive(move || p.single.get()) on_toggle=move |v| p.single.set(v)/>
                                    <Checkbox label=t!("gs.onboarding_required").to_string() checked=Signal::derive(move || p.required.get()) on_toggle=move |v| p.required.set(v)/>
                                </div>
                                <For each=move || p.options.get() key=|o| o.id let:o>
                                    <div class="ob-option">
                                        <div class="row">
                                            <input class="input emoji-input" placeholder="🙂" aria-label=t!("gs.sound_emoji") maxlength="8" prop:value=move || o.emoji.get() on:input=move |ev| o.emoji.set(event_target_value(&ev))/>
                                            <input class="input grow" placeholder=t!("gs.onboarding_option") aria-label=t!("gs.onboarding_option") maxlength="50" prop:value=move || o.label.get() on:input=move |ev| o.label.set(event_target_value(&ev))/>
                                            <IconButton icon=IconName::X label=t!("admin.remove") small=true on_click=move |_| p.options.update(|v| v.retain(|x| x.id != o.id))/>
                                        </div>
                                        <input class="input" placeholder=t!("gs.onboarding_option_desc") aria-label=t!("gs.onboarding_option_desc") maxlength="100" prop:value=move || o.desc.get() on:input=move |ev| o.desc.set(event_target_value(&ev))/>
                                        <RoleChips guild=guild selected=o.roles label=t!("gs.onboarding_grants")/>
                                    </div>
                                </For>
                                <Button size=Size::Sm variant=Variant::Ghost icon=IconName::Plus on_click=move |_| {
                                    let id = form.key();
                                    p.options.update(|v| v.push(OptRow { id, label: RwSignal::new(String::new()), desc: RwSignal::new(String::new()), emoji: RwSignal::new(String::new()), roles: RwSignal::new(vec![]) }));
                                }>{t!("gs.onboarding_add_option")}</Button>
                            </div>
                        </For>
                    </section>

                    <section class="col">
                        <div class="row"><h3 class="grow">{t!("gs.onboarding_featured")}</h3>
                            <Button size=Size::Sm variant=Variant::Secondary icon=IconName::Plus on_click=add_featured>{t!("gs.onboarding_add_channel")}</Button></div>
                        <For each=move || form.featured.get() key=|f| f.key let:f>
                            <div class="card col ob-featured">
                                <div class="row" style="align-items:flex-end">
                                    <ChannelSelect guild=guild label=t!("gs.invite_channel") filter=any_channel none_label=t!("admin.choose")
                                        value=Signal::derive(move || f.channel.get()) on_change=Callback::new(move |v| f.channel.set(v))/>
                                    <input class="input emoji-input" placeholder="📌" aria-label=t!("gs.sound_emoji") maxlength="8" prop:value=move || f.emoji.get() on:input=move |ev| f.emoji.set(event_target_value(&ev))/>
                                    <IconButton icon=IconName::Trash label=t!("admin.remove") small=true danger=true on_click=move |_| form.featured.update(|v| v.retain(|x| x.key != f.key))/>
                                </div>
                                <input class="input" placeholder=t!("gs.onboarding_channel_desc") aria-label=t!("gs.onboarding_channel_desc") maxlength="100" prop:value=move || f.desc.get() on:input=move |ev| f.desc.set(event_target_value(&ev))/>
                            </div>
                        </For>
                    </section>
                    {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
                </div>
                <div class="preview-sticky">
                    <h4>{t!("gs.preview")}</h4>
                    <OnboardingPreview guild=guild value=Signal::derive(move || form.value())/>
                </div>
            </div>
            <SaveBar dirty=dirty busy=busy on_reset=Callback::new(reset) on_save=Callback::new(save)/>
        </Show>
    }
}

#[component]
fn OnboardingPreview(guild: GuildId, value: Signal<Onboarding>) -> impl IntoView {
    let ctx = use_app();
    let guild_name = move || {
        ctx.store(Slices::GUILDS, |s| {
            s.guild(guild)
                .map(|g| g.guild.name.clone())
                .unwrap_or_default()
        })
    };
    let roles = move || guild_roles(ctx, guild);
    let picked = RwSignal::new(Vec::<u32>::new());
    view! {
        <div class="ob-preview">
            {move || {
                let o = value.get();
                let rs = roles();
                view! {
                    <div class="ob-preview-head">
                        <h3>{format!("Welcome to {}", guild_name())}</h3>
                        {(!o.enabled).then(|| view! { <span class="pill-tag warn">{t!("gs.onboarding_disabled")}</span> })}
                    </div>
                    {(!o.welcome_message.is_empty()).then(|| view! { <div class="ob-welcome">{crate::render::render_markdown(&o.welcome_message)}</div> })}
                    {(!o.rules.is_empty()).then(|| view! {
                        <div class="ob-block"><h5>{t!("gs.onboarding_rules")}</h5>
                            <ol>{o.rules.iter().map(|r| view! { <li>{r.clone()}</li> }).collect_view()}</ol>
                        </div>
                    })}
                    {o.prompts.iter().map(|p| view! {
                        <div class="ob-block">
                            <h5>{p.title.clone()}{p.required.then_some(" *")}</h5>
                            <div class="ob-options">
                                {p.options.iter().map(|x| {
                                    let id = x.id;
                                    let role_names: Vec<String> = x.role_ids.iter().filter_map(|r| rs.iter().find(|y| y.id == *r)).map(|r| r.name.clone()).collect();
                                    let dot = x.role_ids.first().and_then(|r| rs.iter().find(|y| y.id == *r)).map(role_color);
                                    view! {
                                        <button type="button" class="ob-opt" aria-pressed=move || if picked.with(|v| v.contains(&id)) { "true" } else { "false" }
                                            title=role_names.join(", ")
                                            on:click=move |_| picked.update(|v| if let Some(i) = v.iter().position(|x| *x == id) { v.remove(i); } else { v.push(id); })>
                                            {dot.map(|c| view! { <span class="role-dot" style=format!("background:{c}")></span> })}
                                            {emoji_of(&x.emoji)}" "{x.label.clone()}
                                            {x.description.clone().map(|d| view! { <span class="faint">{d}</span> })}
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                        </div>
                    }).collect_view()}
                    {(!o.featured_channels.is_empty()).then(|| view! {
                        <div class="ob-block"><h5>{t!("gs.onboarding_featured")}</h5>
                            {o.featured_channels.iter().map(|f| {
                                let name = ctx.store(Slices::CHANNELS, |s| s.channel_name(f.channel_id));
                                view! { <div class="ob-chan"><span>{emoji_of(&f.emoji)}</span><b>{format!("#{name}")}</b><span class="faint">{f.description.clone()}</span></div> }
                            }).collect_view()}
                        </div>
                    })}
                    <Button block=true disabled=Signal::derive(|| true)>{t!("gs.onboarding_finish")}</Button>
                }
            }}
        </div>
    }
}
