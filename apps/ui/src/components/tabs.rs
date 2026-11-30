//! Tab bar (`role="tablist"`) with arrow-key navigation.

use leptos::prelude::*;

#[derive(Clone, Debug, PartialEq)]
pub struct TabItem {
    pub id: &'static str,
    pub label: String,
    /// Highlighted call-to-action tab (e.g. "Add friend").
    pub accent: bool,
    pub badge: Option<u32>,
}

impl TabItem {
    pub fn new(id: &'static str, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            accent: false,
            badge: None,
        }
    }
    pub fn accent(mut self) -> Self {
        self.accent = true;
        self
    }
    pub fn badge(mut self, n: u32) -> Self {
        self.badge = (n > 0).then_some(n);
        self
    }
}

#[component]
pub fn Tabs(
    #[prop(into)] tabs: Signal<Vec<TabItem>>,
    #[prop(into)] selected: Signal<&'static str>,
    #[prop(into)] on_select: Callback<&'static str>,
    #[prop(optional)] flat: bool,
    #[prop(optional)] label: &'static str,
) -> impl IntoView {
    let on_key = move |ev: web_sys::KeyboardEvent| {
        let list = tabs.get_untracked();
        let cur = selected.get_untracked();
        let i = list.iter().position(|t| t.id == cur).unwrap_or(0);
        let n = list.len();
        if n == 0 {
            return;
        }
        let next = match ev.key().as_str() {
            "ArrowRight" => (i + 1) % n,
            "ArrowLeft" => (i + n - 1) % n,
            "Home" => 0,
            "End" => n - 1,
            _ => return,
        };
        ev.prevent_default();
        on_select.run(list[next].id);
    };
    view! {
        <div class=if flat { "tabs tabs-flat" } else { "tabs" } role="tablist" aria-label=label on:keydown=on_key>
            <For each=move || tabs.get() key=|t| (t.id, t.label.clone(), t.badge) let:tab>
                {
                    let id = tab.id;
                    let cls = if tab.accent { "tab tab-accent" } else { "tab" };
                    view! {
                        <button
                            type="button"
                            role="tab"
                            class=cls
                            aria-selected=move || if selected.get() == id { "true" } else { "false" }
                            tabindex=move || if selected.get() == id { "0" } else { "-1" }
                            on:click=move |_| on_select.run(id)
                        >
                            {tab.label.clone()}
                            {tab.badge.map(|n| view! { <span class="badge" style="margin-left:6px;--badge-ring:transparent">{n}</span> })}
                        </button>
                    }
                }
            </For>
        </div>
    }
}
