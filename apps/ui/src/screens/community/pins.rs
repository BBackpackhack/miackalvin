//! Pinned messages popout (chat header): list, jump, unpin.

use super::nav;
use super::search::MessageCard;
use crate::components::*;
use crate::state::use_app;
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_proto::models::Message;
use miackalvin_proto::{ChannelId, Permissions};

#[component]
pub fn PinsPopout(channel: ChannelId) -> impl IntoView {
    let ctx = use_app();
    let pins = RwSignal::new(None::<Result<Vec<Message>, String>>);
    let can_unpin = move || {
        ctx.store(Slices::CHANNELS | Slices::ROLES | Slices::GUILDS, |s| {
            s.channel_permissions(channel)
                .intersects(Permissions::PIN_MESSAGES | Permissions::MANAGE_MESSAGES)
        })
    };
    // (Re)load on open and whenever CHANNEL_PINS_UPDATE arrives.
    let last_pin = Memo::new(move |_| ctx.store(Slices::CHANNELS, |s| s.last_pin_at(channel)));
    Effect::new(move |_| {
        last_pin.track();
        if let Some(c) = ctx.client() {
            leptos::task::spawn_local(async move {
                pins.set(Some(
                    c.http().pins(channel).await.map_err(|e| e.user_message()),
                ));
            });
        }
    });
    let unpin = move |id| {
        ctx.spawn("Couldn't unpin message", move |c| async move {
            c.http().unpin(channel, id).await?;
            pins.update(|p| {
                if let Some(Ok(list)) = p {
                    list.retain(|m| m.id != id);
                }
            });
            Ok(())
        })
    };
    view! {
        <div class="side-panel cm-pins" role="dialog" aria-label=t!("chat.pins")>
            <header>
                <Icon name=IconName::Pin class="icon-sm"/>
                <h3 style="margin-left:8px">{t!("chat.pins")}</h3>
                <IconButton icon=IconName::X label=t!("common.close") small=true on_click=move |_| ctx.ui.pins_open.set(false)/>
            </header>
            <div class="panel-body">
                {move || match pins.get() {
                    None => view! { <div class="history-loading"><Spinner/></div> }.into_any(),
                    Some(Err(e)) => view! { <div class="form-error">{e}</div> }.into_any(),
                    Some(Ok(list)) if list.is_empty() => view! {
                        <EmptyState title=t!("chat.no_pins").to_string() body=t!("cm.pins.empty_body") art=EmptyArt::Pins/>
                    }.into_any(),
                    Some(Ok(list)) => {
                        let manage = can_unpin();
                        list.into_iter().map(|m| {
                            let id = m.id;
                            view! {
                                <div class="cm-pin">
                                    <MessageCard msg=m>
                                        <span class="cm-card-actions">
                                            <Button size=Size::Sm variant=Variant::Ghost on_click=move |_| {
                                                ctx.ui.pins_open.set(false);
                                                nav::jump_to_message(ctx, channel, id);
                                            }>{t!("cm.jump")}</Button>
                                            {manage.then(|| view! {
                                                <IconButton icon=IconName::X label=t!("cm.pins.unpin") small=true on_click=move |_| unpin(id)/>
                                            })}
                                        </span>
                                    </MessageCard>
                                </div>
                            }
                        }).collect_view().into_any()
                    }
                }}
            </div>
        </div>
    }
}
