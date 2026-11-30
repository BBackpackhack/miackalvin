//! GIF picker (favourites = personal library, server library, trending /
//! search through the instance proxy) and the inline GIF shown for GIF
//! messages. See `logic::composer::gif` for the wire format.

use super::icons::{XIcon, XIconName};
use super::upload_data;
use crate::components::*;
use crate::logic::composer::gif as gifs;
use crate::state::{AppCtx, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_client_core::{UploadData, UploadFile};
use miackalvin_proto::models::{Gif, GifOwner};
use miackalvin_proto::rest::{CreateGifRequest, GifSearchQuery, GifSearchResponse, UploadKind};
use miackalvin_proto::{ChannelId, GifId, GuildId, Permissions, limits};
use wasm_bindgen::JsCast;

#[derive(Clone, Debug, PartialEq)]
struct Item {
    /// Library id (personal or server GIF).
    id: Option<GifId>,
    mine: bool,
    url: String,
    still: Option<String>,
    title: String,
    width: u32,
    height: u32,
}

fn abs(ctx: &AppCtx, path: &str) -> String {
    let base = ctx
        .client()
        .map(|c| c.http().base_url().to_string())
        .unwrap_or_default();
    gifs::absolute(&base, &crate::platform::origin(), path)
}

/// Absolute media URL for a storage key (safe outside the reactive owner).
fn media_abs(ctx: &AppCtx, key: &str) -> String {
    let rel = ctx
        .client()
        .map(|c| c.http().media_url(key))
        .unwrap_or_default();
    abs(ctx, &rel)
}

fn from_library(ctx: &AppCtx, g: &Gif, me: Option<miackalvin_proto::UserId>) -> Item {
    Item {
        id: Some(g.id),
        mine: matches!(g.owner, GifOwner::User(u) if Some(u) == me),
        url: media_abs(ctx, &g.key),
        still: (!g.preview_key.is_empty()).then(|| media_abs(ctx, &g.preview_key)),
        title: g.title.clone(),
        width: g.width,
        height: g.height,
    }
}

fn items_of(ctx: &AppCtx, r: GifSearchResponse, external: bool) -> Vec<Item> {
    let me = ctx.peek(|s| s.my_user_id());
    let mut out: Vec<Item> = r.library.iter().map(|g| from_library(ctx, g, me)).collect();
    if external {
        out.extend(r.external.into_iter().map(|e| Item {
            id: None,
            mine: false,
            url: abs(ctx, &e.url),
            still: None,
            title: e.title,
            width: e.width,
            height: e.height,
        }));
    }
    out
}

/// Should GIFs animate without hovering?
pub fn autoplay(ctx: &AppCtx) -> bool {
    let setting = ctx.store(Slices::SETTINGS, |s| s.settings().autoplay_gifs);
    let reduced =
        ctx.appearance.with(|a| a.reduced_motion) || crate::platform::prefers_reduced_motion();
    gifs::autoplay(setting, reduced)
}

/// An animated image that can be paused: shows `still` (or a frozen first
/// frame drawn to a canvas) unless `playing`.
#[component]
pub fn GifImage(
    src: String,
    #[prop(default = None)] still: Option<String>,
    #[prop(optional)] alt: String,
    #[prop(optional)] width: u32,
    #[prop(optional)] height: u32,
    #[prop(into)] playing: Signal<bool>,
) -> impl IntoView {
    let canvas = NodeRef::<leptos::html::Canvas>::new();
    let w = (width > 0).then(|| width.to_string());
    let h = (height > 0).then(|| height.to_string());
    let has_still = still.is_some();
    let src2 = src.clone();
    let draw = move |ev: web_sys::Event| {
        let Some(img) = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlImageElement>().ok())
        else {
            return;
        };
        let Some(c) = canvas.get_untracked() else {
            return;
        };
        let (iw, ih) = (img.natural_width().max(1), img.natural_height().max(1));
        c.set_width(iw);
        c.set_height(ih);
        if let Ok(Some(ctx2d)) = c.get_context("2d")
            && let Ok(ctx2d) = ctx2d.dyn_into::<web_sys::CanvasRenderingContext2d>()
        {
            let _ = ctx2d.draw_image_with_html_image_element(&img, 0.0, 0.0);
        }
    };
    view! {
        <span class=move || if playing.get() { "xg-media playing" } else { "xg-media" }>
            {match still {
                Some(s) => view! { <img class="xg-still" src=s alt=alt.clone() width=w.clone() height=h.clone() loading="lazy" draggable="false"/> }.into_any(),
                None => view! { <canvas class="xg-still" node_ref=canvas aria-hidden="true"></canvas> }.into_any(),
            }}
            <Show when=move || playing.get()>
                <img class="xg-anim" src=src.clone() alt=alt.clone() width=w.clone() height=h.clone() loading="lazy" draggable="false"/>
            </Show>
            {(!has_still).then(|| view! {
                <img class="xg-loader" src=src2.clone() alt="" aria-hidden="true" on:load=draw/>
            })}
            <Show when=move || !playing.get()>
                <span class="xg-badge" aria-hidden="true">"GIF"</span>
            </Show>
        </span>
    }
}

