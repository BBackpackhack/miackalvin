//! Message search: the header box (filter autocomplete + chips) and the
//! results panel (grouped by channel, highlighted terms, pagination,
//! click to jump in context).

use super::{Panel, community, nav};
use crate::components::*;
use crate::logic::community_search::{
    self as q, Completion, FilterKey, MentionToken, Namer, PAGE_SIZE, ParsedQuery, QueryError,
    Resolver, apply_completion, filter_text, highlight, highlight_terms, page_count, parse,
    readable_tokens, suggest_keys, suggest_values, to_search_query, token_at,
};
use crate::logic::fuzzy::rank;
use crate::logic::mentions::{byte_to_utf16, utf16_to_byte};
use crate::logic::{dates, format};
use crate::screens::shell::media;
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::{ChannelKind, Message, SearchResults};
use miackalvin_proto::rest::{MembersQuery, SearchQuery};
use miackalvin_proto::{ChannelId, GuildId, UserId};

/// One executed search.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub guild: GuildId,
    pub parsed: ParsedQuery,
    pub query: SearchQuery,
    pub page: u32,
}

#[derive(Clone, Copy)]
pub struct SearchState {
    pub text: RwSignal<String>,
    pub run: RwSignal<Option<Run>>,
    pub result: RwSignal<Option<Result<SearchResults, String>>>,
    pub loading: RwSignal<bool>,
    seq: StoredValue<u64>,
}

impl SearchState {
    pub fn new() -> Self {
        Self {
            text: RwSignal::new(String::new()),
            run: RwSignal::new(None),
            result: RwSignal::new(None),
            loading: RwSignal::new(false),
            seq: StoredValue::new(0),
        }
    }

    pub fn reset(&self) {
        self.text.set(String::new());
        self.run.set(None);
        self.result.set(None);
        self.loading.set(false);
    }

    fn next_seq(&self) -> u64 {
        self.seq.update_value(|s| *s += 1);
        self.seq.get_value()
    }
}

impl Default for SearchState {
    fn default() -> Self {
        Self::new()
    }
}

/// Guild names known to the store (member cache + channels).
#[derive(Default)]
struct Names {
    users: Vec<(UserId, String, String)>,
    channels: Vec<(ChannelId, String)>,
}

