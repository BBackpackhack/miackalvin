//! Expression pickers: emoji, stickers and GIFs.
//!
//! * [`EmojiPicker`] — reusable anywhere (`on_pick` callback): composer,
//!   reactions, poll answers, statuses, onboarding…
//! * [`ExpressionPicker`] — the composer's tabbed GIF / sticker / emoji popover.
//! * [`open_reaction_picker`] + [`ReactionPickerHost`] — the message
//!   "add reaction" button opens the emoji picker at the pointer.
//! * [`gif_message_view`] — inline rendering of GIF messages.

mod emoji;
mod gif;
mod icons;
mod sticker;

pub use emoji::{EmojiPicker, PickEvent, remember as remember_emoji};
pub use gif::{GifImage, GifPicker, gif_message_view};
pub use icons::{XButton, XIcon, XIconName};
pub use sticker::StickerPicker;

use crate::components::Popover;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::UploadData;
use miackalvin_proto::models::Sticker;
use miackalvin_proto::{ChannelId, MessageId};

/// Upload body for a browser `Blob`/`File` (no copy into wasm memory).
pub fn upload_data(blob: &web_sys::Blob) -> UploadData {
    #[cfg(target_arch = "wasm32")]
    {
        UploadData::Blob(blob.clone())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = blob;
        UploadData::Bytes(vec![])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Gif,
    Sticker,
    Emoji,
}

/// Width/height of the expression popover (keep in sync with composer.css).
pub const PICKER_W: f64 = 440.0;
pub const PICKER_H: f64 = 460.0;

/// The composer's tabbed popover. `tab = None` closes it.
#[component]
pub fn ExpressionPicker(
    tab: RwSignal<Option<Tab>>,
    channel: ChannelId,
    #[prop(into)] show_gifs: Signal<bool>,
    #[prop(into)] show_stickers: Signal<bool>,
    #[prop(into)] on_emoji: Callback<PickEvent>,
    #[prop(into)] on_sticker: Callback<Sticker>,
    #[prop(into)] on_gif: Callback<String>,
    /// Closed with Escape (e.g. to give focus back to the editor).
    #[prop(optional, into)]
    on_escape: Option<Callback<()>>,
) -> impl IntoView {
    let node = NodeRef::<leptos::html::Div>::new();
    // Close on outside clicks (the toggle buttons carry `data-xp-toggle`).
    let down = window_event_listener(leptos::ev::mousedown, move |ev| {
        if tab.get_untracked().is_none() {
            return;
        }
        let target = ev
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok());
        let Some(target) = target else { return };
        if target.closest("[data-xp-toggle]").ok().flatten().is_some() {
            return;
        }
        let inside = node
            .get_untracked()
            .is_some_and(|el| el.contains(Some(&target)));
        if !inside {
            tab.set(None);
        }
    });
    on_cleanup(move || down.remove());
    let tabs = move || {
        let mut v = vec![];
        if show_gifs.get() {
            v.push((Tab::Gif, t!("composer.picker.gifs")));
        }
        if show_stickers.get() {
            v.push((Tab::Sticker, t!("composer.picker.stickers")));
        }
        v.push((Tab::Emoji, t!("composer.picker.emoji")));
        v
    };
    view! {
        <Show when=move || tab.get().is_some()>
            <div
                class="xp-pop"
                node_ref=node
                role="dialog"
                aria-label=t!("composer.picker.title")
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    if ev.key() == "Escape" {
                        ev.prevent_default();
                        ev.stop_propagation();
                        tab.set(None);
                        if let Some(cb) = on_escape {
                            cb.run(());
                        }
                    }
                }
            >
                <div class="xp-tabs" role="tablist" aria-label=t!("composer.picker.title")>
                    {move || tabs().into_iter().map(|(id, label)| view! {
                        <button
                            type="button"
                            role="tab"
                            class="xp-tab"
                            aria-selected=move || if tab.get() == Some(id) { "true" } else { "false" }
                            on:click=move |_| tab.set(Some(id))
                        >{label}</button>
                    }).collect_view()}
                </div>
                <div class="xp-panel">
                    {move || match tab.get() {
                        Some(Tab::Gif) => view! { <GifPicker channel=channel on_pick=on_gif/> }.into_any(),
                        Some(Tab::Sticker) => view! { <StickerPicker channel=channel on_pick=on_sticker/> }.into_any(),
                        Some(Tab::Emoji) => view! { <EmojiPicker channel=channel on_pick=on_emoji autofocus=true/> }.into_any(),
                        None => ().into_any(),
                    }}
                </div>
            </div>
        </Show>
    }
}

/// Where the reaction picker is open.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ReactionTarget {
    channel: ChannelId,
    message: MessageId,
    x: f64,
    y: f64,
}

thread_local! {
    static REACTION_TARGET: ArcRwSignal<Option<ReactionTarget>> = ArcRwSignal::new(None);
}

fn reaction_target() -> ArcRwSignal<Option<ReactionTarget>> {
    REACTION_TARGET.with(Clone::clone)
}

/// Open the emoji picker to react to `message` (anchored at the click).
pub fn open_reaction_picker(channel: ChannelId, message: MessageId, ev: &web_sys::MouseEvent) {
    let (x, y) = (ev.client_x() as f64, ev.client_y() as f64);
    reaction_target().set(Some(ReactionTarget {
        channel,
        message,
        x: x - PICKER_W + 24.0,
        y: y + 12.0,
    }));
}

/// Renders the reaction picker (mounted once by the chat composer).
#[component]
pub fn ReactionPickerHost() -> impl IntoView {
    let ctx = use_app();
    let target = reaction_target();
    let t2 = target.clone();
    on_cleanup({
        let t = target.clone();
        move || t.set(None)
    });
    move || {
        t2.get().map(|tg| {
            let close_sig = target.clone();
            let close = Callback::new(move |_| close_sig.set(None));
            let after = target.clone();
            let on_pick = Callback::new(move |p: PickEvent| {
                let emoji = p.emoji.to_reaction();
                ctx.spawn("Couldn't react", move |c| async move {
                    c.toggle_reaction(tg.channel, tg.message, emoji).await
                });
                if !p.keep_open {
                    after.set(None);
                }
            });
            view! {
                <Popover x=tg.x y=tg.y width=PICKER_W height_hint=PICKER_H on_close=close class="xp-react-pop">
                    <EmojiPicker channel=tg.channel on_pick=on_pick autofocus=true/>
                </Popover>
            }
        })
    }
}
