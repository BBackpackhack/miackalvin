//! Create-channel dialog: kind picker (text, voice, announcement, forum with
//! tags, stage, or a category), E2EE opt-in for text / voice with an
//! explanation, parent category, and "private" mode that turns a role
//! selection into permission overwrites.

use super::tags::{TagEditor, TagRow, tags_to_new};
use crate::components::*;
use crate::screens::admin::kit::{RoleChips, guild_channels, my_actor};
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_proto::models::ChannelKind;
use miackalvin_proto::permissions::{OverwriteTarget, PermissionOverwrite, Permissions};
use miackalvin_proto::rest::CreateChannelRequest;
use miackalvin_proto::{ChannelId, GuildId, RoleId, UserId, limits, validate};

pub const KINDS: &[(ChannelKind, IconName, &str, &str)] = &[
    (
        ChannelKind::Text,
        IconName::Hash,
        "Text",
        "Send messages, images, GIFs, polls and files.",
    ),
    (
        ChannelKind::Voice,
        IconName::Volume,
        "Voice",
        "Hang out with voice, video and screen share.",
    ),
    (
        ChannelKind::Announcement,
        IconName::Megaphone,
        "Announcement",
        "Important updates other servers can follow.",
    ),
    (
        ChannelKind::Forum,
        IconName::Forum,
        "Forum",
        "Organised posts with tags — great for help and ideas.",
    ),
    (
        ChannelKind::Stage,
        IconName::Stage,
        "Stage",
        "Events with speakers and an audience.",
    ),
];

/// Overwrites for a private channel visible to `roles` (and `me`, if the
/// creator would otherwise lock themselves out).
pub fn private_overwrites(
    guild: GuildId,
    kind: ChannelKind,
    roles: &[RoleId],
    me: Option<UserId>,
) -> Vec<PermissionOverwrite> {
    let see = if kind.is_voice() {
        Permissions::VIEW_CHANNEL | Permissions::CONNECT
    } else {
        Permissions::VIEW_CHANNEL
    };
    let mut v = vec![PermissionOverwrite {
        target: OverwriteTarget::Role(guild.everyone_role()),
        allow: Permissions::empty(),
        deny: see,
    }];
    v.extend(
        roles
            .iter()
            .filter(|r| !r.is_everyone_of(guild))
            .map(|r| PermissionOverwrite {
                target: OverwriteTarget::Role(*r),
                allow: see,
                deny: Permissions::empty(),
            }),
    );
    if let Some(u) = me {
        v.push(PermissionOverwrite {
            target: OverwriteTarget::Member(u),
            allow: see,
            deny: Permissions::empty(),
        });
    }
    v
}

