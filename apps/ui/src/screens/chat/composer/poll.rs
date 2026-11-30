//! Poll creator dialog → `CreateMessageRequest.poll`.

use crate::components::*;
use crate::logic::composer::emoji::Picked;
use crate::logic::composer::poll::{DURATIONS, PollDraft};
use crate::screens::pickers::{EmojiPicker, PickEvent, XButton, XIconName};
use crate::screens::shell::media;
use crate::state::AppCtx;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::Draft;
use miackalvin_proto::limits::{POLL_ANSWER_MAX, POLL_QUESTION_MAX};
use miackalvin_proto::models::ReactionEmoji;
use miackalvin_proto::{ChannelId, MessageId};

#[component]
pub fn PollCreator(
    ctx: AppCtx,
    channel: ChannelId,
    reply_to: Option<MessageId>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let draft = RwSignal::new(PollDraft::default());
    let errors = RwSignal::new(Vec::<(String, String)>::new());
    let emoji_for = RwSignal::new(None::<usize>);
    let err = move |f: &'static str| {
        errors.with(|e| e.iter().find(|(k, _)| k == f).map(|(_, m)| m.clone()))
    };
    let answer_err = move |i: usize| {
        let key = format!("answer.{i}");
        errors.with(|e| e.iter().find(|(k, _)| *k == key).map(|(_, m)| m.clone()))
    };
    let post = move || match draft.with_untracked(PollDraft::build) {
        Err(e) => errors.set(e),
        Ok(poll) => {
            on_close.run(());
            if let Some(c) = ctx.client() {
                leptos::task::spawn_local(async move {
                    let _ = c
                        .send_message(
                            channel,
                            Draft {
                                poll: Some(poll),
                                reply_to,
                                ..Default::default()
                            },
                        )
                        .await;
                });
            }
        }
    };
    let on_emoji = Callback::new(move |p: PickEvent| {
        if let Some(i) = emoji_for.get_untracked() {
            draft.update(|d| {
                if let Some(a) = d.answers.get_mut(i) {
                    a.1 = Some(p.emoji.to_reaction());
                }
            });
        }
        emoji_for.set(None);
    });
    let emoji_view = move |e: &ReactionEmoji| match Picked::from_key(&e.key()) {
        Some(Picked::Custom { .. }) => {
            let key = match e {
                ReactionEmoji::Custom { id, .. } => {
                    ctx.peek(|s| s.find_emoji(*id).map(|x| x.key.clone()))
                }
                _ => None,
            };
            match key.and_then(|k| media(&k)) {
                Some(src) => view! { <img class="custom-emoji" src=src alt=""/> }.into_any(),
                None => view! { <span>"?"</span> }.into_any(),
            }
        }
        _ => match e {
            ReactionEmoji::Unicode { value } => view! { <span>{value.clone()}</span> }.into_any(),
            ReactionEmoji::Custom { name, .. } => {
                view! { <span>{format!(":{name}:")}</span> }.into_any()
            }
        },
    };
    view! {
        <Modal on_close=on_close title=t!("composer.poll.title").to_string() size=ModalSize::Md sticky=true class="xc-poll-modal">
            <div class="modal-body xc-poll">
                <label class="field">
                    <span class="field-label">{t!("composer.poll.question")}</span>
                    <input
                        class=move || if err("question").is_some() { "input error" } else { "input" }
                        placeholder=t!("composer.poll.question_placeholder")
                        maxlength=POLL_QUESTION_MAX.to_string()
                        prop:value=move || draft.with(|d| d.question.clone())
                        on:input=move |ev| { let v = event_target_value(&ev); draft.update(|d| d.question = v); }
                        autofocus=true
                    />
                    <span class="field-error">{move || err("question").unwrap_or_default()}</span>
                </label>
                <div class="field">
                    <span class="field-label">{t!("composer.poll.answers")}</span>
                    <div class="xc-poll-answers">
                        {move || {
                            let n = draft.with(|d| d.answers.len());
                            (0..n).map(|i| {
                                let emoji = draft.with(|d| d.answers.get(i).and_then(|a| a.1.clone()));
                                view! {
                                    <div class=move || if answer_err(i).is_some() { "xc-poll-answer error" } else { "xc-poll-answer" }>
                                        <button
                                            type="button"
                                            class="xc-poll-emoji"
                                            aria-label=t!("composer.poll.answer_emoji")
                                            data-tooltip=t!("composer.poll.answer_emoji")
                                            on:click=move |_| emoji_for.update(|e| *e = if *e == Some(i) { None } else { Some(i) })
                                        >
                                            {match emoji.as_ref() {
                                                Some(e) => emoji_view(e),
                                                None => view! { <span class="faint">"☺"</span> }.into_any(),
                                            }}
                                        </button>
                                        <input
                                            class="input"
                                            placeholder=t!("composer.poll.answer_placeholder", n = i + 1)
                                            aria-label=t!("composer.poll.answer_placeholder", n = i + 1)
                                            maxlength=POLL_ANSWER_MAX.to_string()
                                            prop:value=move || draft.with(|d| d.answers.get(i).map(|a| a.0.clone()).unwrap_or_default())
                                            on:input=move |ev| {
                                                let v = event_target_value(&ev);
                                                draft.update(|d| if let Some(a) = d.answers.get_mut(i) { a.0 = v });
                                            }
                                        />
                                        {(n > 1).then(|| view! {
                                            <XButton icon=XIconName::X label=t!("composer.poll.remove_answer") small=true no_tooltip=true
                                                on_click=move |_| draft.update(|d| { if d.answers.len() > 1 { d.answers.remove(i); } })/>
                                        })}
                                    </div>
                                }
                            }).collect_view()
                        }}
                    </div>
                    <Show when=move || emoji_for.get().is_some()>
                        <div class="xc-poll-picker">
                            <EmojiPicker channel=channel on_pick=on_emoji autofocus=true/>
                        </div>
                    </Show>
                    <span class="field-error">{move || err("answers").unwrap_or_default()}</span>
                    <Show when=move || draft.with(PollDraft::can_add_answer)>
                        <button type="button" class="btn btn-secondary btn-sm xc-poll-add"
                            on:click=move |_| draft.update(|d| d.answers.push((String::new(), None)))>
                            {t!("composer.poll.add_answer")}
                        </button>
                    </Show>
                </div>
                <div class="xc-poll-row">
                    <label class="field">
                        <span class="field-label">{t!("composer.poll.duration")}</span>
                        <select class="select" on:change=move |ev| {
                            let v: u32 = event_target_value(&ev).parse().unwrap_or(24);
                            draft.update(|d| d.duration_hours = v);
                        }>
                            {DURATIONS.iter().map(|(h, l)| {
                                let h = *h;
                                view! { <option value=h.to_string() selected=move || draft.with(|d| d.duration_hours == h)>{*l}</option> }
                            }).collect_view()}
                        </select>
                    </label>
                    <label class="xc-poll-multi">
                        <input type="checkbox"
                            prop:checked=move || draft.with(|d| d.multiselect)
                            on:change=move |ev| { let v = event_target_checked(&ev); draft.update(|d| d.multiselect = v); }/>
                        <span>{t!("composer.poll.multiselect")}</span>
                    </label>
                </div>
            </div>
            <div class="modal-footer">
                <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                <Button variant=Variant::Primary on_click=move |_| post()>{t!("composer.poll.post")}</Button>
            </div>
        </Modal>
    }
}
