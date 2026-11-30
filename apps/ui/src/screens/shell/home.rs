//! Home: friends list with Online / All / Pending / Blocked / Add friend.

use super::media;
use crate::components::*;
use crate::logic::format::hue_of;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{Relationship, RelationshipKind, Status};
use miackalvin_proto::rest::{FriendRequest, SetRelationshipRequest};

#[component]
pub fn FriendsHome() -> impl IntoView {
    let ctx = use_app();
    let tab = ctx.ui.home_tab;
    let pending_count = move || {
        ctx.store(Slices::RELATIONSHIPS, |s| {
            s.relationships()
                .filter(|r| r.kind == RelationshipKind::IncomingRequest)
                .count() as u32
        })
    };
    let tabs = Signal::derive(move || {
        vec![
            TabItem::new("online", t!("home.online")),
            TabItem::new("all", t!("home.all")),
            TabItem::new("pending", t!("home.pending")).badge(pending_count()),
            TabItem::new("blocked", t!("home.blocked")),
            TabItem::new("add", t!("home.add_friend")).accent(),
        ]
    });
    view! {
        <section class="friends-home" aria-label=t!("shell.friends")>
            <header class="main-header">
                <IconButton icon=IconName::Menu label="Open navigation" class="mobile-only" on_click=move |_| ctx.ui.nav_open.set(true)/>
                <div class="channel-title"><Icon name=IconName::Users/><h1>{t!("shell.friends")}</h1></div>
                <div style="width:1px;height:24px;background:var(--border);margin:0 8px"></div>
                <Tabs tabs=tabs selected=tab on_select=move |id| tab.set(id) flat=true label="Friends"/>
            </header>
            <div class="friends-body">
                {move || match tab.get() {
                    "add" => view! { <AddFriend/> }.into_any(),
                    t => view! { <FriendList tab=t/> }.into_any(),
                }}
            </div>
        </section>
    }
}

#[component]
fn FriendList(tab: &'static str) -> impl IntoView {
    let ctx = use_app();
    let list = move || {
        ctx.store(
            Slices::RELATIONSHIPS | Slices::PRESENCES | Slices::USERS,
            |s| {
                let mut v: Vec<Relationship> = s
                    .relationships()
                    .filter(|r| match tab {
                        "online" => {
                            r.kind == RelationshipKind::Friend
                                && s.status(r.user.id) != Status::Offline
                        }
                        "all" => r.kind == RelationshipKind::Friend,
                        "pending" => matches!(
                            r.kind,
                            RelationshipKind::IncomingRequest | RelationshipKind::OutgoingRequest
                        ),
                        "blocked" => r.kind == RelationshipKind::Blocked,
                        _ => false,
                    })
                    .cloned()
                    .collect();
                v.sort_by_key(|r| r.user.shown_name().to_lowercase());
                v
            },
        )
    };
    let (empty_title, art) = match tab {
        "online" => (t!("home.empty.online"), EmptyArt::Friends),
        "all" => (t!("home.empty.all"), EmptyArt::Friends),
        "pending" => (t!("home.empty.pending"), EmptyArt::Friends),
        _ => (t!("home.empty.blocked"), EmptyArt::Search),
    };
    move || {
        let items = list();
        if items.is_empty() {
            return view! {
                <EmptyState title=empty_title.to_string() art=art>
                    <Button variant=Variant::Primary icon=IconName::UserPlus on_click=move |_| ctx.ui.home_tab.set("add")>{t!("home.add_friend")}</Button>
                </EmptyState>
            }
            .into_any();
        }
        let count = items.len();
        view! {
            <h4 style="margin:8px 8px 12px">{format!("{} — {count}", tab.to_uppercase())}</h4>
            {items.into_iter().map(|r| view! { <FriendRow rel=r/> }).collect_view()}
        }
        .into_any()
    }
}