#[component]
pub fn CreateChannelModal(
    guild: GuildId,
    parent: Option<ChannelId>,
    category: bool,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let kind = RwSignal::new(if category {
        ChannelKind::Category
    } else {
        ChannelKind::Text
    });
    let name = RwSignal::new(String::new());
    let e2ee = RwSignal::new(false);
    let private = RwSignal::new(false);
    let roles = RwSignal::new(Vec::<RoleId>::new());
    let parent_sel = RwSignal::new(parent);
    let tags = RwSignal::new(Vec::<TagRow>::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let actor = Signal::derive(move || my_actor(ctx, guild));
    let can_roles = Signal::derive(move || {
        actor
            .get()
            .is_some_and(|a| a.is_admin() || a.has(Permissions::MANAGE_ROLES))
    });
    let shown_name = move || {
        let n = name.get();
        match kind.get() {
            ChannelKind::Text | ChannelKind::Announcement | ChannelKind::Forum => {
                validate::normalize_channel_name(&n)
            }
            _ => n.trim().to_string(),
        }
    };
    let categories = move || {
        guild_channels(ctx, guild)
            .into_iter()
            .filter(|c| c.kind == ChannelKind::Category)
            .collect::<Vec<_>>()
    };
    let submit = move |_| {
        let k = kind.get_untracked();
        let n = shown_name();
        if let Err(e) = validate::display_text(&n, 1, limits::CHANNEL_NAME_MAX) {
            error.set(Some(format!("Name {e}.")));
            return;
        }
        let overwrites = if private.get_untracked() {
            let a = actor.get_untracked();
            let me = a.as_ref().filter(|a| !a.is_admin()).map(|a| a.user_id);
            private_overwrites(guild, k, &roles.get_untracked(), me)
        } else {
            vec![]
        };
        let req = CreateChannelRequest {
            name: n,
            kind: k,
            topic: None,
            parent_id: if k == ChannelKind::Category {
                None
            } else {
                parent_sel.get_untracked()
            },
            position: None,
            nsfw: false,
            e2ee: matches!(k, ChannelKind::Text | ChannelKind::Voice) && e2ee.get_untracked(),
            overwrites,
            bitrate: None,
            user_limit: None,
            slowmode_secs: 0,
            available_tags: if k == ChannelKind::Forum {
                tags_to_new(&tags.get_untracked())
            } else {
                vec![]
            },
        };
        busy.set(true);
        error.set(None);
        ctx.spawn("Couldn't create channel", move |c| async move {
            let r = c.http().create_channel(guild, &req).await;
            busy.set(false);
            match r {
                Ok(ch) => {
                    c.store()
                        .apply(&miackalvin_proto::gateway::Event::ChannelCreate(ch.clone()));
                    on_close.run(());
                    if ch.kind.is_text() && !ch.kind.is_voice() {
                        ctx.open_channel(ch.id);
                    }
                }
                Err(e) => error.set(Some(e.user_message())),
            }
            Ok(())
        });
    };
    let title = if category {
        t!("cs.create_category")
    } else {
        t!("cs.create_channel")
    };
    view! {
        <Modal on_close=on_close size=ModalSize::Md title=title.to_string() sticky=true>
            <form class="modal-body col create-channel" on:submit=move |ev| { ev.prevent_default(); submit(()); }>
                {(!category).then(|| view! {
                    <div class="field">
                        <span class="field-label">{t!("cs.kind")}</span>
                        <div class="kind-list" role="radiogroup" aria-label=t!("cs.kind")>
                            {KINDS.iter().map(|(k, icon, label, desc)| {
                                let k = *k;
                                view! {
                                    <button type="button" class="kind-option" role="radio"
                                        aria-checked=move || if kind.get() == k { "true" } else { "false" }
                                        on:click=move |_| kind.set(k)>
                                        <span class="k-icon"><Icon name=*icon/></span>
                                        <span class="grow col" style="gap:2px;align-items:flex-start"><b>{*label}</b><span class="faint">{*desc}</span></span>
                                        <span class="k-radio" aria-hidden="true"></span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    </div>
                })}
                <div class="field">
                    <label class="field-label" for="new-channel-name">{if category { t!("cs.category_name") } else { t!("cs.channel_name") }}</label>
                    <div class="input-wrap">
                        {move || {
                            let ic = match kind.get() {
                                ChannelKind::Category => IconName::Folder,
                                k => KINDS.iter().find(|x| x.0 == k).map_or(IconName::Hash, |x| x.1),
                            };
                            view! { <Icon name=ic class="icon-sm"/> }
                        }}
                        <input id="new-channel-name" class="input" maxlength=limits::CHANNEL_NAME_MAX.to_string() autofocus=true
                            placeholder=if category { "New category" } else { "new-channel" }
                            prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/>
                    </div>
                    <Show when=move || { let n = name.get(); !n.is_empty() && shown_name() != n }>
                        <div class="field-hint">{move || format!("Will be created as “{}”", shown_name())}</div>
                    </Show>
                </div>
                {(!category).then(|| view! {
                    <Select label=t!("cs.parent")
                        value=Signal::derive(move || parent_sel.get().map(|c| c.to_string()).unwrap_or_default())
                        options={
                            let mut v = vec![(String::new(), t!("cs.no_category").to_string())];
                            v.extend(categories().into_iter().map(|c| (c.id.to_string(), c.name)));
                            v
                        }
                        on_change=move |v: String| parent_sel.set(uuid::Uuid::parse_str(&v).ok().map(ChannelId))/>
                })}
                <Show when=move || kind.get() == ChannelKind::Forum>
                    <TagEditor tags=tags/>
                </Show>
                <Show when=move || matches!(kind.get(), ChannelKind::Text | ChannelKind::Voice)>
                    <div class="card e2ee-card">
                        <SwitchRow title=t!("cs.e2ee") description=t!("cs.e2ee.body")
                            checked=Signal::derive(move || e2ee.get()) on_toggle=move |v| e2ee.set(v)/>
                        <Show when=move || e2ee.get()>
                            <ul class="e2ee-notes">
                                <li><Icon name=IconName::Lock class="icon-xs"/>{t!("cs.e2ee.note1")}</li>
                                <li><Icon name=IconName::Alert class="icon-xs"/>{t!("cs.e2ee.note2")}</li>
                                <li><Icon name=IconName::Info class="icon-xs"/>{t!("cs.e2ee.note3")}</li>
                            </ul>
                        </Show>
                    </div>
                </Show>
                <div class="card">
                    <SwitchRow title=if category { t!("cs.private_category") } else { t!("cs.private") } description=t!("cs.private.body")
                        disabled=Signal::derive(move || !can_roles.get())
                        checked=Signal::derive(move || private.get()) on_toggle=move |v| private.set(v)/>
                    <Show when=move || !can_roles.get()>
                        <p class="perm-lock"><Icon name=IconName::Lock class="icon-xs"/>{t!("cs.private.need_roles")}</p>
                    </Show>
                    <Show when=move || private.get()>
                        <RoleChips guild=guild selected=roles label=t!("cs.private.roles")/>
                    </Show>
                </div>
                {move || error.get().map(|e| view! { <div class="form-error" role="alert">{e}</div> })}
                <div class="modal-footer" style="margin:0 -20px -20px">
                    <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                    <Button submit=true loading=busy>{title}</Button>
                </div>
            </form>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_channel_overwrites() {
        let g = GuildId::new();
        let r = RoleId::new();
        let me = UserId::new();
        let v = private_overwrites(g, ChannelKind::Voice, &[r, g.everyone_role()], Some(me));
        assert_eq!(v.len(), 3, "everyone deny, role allow, creator allow");
        assert_eq!(v[0].target, OverwriteTarget::Role(g.everyone_role()));
        assert!(
            v[0].deny
                .contains(Permissions::VIEW_CHANNEL | Permissions::CONNECT)
        );
        assert_eq!(v[1].allow, Permissions::VIEW_CHANNEL | Permissions::CONNECT);
        assert_eq!(v[2].target, OverwriteTarget::Member(me));
        let t = private_overwrites(g, ChannelKind::Text, &[r], None);
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].allow, Permissions::VIEW_CHANNEL);
    }
}
