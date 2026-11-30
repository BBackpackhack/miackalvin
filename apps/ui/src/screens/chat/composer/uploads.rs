//! Pending attachments: upload with progress, then caption / spoiler /
//! remove before sending.

use crate::components::*;
use crate::logic::format::file_size;
use crate::screens::pickers::{XButton, XIconName, upload_data};
use crate::state::AppCtx;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::UploadFile;
use miackalvin_proto::rest::{AttachmentRef, UploadKind};
use miackalvin_proto::{AttachmentId, limits};
use wasm_bindgen::JsCast;

/// Longest attachment description (alt text).
pub const CAPTION_MAX: usize = 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum UploadState {
    Uploading,
    Done(AttachmentId),
    Failed(String),
}

#[derive(Clone)]
pub struct Upload {
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub preview: Option<String>,
    pub progress: RwSignal<f32>,
    pub state: RwSignal<UploadState>,
    pub spoiler: RwSignal<bool>,
    pub caption: RwSignal<String>,
    pub editing: RwSignal<bool>,
}

impl Upload {
    pub fn attachment(&self) -> Option<AttachmentRef> {
        match self.state.get_untracked() {
            UploadState::Done(upload_id) => {
                let caption = self.caption.get_untracked();
                let caption = caption.trim();
                Some(AttachmentRef {
                    upload_id,
                    filename: Some(self.name.clone()),
                    spoiler: self.spoiler.get_untracked(),
                    description: (!caption.is_empty())
                        .then(|| caption.chars().take(CAPTION_MAX).collect()),
                    waveform: None,
                })
            }
            _ => None,
        }
    }

    pub fn revoke(&self) {
        if let Some(p) = &self.preview {
            crate::platform::revoke_object_url(p);
        }
    }
}

/// Validate and start uploading `file` into the tray. The chip's signals are
/// created under `owner` (the composer): callers may run inside an effect
/// whose own scope is disposed when it re-runs.
pub fn start_upload(
    ctx: AppCtx,
    owner: &Owner,
    uploads: RwSignal<Vec<Upload>>,
    file: web_sys::File,
) {
    let Some(client) = ctx.client() else { return };
    let max = ctx
        .peek(|s| s.instance().map(|i| i.max_upload_bytes))
        .unwrap_or(limits::DEFAULT_MAX_UPLOAD_BYTES);
    let size = file.size() as u64;
    if size > max {
        ctx.toaster.error(
            t!(
                "chat.upload_failed",
                error = t!("composer.upload.too_large", max = file_size(max))
            ),
            file.name(),
        );
        return;
    }
    if uploads.with_untracked(|u| u.len()) >= limits::MAX_ATTACHMENTS_PER_MESSAGE {
        ctx.toaster.warning(
            t!(
                "composer.upload.too_many",
                n = limits::MAX_ATTACHMENTS_PER_MESSAGE
            ),
            file.name(),
        );
        return;
    }
    let id = (js_sys::Math::random() * 1e12) as u64;
    let name = file.name();
    let content_type = Some(file.type_())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let preview = content_type
        .starts_with("image/")
        .then(|| crate::platform::object_url(file.unchecked_ref()))
        .flatten();
    let (progress, state, spoiler, caption, editing) = owner.with(|| {
        (
            RwSignal::new(0.0f32),
            RwSignal::new(UploadState::Uploading),
            // `SPOILER_` file names are spoilered by convention.
            RwSignal::new(name.starts_with("SPOILER_")),
            RwSignal::new(String::new()),
            RwSignal::new(false),
        )
    });
    uploads.update(|u| {
        u.push(Upload {
            id,
            name: name.clone(),
            size,
            preview,
            progress,
            state,
            spoiler,
            caption,
            editing,
        })
    });
    let data = upload_data(file.unchecked_ref());
    leptos::task::spawn_local(async move {
        let cb: miackalvin_client_core::http::ProgressFn = Box::new(move |sent, total| {
            if total > 0 {
                let _ = progress.try_set(sent as f32 / total as f32);
            }
        });
        let file = UploadFile {
            filename: name.clone(),
            content_type,
            data,
        };
        // e2ee: `Client::upload_attachment` encrypts files for E2EE channels
        // client-side (the key travels inside the encrypted message).
        let r = match ctx.ui.channel.get_untracked() {
            Some(ch) => client
                .upload_attachment(ch, file, Some(cb))
                .await
                .map(|att| att.upload_id),
            None => client
                .http()
                .upload_with_progress(UploadKind::Attachment, file, Some(cb))
                .await
                .map(|resp| resp.upload_id),
        };
        match r {
            Ok(upload_id) => {
                let _ = state.try_set(UploadState::Done(upload_id));
            }
            Err(e) => {
                let _ = state.try_set(UploadState::Failed(e.user_message()));
                ctx.toaster
                    .error(t!("chat.upload_failed", error = e.user_message()), name);
            }
        }
    });
}