#[component]
fn FriendRow(rel: Relationship) -> impl IntoView {
    let ctx = use_app();
    let user = rel.user.clone();
    let uid = user.id;
    let status = move || ctx.store(Slices::PRESENCES, |s| s.status(uid));
    let custom = move || {
        ctx.store(Slices::PRESENCES, |s| {
            s.presence(uid)
                .and_then(|p| p.custom_status.as_ref().and_then(|c| c.text.clone()))
        })
    };
    let remove = move || {
        ctx.spawn("Couldn't update relationship", move |c| async move {
            c.http().remove_relationship(uid).await?;
            c.store().apply(&Event::RelationshipRemove { user_id: uid });
            Ok(())
        })
    };
    let accept = move || {
        ctx.spawn("Couldn't accept request", move |c| async move {
            c.http()
                .set_relationship(
                    uid,
                    &SetRelationshipRequest {
                        kind: RelationshipKind::Friend,
                    },
                )
                .await
        })
    };
    let kind = rel.kind;
    let sub = move || match kind {
        RelationshipKind::IncomingRequest => t!("home.incoming").to_string(),
        RelationshipKind::OutgoingRequest => t!("home.outgoing").to_string(),
        RelationshipKind::Blocked => t!("home.blocked").to_string(),
        RelationshipKind::Friend => {
            custom().unwrap_or_else(|| crate::components::status_label(status()).to_string())
        }
    };
    let avatar = user.avatar.as_ref().and_then(|a| media(&a.key));
    view! {
        <div class="friend-row">
            <Avatar name=user.shown_name().to_string() src=avatar size=36 status=Some(status()) hue=hue_of(&uid.0)/>
            <div class="names grow">
                <div class="display">{user.shown_name().to_string()} <span class="faint" style="font-weight:500">" @"{user.username.clone()}</span></div>
                <div class="sub">{sub}</div>
            </div>
            <div class="actions">
                {match kind {
                    RelationshipKind::Friend => view! {
                        <IconButton icon=IconName::Message label=t!("user.message") on_click=move |_| ctx.open_dm(uid)/>
                        <IconButton icon=IconName::X label=t!("home.remove") danger=true on_click=move |_| remove()/>
                    }.into_any(),
                    RelationshipKind::IncomingRequest => view! {
                        <IconButton icon=IconName::Check label=t!("home.accept") on_click=move |_| accept()/>
                        <IconButton icon=IconName::X label=t!("home.decline") danger=true on_click=move |_| remove()/>
                    }.into_any(),
                    RelationshipKind::OutgoingRequest => view! {
                        <IconButton icon=IconName::X label=t!("home.cancel") on_click=move |_| remove()/>
                    }.into_any(),
                    RelationshipKind::Blocked => view! {
                        <Button size=Size::Sm variant=Variant::Secondary on_click=move |_| remove()>{t!("home.unblock")}</Button>
                    }.into_any(),
                }}
            </div>
        </div>
    }
}

#[component]
fn AddFriend() -> impl IntoView {
    let ctx = use_app();
    let name = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let result = RwSignal::new(None::<Result<String, String>>);
    let submit = move || {
        let username = name
            .get_untracked()
            .trim()
            .trim_start_matches('@')
            .to_lowercase();
        if username.is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        if let Some(c) = ctx.client() {
            leptos::task::spawn_local(async move {
                let r = c
                    .http()
                    .send_friend_request(&FriendRequest {
                        username: username.clone(),
                    })
                    .await;
                busy.set(false);
                result.set(Some(match r {
                    Ok(()) => {
                        name.set(String::new());
                        Ok(t!("home.add_friend.sent", name = username))
                    }
                    Err(e) => Err(e.user_message()),
                }));
            });
        }
    };
    view! {
        <div class="add-friend">
            <h2>{t!("home.add_friend.title")}</h2>
            <p class="muted">{t!("home.add_friend.body")}</p>
            <form on:submit=move |ev| { ev.prevent_default(); submit(); }>
                <input
                    aria-label=t!("auth.username")
                    placeholder="username"
                    autocomplete="off"
                    prop:value=move || name.get()
                    on:input=move |ev| { result.set(None); name.set(event_target_value(&ev)); }
                />
                <Button submit=true size=Size::Sm loading=busy disabled=Signal::derive(move || name.get().trim().is_empty())>
                    {t!("home.add_friend.send")}
                </Button>
            </form>
            {move || result.get().map(|r| match r {
                Ok(m) => view! { <p style="color:var(--success);font-size:.9rem">{m}</p> }.into_any(),
                Err(e) => view! { <p class="field-error">{e}</p> }.into_any(),
            })}
            <EmptyState title="Miackalvin is better with friends".to_string() art=EmptyArt::Friends/>
        </div>
    }
}
