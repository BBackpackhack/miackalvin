//! AutoMod: rule list (enable toggle, edit, delete) and an editor covering
//! every trigger (keywords, regex, mention spam, links, flooding) and action
//! (block with custom message, alert channel, timeout), with exempt roles
//! and channels.

use crate::components::*;
use crate::logic::admin::{AUTOMOD_TIMEOUTS, fmt_duration};
use crate::logic::admin_automod::{RuleDraft, TRIGGERS, TriggerKind, summary, trigger_label};
use crate::screens::admin::kit::{
    ChannelChips, ChannelSelect, Load, RoleChips, is_text_channel, load_into, render_load,
};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::models::{AutomodRule, AutomodTrigger};
use miackalvin_proto::{AutomodRuleId, GuildId, limits};

#[derive(Clone, Debug, PartialEq)]
enum Editing {
    New(TriggerKind),
    Existing(AutomodRule),
}

#[component]
pub fn Automod(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let rules = RwSignal::new(Load::<Vec<AutomodRule>>::Loading);
    let reload = move || {
        load_into(ctx, rules, move |c| async move {
            c.http().automod_rules(guild).await
        })
    };
    reload();
    let editing = RwSignal::new(None::<Editing>);
    let picking = RwSignal::new(false);
    let toggle = move |r: AutomodRule, on: bool| {
        let mut d = RuleDraft::from_rule(&r);
        d.enabled = on;
        let Ok(req) = d.to_request() else { return };
        ctx.spawn("Couldn't update rule", move |c| async move {
            let updated = c.http().update_automod_rule(guild, r.id, &req).await?;
            rules.update(|l| {
                if let Load::Ready(v) = l
                    && let Some(x) = v.iter_mut().find(|x| x.id == updated.id)
                {
                    *x = updated
                }
            });
            Ok(())
        });
    };
    let delete = move |id: AutomodRuleId| {
        ctx.spawn("Couldn't delete rule", move |c| async move {
            c.http().delete_automod_rule(guild, id).await?;
            rules.update(|l| {
                if let Load::Ready(v) = l {
                    v.retain(|x| x.id != id)
                }
            });
            Ok(())
        });
    };
    let count = move || rules.with(|l| l.ready().map_or(0, Vec::len));
    view! {
        <div class="row"><h1 class="grow">{t!("gs.automod")}</h1>
            <Button icon=IconName::Plus disabled=Signal::derive(move || count() >= limits::AUTOMOD_RULES_MAX) on_click=move |_| picking.set(true)>{t!("gs.automod_create")}</Button>
        </div>
        <p class="muted gs-lead">{t!("gs.automod.body")}</p>
        {move || render_load(rules.get(), move |v: Vec<AutomodRule>| {
            if v.is_empty() {
                return view! { <EmptyState title=t!("gs.automod_none").to_string() body=t!("gs.automod_none.body")/> }.into_any();
            }
            v.into_iter().map(|r| {
                let r2 = r.clone();
                let r3 = r.clone();
                let id = r.id;
                let kind = match &r.trigger {
                    AutomodTrigger::Keyword { .. } => TriggerKind::Keyword,
                    AutomodTrigger::Regex { .. } => TriggerKind::Regex,
                    AutomodTrigger::MentionSpam { .. } => TriggerKind::MentionSpam,
                    AutomodTrigger::Links { .. } => TriggerKind::Links,
                    AutomodTrigger::Flood { .. } => TriggerKind::Flood,
                };
                let enabled = r.enabled;
                view! {
                    <div class="card automod-rule">
                        <div class="grow" style="min-width:0">
                            <div class="row" style="gap:8px"><span class="setting-title">{r.name.clone()}</span><span class="pill-tag">{trigger_label(kind)}</span></div>
                            <div class="setting-desc">{summary(&r)}</div>
                            {(!r.exempt_roles.is_empty() || !r.exempt_channels.is_empty()).then(|| view! {
                                <div class="faint" style="font-size:.8rem">{format!("Exempt: {} role(s), {} channel(s)", r.exempt_roles.len(), r.exempt_channels.len())}</div>
                            })}
                        </div>
                        <Switch label=t!("gs.automod_enabled") checked=Signal::derive(move || enabled) on_toggle=move |on: bool| toggle(r2.clone(), on)/>
                        <IconButton icon=IconName::Pencil label=t!("admin.edit") small=true on_click=move |_| editing.set(Some(Editing::Existing(r3.clone())))/>
                        <IconButton icon=IconName::Trash label=t!("admin.delete") small=true danger=true on_click=move |_| delete(id)/>
                    </div>
                }
            }).collect_view().into_any()
        })}
        <Show when=move || picking.get()>
            <Modal on_close=move |_| picking.set(false) title=t!("gs.automod_pick").to_string() size=ModalSize::Md>
                <div class="modal-body col">
                    {TRIGGERS.iter().map(|(k, title, body)| {
                        let k = *k;
                        view! {
                            <button class="template-btn" on:click=move |_| { picking.set(false); editing.set(Some(Editing::New(k))); }>
                                <span class="t-icon"><Icon name=IconName::Shield/></span>
                                <span class="grow col" style="gap:2px;align-items:flex-start"><b>{*title}</b><span class="faint" style="font-size:.84rem">{*body}</span></span>
                                <Icon name=IconName::ChevronRight class="icon-sm"/>
                            </button>
                        }
                    }).collect_view()}
                </div>
            </Modal>
        </Show>
        {move || editing.get().map(|e| {
            let (draft, id) = match &e {
                Editing::New(k) => (RuleDraft::new(*k), None),
                Editing::Existing(r) => (RuleDraft::from_rule(r), Some(r.id)),
            };
            view! {
                <RuleEditor guild=guild draft=draft id=id
                    on_close=Callback::new(move |_| editing.set(None))
                    on_saved=Callback::new(move |r: AutomodRule| rules.update(|l| if let Load::Ready(v) = l {
                        match v.iter_mut().find(|x| x.id == r.id) { Some(x) => *x = r, None => v.push(r) }
                    }))/>
            }
        })}
    }
}