#[component]
pub fn UploadTray(uploads: RwSignal<Vec<Upload>>) -> impl IntoView {
    view! {
        <Show when=move || !uploads.with(Vec::is_empty)>
            <div class="composer-uploads xc-uploads" role="list" aria-label=t!("composer.upload.tray")>
                <For each=move || uploads.get() key=|u| u.id let:u>
                    <UploadChip upload=u uploads=uploads/>
                </For>
            </div>
        </Show>
    }
}

#[component]
fn UploadChip(upload: Upload, uploads: RwSignal<Vec<Upload>>) -> impl IntoView {
    let id = upload.id;
    let st = upload.state;
    let prog = upload.progress;
    let spoiler = upload.spoiler;
    let caption = upload.caption;
    let editing = upload.editing;
    let preview = upload.preview.clone();
    let name = upload.name.clone();
    let to_remove = upload.clone();
    let remove = move |_| {
        to_remove.revoke();
        uploads.update(|v| v.retain(|x| x.id != id));
    };
    view! {
        <div
            role="listitem"
            class=move || format!(
                "upload-chip xc-chip{}{}",
                if matches!(st.get(), UploadState::Failed(_)) { " error" } else { "" },
                if spoiler.get() { " is-spoiler" } else { "" },
            )
        >
            <div class="thumb">
                {match preview {
                    Some(p) => view! { <img src=p alt=""/> }.into_any(),
                    None => view! { <Icon name=IconName::File class="icon-lg"/> }.into_any(),
                }}
                <Show when=move || spoiler.get()>
                    <span class="xc-spoiler-tag">{t!("composer.upload.spoiler_tag")}</span>
                </Show>
            </div>
            <div class="name ellipsis" title=name.clone()>{name.clone()}</div>
            <div class="xc-chip-meta">
                {move || match st.get() {
                    UploadState::Failed(e) => { let tip = e.clone(); view! { <span class="xc-err ellipsis" title=tip>{e}</span> }.into_any() }
                    _ => view! { <span class="faint">{file_size(upload.size)}</span> }.into_any(),
                }}
            </div>
            <Show when=move || st.get() == UploadState::Uploading>
                <div class="progress" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow=move || ((prog.get() * 100.0) as u32).to_string()>
                    <div style=move || format!("width:{}%", (prog.get() * 100.0).round())></div>
                </div>
            </Show>
            <Show when=move || editing.get()>
                <input
                    class="input xc-caption"
                    placeholder=t!("composer.upload.caption_placeholder")
                    aria-label=t!("composer.upload.caption")
                    maxlength=CAPTION_MAX.to_string()
                    prop:value=move || caption.get()
                    on:input=move |ev| caption.set(event_target_value(&ev))
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        if ev.key() == "Enter" || ev.key() == "Escape" {
                            ev.prevent_default();
                            ev.stop_propagation();
                            editing.set(false);
                        }
                    }
                    on:blur=move |_| editing.set(false)
                />
            </Show>
            <Show when=move || !editing.get() && !caption.with(String::is_empty)>
                <div class="xc-caption-text ellipsis" title=move || caption.get()>{move || caption.get()}</div>
            </Show>
            <div class="xc-chip-actions" role="toolbar" aria-label=t!("composer.upload.actions")>
                <XButton icon=XIconName::Pencil label=t!("composer.upload.caption") small=true no_tooltip=true
                    active=Signal::derive(move || editing.get())
                    on_click=move |_| editing.update(|e| *e = !*e)/>
                <XButton icon=XIconName::Spoiler label=t!("composer.upload.spoiler") small=true no_tooltip=true
                    active=Signal::derive(move || spoiler.get())
                    on_click=move |_| spoiler.update(|s| *s = !*s)/>
                <XButton icon=XIconName::Trash label=t!("composer.upload.remove") small=true no_tooltip=true class="danger"
                    on_click=remove/>
            </div>
        </div>
    }
}
