//! Encrypted attachments: downloaded as ciphertext, decrypted in wasm and
//! shown through `blob:` URLs (revoked when the message unmounts).
//!
//! The content type comes from the (authenticated, but possibly hostile)
//! sender, and `blob:` URLs inherit our origin, so only a fixed allow-list of
//! image / audio / video types is rendered inline. Everything else is offered
//! as a download with a neutral `application/octet-stream` type, which the
//! browser never renders.

use super::manager;
use crate::components::*;
use crate::logic::format;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::models::E2eeAttachment;

/// Auto-decrypt inline media up to this size.
const INLINE_MAX: u64 = 25 * 1024 * 1024;

const IMAGE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
];
const VIDEO_TYPES: &[&str] = &["video/mp4", "video/webm", "video/ogg"];
const AUDIO_TYPES: &[&str] = &[
    "audio/mpeg",
    "audio/ogg",
    "audio/wav",
    "audio/webm",
    "audio/mp4",
    "audio/aac",
    "audio/flac",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Inline {
    Image,
    Video,
    Audio,
    File,
}

/// How to present an attachment, from its (untrusted) content type.
pub fn classify(content_type: &str) -> (Inline, &'static str) {
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    for (list, kind) in [
        (IMAGE_TYPES, Inline::Image),
        (VIDEO_TYPES, Inline::Video),
        (AUDIO_TYPES, Inline::Audio),
    ] {
        if let Some(t) = list.iter().find(|t| **t == ct) {
            return (kind, t);
        }
    }
    (Inline::File, "application/octet-stream")
}

fn blob_url(bytes: &[u8], mime: &str) -> Option<String> {
    let arr = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::of1(&arr);
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag).ok()?;
    crate::platform::object_url(&blob)
}

fn save_as(url: &str, filename: &str) {
    use wasm_bindgen::JsCast;
    if let Some(doc) = crate::platform::document()
        && let Ok(a) = doc.create_element("a")
        && let Ok(a) = a.dyn_into::<web_sys::HtmlAnchorElement>()
    {
        a.set_href(url);
        a.set_download(filename);
        a.click();
    }
}

#[component]
pub fn E2eeAttachments(items: Vec<E2eeAttachment>) -> impl IntoView {
    view! {
        <div class="attachments">
            {items.into_iter().map(|a| view! { <E2eeAttachmentView att=a/> }).collect_view()}
        </div>
    }
}

#[derive(Clone, PartialEq)]
enum Load {
    Idle,
    Loading,
    Ready(String),
    Failed,
}

#[component]
fn E2eeAttachmentView(att: E2eeAttachment) -> impl IntoView {
    let ctx = use_app();
    let (kind, mime) = classify(&att.content_type);
    let state = RwSignal::new(Load::Idle);
    let a = StoredValue::new(att.clone());
    let load = move |then_save: bool| {
        if matches!(state.get_untracked(), Load::Loading) {
            return;
        }
        if let Load::Ready(url) = state.get_untracked() {
            if then_save {
                save_as(&url, &a.with_value(|a| a.filename.clone()));
            }
            return;
        }
        let Some(m) = manager(&ctx) else { return };
        state.set(Load::Loading);
        let att = a.get_value();
        leptos::task::spawn_local(async move {
            match m.download_attachment(&att).await {
                Ok(bytes) => match blob_url(&bytes, mime) {
                    Some(url) => {
                        if then_save {
                            save_as(&url, &att.filename);
                        }
                        state.set(Load::Ready(url));
                    }
                    None => state.set(Load::Failed),
                },
                Err(_) => state.set(Load::Failed),
            }
        });
    };
    on_cleanup(move || {
        if let Some(Load::Ready(url)) = state.try_get_untracked() {
            crate::platform::revoke_object_url(&url);
        }
    });
    if kind != Inline::File && att.size <= INLINE_MAX {
        load(false);
    }
    let name = att.filename.clone();
    let size = format::file_size(att.size);
    move || {
        match (kind, state.get()) {
        (Inline::Image, Load::Ready(url)) => {
            let full = url.clone();
            view! {
                <button class="attachment-image" aria-label=name.clone() on:click=move |_| ctx.ui.lightbox.set(Some(full.clone()))>
                    <img src=url alt=name.clone() style="max-width:420px"/>
                    <span class="e2ee-att-lock" aria-hidden="true"><Icon name=IconName::Lock class="icon-xs"/></span>
                </button>
            }
            .into_any()
        }
        (Inline::Video, Load::Ready(url)) => {
            view! { <video class="attachment-video" src=url controls=true preload="metadata"></video> }.into_any()
        }
        (Inline::Audio, Load::Ready(url)) => view! {
            <div class="attachment-audio">
                <div class="row"><Icon name=IconName::Volume class="file-icon"/><span class="file-name ellipsis">{name.clone()}</span></div>
                <audio src=url controls=true preload="metadata"></audio>
            </div>
        }
        .into_any(),
        (_, st) => {
            let status = match st {
                Load::Loading => Some(t!("e2ee.attachment.decrypting")),
                Load::Failed => Some(t!("e2ee.attachment.failed")),
                _ => None,
            };
            view! {
                <div class="attachment-file e2ee-file">
                    <Icon name=IconName::File class="icon-lg file-icon"/>
                    <div class="grow" style="min-width:0">
                        <button class="file-name ellipsis btn-link" on:click=move |_| load(true)>{name.clone()}</button>
                        <div class="file-size"><Icon name=IconName::Lock class="icon-xs"/>" "{size.clone()}{status.map(|s| format!(" · {s}"))}</div>
                    </div>
                    <IconButton icon=IconName::Download label=t!("e2ee.attachment.download") on_click=move |_| load(true)/>
                </div>
            }
            .into_any()
        }
    }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_types_render_inline() {
        assert_eq!(classify("image/png"), (Inline::Image, "image/png"));
        assert_eq!(classify("IMAGE/JPEG; q=1"), (Inline::Image, "image/jpeg"));
        assert_eq!(classify("video/webm"), (Inline::Video, "video/webm"));
        for hostile in ["text/html", "image/svg+xml", "application/xhtml+xml", ""] {
            assert_eq!(
                classify(hostile),
                (Inline::File, "application/octet-stream"),
                "{hostile}"
            );
        }
    }
}
