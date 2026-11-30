//! Toast notifications. Provide a [`Toaster`] in context and render a
//! [`ToastHost`] once; call `toaster.error(..)` etc. from anywhere.

use super::icons::{Icon, IconName};
use leptos::prelude::*;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub title: String,
    pub text: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Toaster {
    items: RwSignal<Vec<Toast>>,
    next: RwSignal<u64>,
}

impl Default for Toaster {
    fn default() -> Self {
        Self::new()
    }
}

impl Toaster {
    pub fn new() -> Self {
        Self {
            items: RwSignal::new(vec![]),
            next: RwSignal::new(1),
        }
    }

    pub fn push(&self, kind: ToastKind, title: impl Into<String>, text: Option<String>) {
        let id = self.next.get_untracked();
        self.next.set(id + 1);
        let title = title.into();
        // Collapse identical consecutive toasts.
        let dup = self
            .items
            .with_untracked(|v| v.last().is_some_and(|t| t.title == title && t.text == text));
        if dup {
            return;
        }
        self.items.update(|v| {
            v.push(Toast {
                id,
                kind,
                title,
                text,
            });
            if v.len() > 4 {
                v.remove(0);
            }
        });
        let items = self.items;
        let ms = if kind == ToastKind::Error { 7000 } else { 4200 };
        set_timeout(
            move || items.update(|v| v.retain(|t| t.id != id)),
            Duration::from_millis(ms),
        );
    }

    pub fn info(&self, title: impl Into<String>) {
        self.push(ToastKind::Info, title, None);
    }
    pub fn success(&self, title: impl Into<String>) {
        self.push(ToastKind::Success, title, None);
    }
    pub fn warning(&self, title: impl Into<String>, text: impl Into<String>) {
        self.push(ToastKind::Warning, title, Some(text.into()));
    }
    pub fn error(&self, title: impl Into<String>, text: impl Into<String>) {
        self.push(ToastKind::Error, title, Some(text.into()));
    }

    pub fn dismiss(&self, id: u64) {
        self.items.update(|v| v.retain(|t| t.id != id));
    }
}

#[component]
pub fn ToastHost(toaster: Toaster) -> impl IntoView {
    view! {
        <div class="toasts" role="region" aria-live="polite" aria-label="Notifications">
            <For each=move || toaster.items.get() key=|t| t.id let:t>
                {
                    let (cls, icon) = match t.kind {
                        ToastKind::Info => ("toast", IconName::Info),
                        ToastKind::Success => ("toast toast-success", IconName::CheckCircle),
                        ToastKind::Warning => ("toast toast-warning", IconName::Alert),
                        ToastKind::Error => ("toast toast-error", IconName::Alert),
                    };
                    let id = t.id;
                    view! {
                        <div class=cls role=if t.kind == ToastKind::Error { "alert" } else { "status" }>
                            <span class="toast-icon"><Icon name=icon/></span>
                            <div class="toast-body">
                                <div class="toast-title">{t.title.clone()}</div>
                                {t.text.clone().map(|x| view! { <div class="toast-text">{x}</div> })}
                            </div>
                            <button class="icon-btn icon-btn-sm" aria-label="Dismiss" on:click=move |_| toaster.dismiss(id)>
                                <Icon name=IconName::X class="icon-sm"/>
                            </button>
                        </div>
                    }
                }
            </For>
        </div>
    }
}