/// Inline GIF for a GIF message, or `None` if `content` isn't one.
pub fn gif_message_view(content: &str) -> Option<AnyView> {
    let ctx = use_context::<AppCtx>()?;
    let base = ctx
        .client()
        .map(|c| c.http().base_url().to_string())
        .unwrap_or_default();
    let origin = crate::platform::origin();
    let g = gifs::parse_message(content, &[&base, &origin])?;
    Some(view! { <GifEmbed url=g.url still=g.still/> }.into_any())
}

#[component]
fn GifEmbed(url: String, still: Option<String>) -> impl IntoView {
    let ctx = use_app();
    let hover = RwSignal::new(false);
    let auto = move || autoplay(&ctx);
    let open = url.clone();
    view! {
        <button
            type="button"
            class="xg-embed"
            aria-label=t!("composer.gif.open")
            on:mouseenter=move |_| hover.set(true)
            on:mouseleave=move |_| hover.set(false)
            on:focus=move |_| hover.set(true)
            on:blur=move |_| hover.set(false)
            on:click=move |_| ctx.ui.lightbox.set(Some(open.clone()))
        >
            <GifImage src=url still=still playing=Signal::derive(move || auto() || hover.get())/>
        </button>
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Favorites,
    Server,
    Search,
}

async fn upload_gif(
    ctx: AppCtx,
    data: UploadData,
    filename: String,
    content_type: String,
    guild: Option<GuildId>,
) -> Result<Gif, String> {
    let c = ctx.client().ok_or_else(|| "offline".to_string())?;
    let up = c
        .http()
        .upload(
            UploadKind::Gif,
            UploadFile {
                filename: filename.clone(),
                content_type,
                data,
            },
        )
        .await
        .map_err(|e| e.user_message())?;
    let req = CreateGifRequest {
        upload_id: up.upload_id,
        title: gifs::title_from_filename(&filename),
        tags: vec![],
    };
    match guild {
        Some(g) => c.http().create_guild_gif(g, &req).await,
        None => c.http().create_my_gif(&req).await,
    }
    .map_err(|e| e.user_message())
}

#[component]
pub fn GifPicker(channel: ChannelId, #[prop(into)] on_pick: Callback<String>) -> impl IntoView {
    let ctx = use_app();
    let guild = ctx.peek(|s| s.channel(channel).and_then(|c| c.guild_id));
    let can_upload_guild = guild.is_some_and(|g| {
        ctx.peek(|s| {
            s.guild_permissions(g)
                .intersects(Permissions::CREATE_EXPRESSIONS | Permissions::MANAGE_EXPRESSIONS)
        })
    });
    let external = ctx.peek(|s| s.instance().is_some_and(|i| i.gif_provider_enabled));
    let tab = RwSignal::new(Tab::Search);
    let query = RwSignal::new(String::new());
    let items = RwSignal::new(None::<Result<Vec<Item>, String>>);
    let reload = RwSignal::new(0u32);
    let hovered = RwSignal::new(None::<usize>);
    let busy = RwSignal::new(false);
    let file_input = NodeRef::<leptos::html::Input>::new();
    let auto = move || autoplay(&ctx);
    let seq = StoredValue::new(0u32);

    Effect::new(move |_| {
        let t = tab.get();
        let q = query.get();
        reload.track();
        let Some(c) = ctx.client() else { return };
        seq.update_value(|s| *s += 1);
        let my = seq.get_value();
        items.set(None);
        leptos::task::spawn_local(async move {
            if t == Tab::Search && !q.trim().is_empty() {
                // Debounce typing.
                gloo_timers::future::TimeoutFuture::new(300).await;
                if seq.try_get_value() != Some(my) {
                    return;
                }
            }
            let me = ctx.peek(|s| s.my_user_id());
            let r: Result<Vec<Item>, String> = match t {
                Tab::Favorites => c
                    .http()
                    .my_gifs()
                    .await
                    .map(|l| l.iter().map(|g| from_library(&ctx, g, me)).collect()),
                Tab::Server => match guild {
                    Some(g) => c
                        .http()
                        .guild_gifs(g)
                        .await
                        .map(|l| l.iter().map(|x| from_library(&ctx, x, me)).collect()),
                    None => Ok(vec![]),
                },
                Tab::Search => {
                    let r = if q.trim().is_empty() {
                        c.http().gif_trending().await
                    } else {
                        c.http()
                            .gif_search(&GifSearchQuery {
                                q: Some(q.trim().to_string()),
                                guild_id: guild,
                                limit: Some(40),
                            })
                            .await
                    };
                    r.map(|r| items_of(&ctx, r, external))
                }
            }
            .map_err(|e| e.user_message());
            if seq.try_get_value() == Some(my) {
                let _ = items.try_set(Some(r));
            }
        });
    });

    let add_to_mine = move |it: Item| {
        busy.set(true);
        leptos::task::spawn_local(async move {
            let r = match crate::platform::fetch_bytes(&it.url).await {
                Some(bytes) if bytes.len() <= limits::GIF_MAX_BYTES => {
                    let name = format!(
                        "{}.gif",
                        if it.title.is_empty() {
                            "gif"
                        } else {
                            &it.title
                        }
                    );
                    upload_gif(
                        ctx,
                        UploadData::Bytes(bytes),
                        name,
                        "image/gif".into(),
                        None,
                    )
                    .await
                }
                Some(_) => Err(t!("composer.gif.too_large").to_string()),
                None => Err(t!("common.error").to_string()),
            };
            match r {
                Ok(_) => ctx.toaster.success(t!("composer.gif.added")),
                Err(e) => ctx.toaster.error(t!("composer.gif.add_failed"), e),
            }
            let _ = busy.try_set(false);
        });
    };
    let remove = move |id: GifId| {
        ctx.spawn("Couldn't remove GIF", move |c| async move {
            c.http().delete_gif(id).await?;
            let _ = reload.try_update(|n| *n += 1);
            Ok(())
        });
    };

    let tabs = move || {
        let mut v = vec![(Tab::Favorites, t!("composer.gif.favorites"))];
        if guild.is_some() {
            v.push((Tab::Server, t!("composer.gif.server")));
        }
        v.push((
            Tab::Search,
            if external {
                t!("composer.gif.trending")
            } else {
                t!("composer.gif.recent")
            },
        ));
        v
    };

    view! {
        <div class="xp-gifs" role="dialog" aria-label=t!("composer.gif.title")>
            <div class="xp-top">
                <label class="xp-search">
                    <XIcon name=XIconName::Search class="icon-sm"/>
                    <input
                        type="search"
                        placeholder=if external { t!("composer.gif.search_web") } else { t!("composer.gif.search") }
                        aria-label=t!("composer.gif.search")
                        prop:value=move || query.get()
                        on:input=move |ev| {
                            query.set(event_target_value(&ev));
                            tab.set(Tab::Search);
                        }
                    />
                </label>
                {move || {
                    let t = tab.get();
                    let show = t == Tab::Favorites || (t == Tab::Server && can_upload_guild);
                    show.then(|| view! {
                        <button type="button" class="btn btn-secondary btn-sm xg-upload" disabled=move || busy.get()
                            on:click=move |_| if let Some(i) = file_input.get_untracked() { i.click() }>
                            <XIcon name=XIconName::Upload class="icon-sm"/>{t!("composer.gif.upload")}
                        </button>
                    })
                }}
                <input type="file" accept="image/gif,image/webp,image/png" node_ref=file_input style="display:none"
                    on:change=move |ev| {
                        let input: web_sys::HtmlInputElement = event_target(&ev);
                        let Some(f) = input.files().and_then(|l| l.get(0)) else { return };
                        input.set_value("");
                        if f.size() as usize > limits::GIF_MAX_BYTES {
                            ctx.toaster.error(t!("composer.gif.add_failed"), t!("composer.gif.too_large"));
                            return;
                        }
                        let to_guild = if tab.get_untracked() == Tab::Server { guild } else { None };
                        busy.set(true);
                        let data = upload_data(f.unchecked_ref());
                        let (name, ct) = (f.name(), f.type_());
                        leptos::task::spawn_local(async move {
                            match upload_gif(ctx, data, name, ct, to_guild).await {
                                Ok(_) => { ctx.toaster.success(t!("composer.gif.added")); let _ = reload.try_update(|n| *n += 1); }
                                Err(e) => ctx.toaster.error(t!("composer.gif.add_failed"), e),
                            }
                            let _ = busy.try_set(false);
                        });
                    }
                />
            </div>
            <div class="xg-tabs" role="tablist" aria-label=t!("composer.gif.title")>
                {move || tabs().into_iter().map(|(id, label)| view! {
                    <button type="button" role="tab" class="xg-tab" aria-selected=move || if tab.get() == id { "true" } else { "false" }
                        on:click=move |_| { if id != Tab::Search { query.set(String::new()); } tab.set(id); }>{label}</button>
                }).collect_view()}
            </div>
            <div class="xp-grid xg-grid">
                {move || match items.get() {
                    None => view! { <div class="xp-empty"><Spinner/></div> }.into_any(),
                    Some(Err(e)) => view! { <div class="xp-empty">{e}</div> }.into_any(),
                    Some(Ok(list)) if list.is_empty() => view! {
                        <div class="xp-empty">
                            <XIcon name=XIconName::Gif class="icon-lg"/>
                            <p>{match tab.get_untracked() {
                                Tab::Favorites => t!("composer.gif.no_favorites"),
                                Tab::Server => t!("composer.gif.no_server"),
                                Tab::Search => t!("composer.gif.no_results"),
                            }}</p>
                        </div>
                    }.into_any(),
                    Some(Ok(list)) => view! {
                        <div class="xg-cols">
                            {list.into_iter().enumerate().map(|(i, it)| {
                                let pick_url = it.url.clone();
                                let it2 = it.clone();
                                let ratio = if it.width > 0 && it.height > 0 { format!("aspect-ratio:{}/{}", it.width, it.height) } else { String::new() };
                                let title = if it.title.is_empty() { "GIF".to_string() } else { it.title.clone() };
                                view! {
                                    <div class="xg-item" style=ratio
                                        on:mouseenter=move |_| hovered.set(Some(i))
                                        on:mouseleave=move |_| hovered.set(None)
                                    >
                                        <button type="button" class="xg-pick" aria-label=title.clone() title=title.clone()
                                            on:focus=move |_| hovered.set(Some(i))
                                            on:click=move |_| on_pick.run(pick_url.clone())>
                                            <GifImage src=it.url.clone() still=it.still.clone()
                                                playing=Signal::derive(move || auto() || hovered.get() == Some(i))/>
                                        </button>
                                        {if it.mine {
                                            it.id.map(|id| view! {
                                                <button type="button" class="xg-star active" aria-label=t!("composer.gif.remove") data-tooltip=t!("composer.gif.remove")
                                                    on:click=move |_| remove(id)><XIcon name=XIconName::Star class="icon-sm"/></button>
                                            }.into_any())
                                        } else {
                                            Some(view! {
                                                <button type="button" class="xg-star" aria-label=t!("composer.gif.add") data-tooltip=t!("composer.gif.add")
                                                    disabled=move || busy.get()
                                                    on:click=move |_| add_to_mine(it2.clone())><XIcon name=XIconName::Star class="icon-sm"/></button>
                                            }.into_any())
                                        }}
                                    </div>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any(),
                }}
            </div>
        </div>
    }
}