#[component]
fn RuleEditor(
    guild: GuildId,
    draft: RuleDraft,
    id: Option<AutomodRuleId>,
    on_close: Callback<()>,
    on_saved: Callback<AutomodRule>,
) -> impl IntoView {
    let ctx = use_app();
    let d = RwSignal::new(draft.clone());
    let name = RwSignal::new(draft.name.clone());
    let keywords = RwSignal::new(draft.keywords.clone());
    let allow = RwSignal::new(draft.allow.clone());
    let patterns = RwSignal::new(draft.patterns.clone());
    let domains = RwSignal::new(draft.domains.clone());
    let block_message = RwSignal::new(draft.block_message.clone());
    let roles = RwSignal::new(draft.exempt_roles.clone());
    let channels = RwSignal::new(draft.exempt_channels.clone());
    let num = |v: u32| RwSignal::new(v.to_string());
    let max_mentions = num(draft.max_mentions);
    let max_messages = num(draft.max_messages);
    let window = num(draft.window_secs);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let kind = draft.kind;
    let collect = move || {
        let mut x = d.get_untracked();
        x.name = name.get_untracked();
        x.keywords = keywords.get_untracked();
        x.allow = allow.get_untracked();
        x.patterns = patterns.get_untracked();
        x.domains = domains.get_untracked();
        x.block_message = block_message.get_untracked();
        x.exempt_roles = roles.get_untracked();
        x.exempt_channels = channels.get_untracked();
        x.max_mentions = max_mentions.get_untracked().trim().parse().unwrap_or(0);
        x.max_messages = max_messages.get_untracked().trim().parse().unwrap_or(0);
        x.window_secs = window.get_untracked().trim().parse().unwrap_or(0);
        x
    };
    let save = move |_| {
        let req = match collect().to_request() {
            Ok(r) => r,
            Err(e) => {
                error.set(Some(e));
                return;
            }
        };
        error.set(None);
        busy.set(true);
        ctx.spawn("Couldn't save rule", move |c| async move {
            let r = match id {
                Some(id) => c.http().update_automod_rule(guild, id, &req).await,
                None => c.http().create_automod_rule(guild, &req).await,
            };
            busy.set(false);
            match r {
                Ok(rule) => {
                    on_saved.run(rule);
                    on_close.run(());
                    Ok(())
                }
                Err(e) => {
                    error.set(Some(e.user_message()));
                    Ok(())
                }
            }
        });
    };
    let timeout_opts = {
        let mut v = vec![(String::new(), "Don't time out".to_string())];
        v.extend(
            AUTOMOD_TIMEOUTS
                .iter()
                .map(|s| (s.to_string(), fmt_duration(*s as u64))),
        );
        v
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Lg sticky=true
            title=if id.is_some() { t!("gs.automod_edit").to_string() } else { t!("gs.automod_create").to_string() }
            subtitle=trigger_label(kind).to_string()>
            <div class="modal-body col automod-editor">
                <div class="row" style="gap:12px;align-items:flex-end">
                    <Input value=name label=t!("gs.name") maxlength=100usize class="grow" required=true/>
                    <SwitchRow title=t!("gs.automod_enabled") checked=Signal::derive(move || d.with(|x| x.enabled)) on_toggle=move |v| d.update(|x| x.enabled = v)/>
                </div>
                <h4>{t!("gs.automod_trigger")}</h4>
                {match kind {
                    TriggerKind::Keyword => view! {
                        <TextArea value=keywords label=t!("gs.automod_keywords") rows=5 placeholder="one per line, e.g.\nbadword\n*partial*" hint=format!("Case-insensitive. Up to {}.", limits::AUTOMOD_KEYWORDS_MAX)/>
                        <TextArea value=allow label=t!("gs.automod_allow") rows=2 hint="Words that never trigger the rule."/>
                    }.into_any(),
                    TriggerKind::Regex => view! {
                        <TextArea value=patterns label=t!("gs.automod_patterns") rows=5 placeholder="(?i)free\\s+gift" hint=format!("One pattern per line, up to {} patterns of {} characters.", limits::AUTOMOD_REGEXES_MAX, limits::AUTOMOD_REGEX_MAX_LEN)/>
                    }.into_any(),
                    TriggerKind::MentionSpam => view! {
                        <Input value=max_mentions label=t!("gs.automod_max_mentions") kind="number" hint="Block messages with more unique mentions than this."/>
                    }.into_any(),
                    TriggerKind::Links => view! {
                        <TextArea value=domains label=t!("gs.automod_domains") rows=4 placeholder="example.com" hint="Links to any other domain trigger the rule. Leave empty to block all links."/>
                    }.into_any(),
                    TriggerKind::Flood => view! {
                        <div class="row" style="gap:12px">
                            <Input value=max_messages label=t!("gs.automod_max_messages") kind="number"/>
                            <Input value=window label=t!("gs.automod_window") kind="number" hint="seconds"/>
                        </div>
                    }.into_any(),
                }}
                <h4>{t!("gs.automod_actions")}</h4>
                <div class="card col" style="gap:10px">
                    <Checkbox label=t!("gs.automod_block").to_string() checked=Signal::derive(move || d.with(|x| x.block)) on_toggle=move |v| d.update(|x| x.block = v)/>
                    <Show when=move || d.with(|x| x.block)>
                        <Input value=block_message label=t!("gs.automod_block_msg") maxlength=150usize placeholder="This message was blocked by the server's rules."/>
                    </Show>
                    <ChannelSelect guild=guild label=t!("gs.automod_alert") filter=is_text_channel none_label=t!("gs.automod_no_alert")
                        value=Signal::derive(move || d.with(|x| x.alert)) on_change=Callback::new(move |v| d.update(|x| x.alert = v))/>
                    <Select label=t!("gs.automod_timeout")
                        value=Signal::derive(move || d.with(|x| x.timeout_secs.map(|s| s.to_string()).unwrap_or_default()))
                        options=timeout_opts
                        on_change=move |v: String| d.update(|x| x.timeout_secs = v.parse().ok())/>
                </div>
                <h4>{t!("gs.automod_exempt")}</h4>
                <RoleChips guild=guild selected=roles label=t!("gs.automod_exempt_roles")/>
                <ChannelChips guild=guild selected=channels label=t!("gs.automod_exempt_channels")/>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button loading=busy on_click=save>{t!("settings.save")}</Button>
            </div>
        </Modal>
    }
}