impl Names {
    fn of(ctx: &AppCtx, guild: GuildId) -> Self {
        ctx.peek(|s| {
            let users = s
                .guild(guild)
                .map(|g| {
                    g.members
                        .values()
                        .map(|m| {
                            (
                                m.user.id,
                                m.user.username.clone(),
                                m.shown_name().to_string(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let channels = s
                .channels()
                .filter(|c| c.guild_id == Some(guild) && c.kind != ChannelKind::Category)
                .filter(|c| s.can_view(c.id))
                .map(|c| (c.id, c.name.clone()))
                .collect();
            Names { users, channels }
        })
    }
}

impl Resolver for Names {
    fn user(&self, name: &str) -> Option<UserId> {
        self.users
            .iter()
            .find(|(_, u, _)| u.eq_ignore_ascii_case(name))
            .or_else(|| {
                self.users
                    .iter()
                    .find(|(_, _, shown)| shown.to_lowercase() == name.to_lowercase())
            })
            .map(|(id, _, _)| *id)
    }
    fn channel(&self, name: &str) -> Option<ChannelId> {
        let n = name.to_lowercase();
        self.channels
            .iter()
            .find(|(_, c)| c.to_lowercase() == n)
            .map(|(id, _)| *id)
    }
}

impl Namer for Names {
    fn user_name(&self, id: UserId) -> Option<String> {
        self.users
            .iter()
            .find(|(u, _, _)| *u == id)
            .map(|(_, n, _)| n.clone())
    }
    fn channel_name(&self, id: ChannelId) -> Option<String> {
        self.channels
            .iter()
            .find(|(c, _)| *c == id)
            .map(|(_, n)| n.clone())
    }
}

fn errors_text(errs: &[QueryError]) -> String {
    errs.iter()
        .map(QueryError::message)
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Parse, resolve (looking up unknown members over REST) and run a search.
pub fn run_search(ctx: AppCtx, guild: GuildId, text: String) {
    let cm = community();
    let st = cm.search;
    let parsed = parse(&text);
    if parsed.is_empty() {
        return;
    }
    let seq = st.next_seq();
    cm.panel.set(Some(Panel::Search));
    st.loading.set(true);
    let Some(c) = ctx.client() else { return };
    leptos::task::spawn_local(async move {
        let today = crate::platform::local_now().date();
        let mut res = to_search_query(&parsed, &Names::of(&ctx, guild), today, &chrono::Local);
        if let Err(errs) = &res {
            let unknown: Vec<String> = errs
                .iter()
                .filter_map(|e| match e {
                    QueryError::UnknownUser(n) => Some(n.clone()),
                    _ => None,
                })
                .collect();
            if !unknown.is_empty() {
                for name in unknown {
                    let q = MembersQuery {
                        query: Some(name),
                        limit: Some(10),
                        ..Default::default()
                    };
                    if let Ok(found) = c.http().guild_members(guild, &q).await {
                        c.store().mutate(|s| s.insert_members(guild, &found));
                    }
                }
                res = to_search_query(&parsed, &Names::of(&ctx, guild), today, &chrono::Local);
            }
        }
        if st.seq.get_value() != seq {
            return;
        }
        match res {
            Ok(query) => {
                st.run.set(Some(Run {
                    guild,
                    parsed,
                    query,
                    page: 0,
                }));
                fetch_page(ctx, 0);
            }
            Err(errs) => {
                st.run.set(Some(Run {
                    guild,
                    parsed,
                    query: SearchQuery::default(),
                    page: 0,
                }));
                st.loading.set(false);
                st.result.set(Some(Err(errors_text(&errs))));
            }
        }
    });
}

/// Load a page of the current run.
pub fn fetch_page(ctx: AppCtx, page: u32) {
    let st = community().search;
    let Some(mut run) = st.run.get_untracked() else {
        return;
    };
    run.page = page;
    st.run.set(Some(run.clone()));
    let seq = st.next_seq();
    st.loading.set(true);
    let Some(c) = ctx.client() else { return };
    leptos::task::spawn_local(async move {
        let wire = SearchQuery {
            offset: Some(page * PAGE_SIZE),
            limit: Some(PAGE_SIZE),
            ..run.query.clone()
        };
        let r = c
            .http()
            .search(run.guild, &wire)
            .await
            .map_err(|e| e.user_message());
        if st.seq.get_value() == seq {
            st.loading.set(false);
            st.result.set(Some(r));
        }
    });
}

#[derive(Clone, Debug, PartialEq)]
struct Suggestion {
    label: String,
    sub: String,
    /// Replacement for the token under the caret.
    insert: String,
    avatar: Option<(String, Option<String>, u16)>,
    icon: Option<IconName>,
}

fn key_icon(k: FilterKey) -> IconName {
    match k {
        FilterKey::From | FilterKey::Mentions => IconName::User,
        FilterKey::In => IconName::Hash,
        FilterKey::Has => IconName::Paperclip,
        FilterKey::Pinned => IconName::Pin,
        _ => IconName::Info,
    }
}

fn suggestions(
    ctx: &AppCtx,
    guild: GuildId,
    c: &Completion,
    text_empty: bool,
) -> (String, Vec<Suggestion>) {
    let today = crate::platform::local_now().date();
    match c.key {
        None => {
            if c.partial.is_empty() && !text_empty {
                return (String::new(), vec![]);
            }
            let keys = suggest_keys(&c.partial);
            (
                t!("cm.search.options").to_string(),
                keys.into_iter()
                    .map(|k| Suggestion {
                        label: format!("{}:", k.as_str()),
                        sub: k.hint().to_string(),
                        insert: format!("{}:", k.as_str()),
                        avatar: None,
                        icon: Some(key_icon(k)),
                    })
                    .collect(),
            )
        }
        Some(k @ (FilterKey::From | FilterKey::Mentions)) => {
            let items: Vec<(UserId, String)> = ctx.peek(|s| {
                s.guild(guild)
                    .map(|g| {
                        g.members
                            .values()
                            .map(|m| (m.user.id, format!("{} {}", m.user.username, m.shown_name())))
                            .collect()
                    })
                    .unwrap_or_default()
            });
            let partial = c.partial.trim_start_matches('@');
            let list = rank(partial, &items, 8)
                .into_iter()
                .filter_map(|(id, _)| {
                    ctx.peek(|s| {
                        s.member(guild, id).map(|m| Suggestion {
                            label: m.shown_name().to_string(),
                            sub: format!("@{}", m.user.username),
                            insert: filter_text(k, &m.user.username),
                            avatar: Some((
                                m.shown_name().to_string(),
                                m.avatar
                                    .as_ref()
                                    .or(m.user.avatar.as_ref())
                                    .map(|a| a.key.clone()),
                                format::hue_of(&id.0),
                            )),
                            icon: None,
                        })
                    })
                })
                .collect();
            (t!("cm.search.members").to_string(), list)
        }
        Some(FilterKey::In) => {
            let items: Vec<(ChannelId, String)> = ctx.peek(|s| {
                s.channels()
                    .filter(|c| {
                        c.guild_id == Some(guild)
                            && c.kind != ChannelKind::Category
                            && !c.kind.is_thread()
                            && !c.e2ee
                            && s.can_view(c.id)
                    })
                    .map(|c| (c.id, c.name.clone()))
                    .collect()
            });
            let partial = c.partial.trim_start_matches('#');
            let list = rank(partial, &items, 8)
                .into_iter()
                .filter_map(|(id, _)| {
                    let name = items
                        .iter()
                        .find(|(c, _)| *c == id)
                        .map(|(_, n)| n.clone())?;
                    Some(Suggestion {
                        label: name.clone(),
                        sub: String::new(),
                        insert: filter_text(FilterKey::In, &name),
                        avatar: None,
                        icon: Some(IconName::Hash),
                    })
                })
                .collect();
            (t!("cm.search.channels").to_string(), list)
        }
        Some(k) => (
            k.as_str().to_uppercase(),
            suggest_values(k, &c.partial, today)
                .into_iter()
                .map(|v| Suggestion {
                    label: v.clone(),
                    sub: String::new(),
                    insert: filter_text(k, &v),
                    avatar: None,
                    icon: Some(key_icon(k)),
                })
                .collect(),
        ),
    }
}

/// The search box in the chat header.
#[component]
pub fn SearchBox() -> impl IntoView {
    let ctx = use_app();
    let st = community().search;
    let focused = RwSignal::new(false);
    let caret = RwSignal::new(0usize);
    let active = RwSignal::new(0usize);
    let input = NodeRef::<leptos::html::Input>::new();

    let sync_caret = move || {
        if let Some(el) = input.get_untracked() {
            let v = el.value();
            let pos = el
                .selection_start()
                .ok()
                .flatten()
                .map(|p| p as usize)
                .unwrap_or_else(|| byte_to_utf16(&v, v.len()));
            caret.set(utf16_to_byte(&v, pos));
        }
    };
    let completion = Memo::new(move |_| {
        let text = st.text.get();
        token_at(&text, caret.get())
    });
    let list = Memo::new(move |_| {
        if !focused.get() {
            return (String::new(), vec![]);
        }
        let Some(g) = ctx.ui.guild.get() else {
            return (String::new(), vec![]);
        };
        ctx.sig.track(Slices::MEMBERS | Slices::CHANNELS);
        let empty = st.text.with(|t| t.trim().is_empty());
        suggestions(&ctx, g, &completion.get(), empty)
    });

    // Look members up over REST while typing `from:` / `mentions:`.
    let generation = StoredValue::new(0u64);
    Effect::new(move |_| {
        let c = completion.get();
        let Some(g) = ctx.ui.guild.get_untracked() else {
            return;
        };
        if !matches!(c.key, Some(FilterKey::From | FilterKey::Mentions))
            || c.partial.chars().count() < 2
        {
            return;
        }
        generation.update_value(|n| *n += 1);
        let mine = generation.get_value();
        let partial = c.partial.trim_start_matches('@').to_string();
        set_timeout(
            move || {
                if generation.try_get_value() != Some(mine) {
                    return;
                }
                if let Some(cl) = ctx.client() {
                    leptos::task::spawn_local(async move {
                        let q = MembersQuery {
                            query: Some(partial),
                            limit: Some(10),
                            ..Default::default()
                        };
                        if let Ok(found) = cl.http().guild_members(g, &q).await {
                            cl.store().mutate(|s| s.insert_members(g, &found));
                        }
                    });
                }
            },
            std::time::Duration::from_millis(250),
        );
    });

    let apply = move |s: &Suggestion| {
        let text = st.text.get_untracked();
        let (new, caret_b) = apply_completion(&text, &completion.get_untracked(), &s.insert);
        st.text.set(new.clone());
        caret.set(caret_b);
        active.set(0);
        if let Some(el) = input.get_untracked() {
            el.set_value(&new);
            let u = byte_to_utf16(&new, caret_b) as u32;
            let _ = el.set_selection_range(u, u);
            let _ = el.focus();
        }
    };
    let submit = move || {
        let Some(g) = ctx.ui.guild.get_untracked() else {
            return;
        };
        focused.set(false);
        if let Some(el) = input.get_untracked() {
            let _ = el.blur();
        }
        run_search(ctx, g, st.text.get_untracked());
    };
    let on_key = move |ev: web_sys::KeyboardEvent| {
        let (_, items) = list.get_untracked();
        match ev.key().as_str() {
            "ArrowDown" if !items.is_empty() => {
                ev.prevent_default();
                active.update(|a| *a = (*a + 1) % items.len());
            }
            "ArrowUp" if !items.is_empty() => {
                ev.prevent_default();
                active.update(|a| *a = (*a + items.len() - 1) % items.len());
            }
            "Tab" if !items.is_empty() => {
                ev.prevent_default();
                if let Some(s) = items.get(active.get_untracked().min(items.len() - 1)) {
                    apply(s);
                }
            }
            "Enter" => {
                ev.prevent_default();
                // Enter completes an unfinished filter, otherwise searches.
                let c = completion.get_untracked();
                let text = st.text.get_untracked();
                let token = text.get(c.start..c.end).unwrap_or_default().to_string();
                let pick = items
                    .get(active.get_untracked().min(items.len().saturating_sub(1)))
                    .filter(|_| c.key.is_some() || !c.partial.is_empty())
                    .filter(|s| s.insert != token)
                    .cloned();
                match pick {
                    Some(s) => apply(&s),
                    None => submit(),
                }
            }
            "Escape" => {
                ev.stop_propagation();
                focused.set(false);
                if let Some(el) = input.get_untracked() {
                    let _ = el.blur();
                }
            }
            _ => {}
        }
    };
    let chips = Memo::new(move |_| parse(&st.text.get()).filters);
    view! {
        <div class=move || if focused.get() { "cm-search focused" } else { "cm-search" }>
            <label class="header-search">
                <input
                    node_ref=input
                    placeholder=t!("chat.search")
                    aria-label=t!("chat.search")
                    aria-autocomplete="list"
                    autocomplete="off"
                    spellcheck="false"
                    prop:value=move || st.text.get()
                    on:input=move |ev| {
                        st.text.set(event_target_value(&ev));
                        active.set(0);
                        sync_caret();
                    }
                    on:keyup=move |_| sync_caret()
                    on:click=move |_| sync_caret()
                    on:focus=move |_| { focused.set(true); sync_caret(); }
                    on:blur=move |_| focused.set(false)
                    on:keydown=on_key
                />
                {move || if st.text.with(|t| t.is_empty()) {
                    view! { <Icon name=IconName::Search class="icon-sm"/> }.into_any()
                } else {
                    view! {
                        <button class="cm-search-clear" aria-label=t!("cm.search.clear") on:mousedown=move |ev| {
                            ev.prevent_default();
                            st.text.set(String::new());
                            if let Some(el) = input.get_untracked() { el.set_value(""); }
                        }><Icon name=IconName::X class="icon-sm"/></button>
                    }.into_any()
                }}
            </label>
            <Show when=move || focused.get()>
                <div class="cm-search-pop" role="listbox" on:mousedown=|ev| ev.prevent_default()>
                    {move || {
                        let f = chips.get();
                        (!f.is_empty()).then(|| view! {
                            <div class="cm-chips">
                                {f.into_iter().filter(|f| !f.value.is_empty()).map(|f| view! {
                                    <span class="cm-chip"><b>{format!("{}:", f.key.as_str())}</b>{f.value}</span>
                                }).collect_view()}
                            </div>
                        })
                    }}
                    {move || {
                        let (title, items) = list.get();
                        if items.is_empty() {
                            return view! {
                                <div class="cm-search-hint">
                                    {move || if st.text.with(|t| t.trim().is_empty()) { t!("cm.search.hint") } else { t!("cm.search.enter") }}
                                </div>
                            }.into_any();
                        }
                        let cur = active.get().min(items.len() - 1);
                        view! {
                            <h4>{title}</h4>
                            {items.into_iter().enumerate().map(|(i, s)| {
                                let s2 = s.clone();
                                view! {
                                    <button
                                        class=if i == cur { "ac-item active" } else { "ac-item" }
                                        role="option"
                                        aria-selected=if i == cur { "true" } else { "false" }
                                        on:mouseenter=move |_| active.set(i)
                                        on:click=move |_| apply(&s2)
                                    >
                                        {s.avatar.clone().map(|(name, key, hue)| view! { <Avatar name=name src=key.and_then(|k| media(&k)) size=20 hue=hue/> })}
                                        {s.icon.map(|ic| view! { <Icon name=ic class="icon-sm"/> })}
                                        <span>{s.label.clone()}</span>
                                        <span class="ac-sub">{s.sub.clone()}</span>
                                    </button>
                                }
                            }).collect_view()}
                        }.into_any()
                    }}
                </div>
            </Show>
        </div>
    }
}

/// Results beside the chat.
#[component]
pub fn ResultsPanel() -> impl IntoView {
    let ctx = use_app();
    let cm = community();
    let st = cm.search;
    let run = Memo::new(move |_| st.run.get());
    let remove_chip = move |i: usize| {
        let Some(r) = run.get_untracked() else { return };
        let mut p = r.parsed.clone();
        p.remove_filter(i);
        let text = q::format(&p);
        st.text.set(text.clone());
        if p.is_empty() {
            st.result.set(None);
            st.run.set(None);
        } else {
            run_search(ctx, r.guild, text);
        }
    };
    view! {
        <aside class="cm-panel" aria-label=t!("cm.search.results")>
            <header class="cm-panel-head">
                <Icon name=IconName::Search class="icon-sm"/>
                <h3>{move || match st.result.get() {
                    Some(Ok(r)) if r.total == 1 => t!("cm.search.count_one").to_string(),
                    Some(Ok(r)) => t!("cm.search.count", n = r.total),
                    _ => t!("cm.search.results").to_string(),
                }}</h3>
                <IconButton icon=IconName::X label=t!("common.close") small=true on_click=move |_| cm.panel.set(None)/>
            </header>
            {move || run.get().map(|r| {
                let filters = r.parsed.filters.clone();
                let text = r.parsed.text();
                (!filters.is_empty() || !text.is_empty()).then(|| view! {
                    <div class="cm-chips cm-panel-chips">
                        {filters.into_iter().enumerate().filter(|(_, f)| !f.value.is_empty()).map(|(i, f)| view! {
                            <span class="cm-chip">
                                <b>{format!("{}:", f.key.as_str())}</b>{f.value}
                                <button aria-label=t!("cm.search.remove_filter") on:click=move |_| remove_chip(i)><Icon name=IconName::X class="icon-xs"/></button>
                            </span>
                        }).collect_view()}
                        {(!text.is_empty()).then(|| view! { <span class="cm-chip cm-chip-text">{format!("“{text}”")}</span> })}
                    </div>
                })
            })}
            <div class="cm-panel-body">
                {move || {
                    if st.loading.get() {
                        return view! { <div class="history-loading"><Spinner/></div> }.into_any();
                    }
                    match st.result.get() {
                        None => view! { <EmptyState title=t!("cm.search.empty_title").to_string() body=t!("cm.search.hint") art=EmptyArt::Search/> }.into_any(),
                        Some(Err(e)) => view! { <div class="form-error" role="alert" style="margin:12px">{e}</div> }.into_any(),
                        Some(Ok(res)) if res.messages.is_empty() => view! {
                            <EmptyState title=t!("cm.search.none").to_string() body=t!("cm.search.none_body") art=EmptyArt::Search/>
                        }.into_any(),
                        Some(Ok(res)) => {
                            let terms = run.get_untracked().map(|r| highlight_terms(&r.parsed)).unwrap_or_default();
                            let groups = q::group_by_channel(res.messages, |m| m.channel_id);
                            groups.into_iter().map(|(cid, msgs)| {
                                let terms = terms.clone();
                                view! { <ResultGroup channel=cid msgs=msgs terms=terms/> }
                            }).collect_view().into_any()
                        }
                    }
                }}
            </div>
            {move || match (st.result.get(), run.get()) {
                (Some(Ok(res)), Some(r)) if res.total > PAGE_SIZE => {
                    let pages = page_count(res.total, PAGE_SIZE);
                    let page = r.page;
                    view! {
                        <footer class="cm-pager">
                            <Button size=Size::Sm variant=Variant::Secondary disabled=Signal::derive(move || page == 0) on_click=move |_| fetch_page(ctx, page.saturating_sub(1))>{t!("cm.search.prev")}</Button>
                            <span class="faint">{t!("cm.search.page", page = page + 1, pages = pages)}</span>
                            <Button size=Size::Sm variant=Variant::Secondary disabled=Signal::derive(move || page + 1 >= pages) on_click=move |_| fetch_page(ctx, page + 1)>{t!("cm.search.next")}</Button>
                        </footer>
                    }.into_any()
                }
                _ => ().into_any(),
            }}
        </aside>
    }
}

#[component]
fn ResultGroup(channel: ChannelId, msgs: Vec<Message>, terms: Vec<String>) -> impl IntoView {
    let ctx = use_app();
    let name = ctx.peek(|s| {
        s.channel(channel)
            .map(|c| (c.name.clone(), c.kind.is_thread()))
    });
    let (label, thread) =
        name.unwrap_or_else(|| (t!("cm.search.unknown_channel").to_string(), false));
    view! {
        <section class="cm-result-group">
            <button class="cm-result-channel" on:click=move |_| nav::open_any_channel(ctx, channel)>
                <Icon name=if thread { IconName::Thread } else { IconName::Hash } class="icon-xs"/>
                <span>{label}</span>
            </button>
            {msgs.into_iter().map(|m| {
                let terms = terms.clone();
                view! { <ResultItem msg=m terms=terms/> }
            }).collect_view()}
        </section>
    }
}

/// A compact message card used by search, pins, the inbox and bookmarks.
#[component]
pub fn MessageCard(
    msg: Message,
    #[prop(optional)] terms: Vec<String>,
    #[prop(optional)] context: Option<String>,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    let ctx = use_app();
    let name = ctx.peek(|s| s.display_name(msg.guild_id, msg.author.id));
    let avatar = msg.author.avatar.as_ref().and_then(|a| media(&a.key));
    let today = crate::platform::local_now().date();
    let time = dates::message_time(dates::local(msg.created_at()), today);
    let guild = msg.guild_id;
    let text = match ctx.peek(|s| {
        let raw = match s.message_text(&msg) {
            miackalvin_client_core::store::MessageText::Plain(t) => t.to_string(),
            miackalvin_client_core::store::MessageText::Decrypted(b) => b.content.clone(),
            miackalvin_client_core::store::MessageText::Encrypted(_) => return None,
        };
        Some(readable_tokens(&raw, |tok| match tok {
            MentionToken::User(id) => id
                .parse::<UserId>()
                .ok()
                .map(|u| format!("@{}", s.display_name(guild, u))),
            MentionToken::Role(id) => id.parse::<miackalvin_proto::RoleId>().ok().and_then(|r| {
                s.guilds()
                    .find_map(|g| g.role(r).map(|r| format!("@{}", r.name)))
            }),
            MentionToken::Channel(id) => id
                .parse::<ChannelId>()
                .ok()
                .filter(|c| s.channel(*c).is_some())
                .map(|c| format!("#{}", s.channel_name(c))),
            MentionToken::Emoji(_) => None,
        }))
    }) {
        Some(t) => format::ellipsize(&t, 600),
        None => t!("cm.card.encrypted").to_string(),
    };
    let runs = highlight(&text, &terms);
    let extras =
        (!msg.attachments.is_empty()).then(|| t!("cm.card.attachments", n = msg.attachments.len()));
    view! {
        <div class="cm-card">
            {context.map(|c| view! { <div class="cm-card-context">{c}</div> })}
            <div class="row cm-card-head">
                <Avatar name=name.clone() src=avatar size=24 hue=format::hue_of(&msg.author.id.0)/>
                <strong class="ellipsis">{name}</strong>
                <time class="faint">{time}</time>
                <span class="grow"></span>
                {children.map(|c| c())}
            </div>
            <div class="cm-card-body">
                {runs.into_iter().map(|(s, hit)| if hit {
                    view! { <mark>{s}</mark> }.into_any()
                } else {
                    s.into_any()
                }).collect_view()}
                {extras.map(|e| view! { <div class="faint cm-card-extra"><Icon name=IconName::Paperclip class="icon-xs"/>{e}</div> })}
            </div>
        </div>
    }
}

#[component]
fn ResultItem(msg: Message, terms: Vec<String>) -> impl IntoView {
    let ctx = use_app();
    let (c, m) = (msg.channel_id, msg.id);
    view! {
        <div class="cm-result" role="button" tabindex="0"
            on:click=move |_| nav::jump_to_message(ctx, c, m)
            on:keydown=move |ev: web_sys::KeyboardEvent| if ev.key() == "Enter" { nav::jump_to_message(ctx, c, m) }
        >
            <MessageCard msg=msg terms=terms>
                <span class="cm-jump">{t!("cm.jump")}</span>
            </MessageCard>
        </div>
    }
}
