//! Message content rendering.
//!
//! [`render_markdown`] is the single entry point used by the chat view. Until
//! `miackalvin-markdown` is merged it renders the interim token stream from
//! [`tokens`] (plain text, line breaks, mentions, custom emoji, links);
//! swapping in the real parser only touches this module.
//!
//! No raw HTML is ever produced: everything is built as Leptos nodes, and
//! only http(s) URLs become links.

pub mod tokens;

use crate::state::{AppCtx, Popout};
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use tokens::{Token, safe_url, tokenize};

/// Render message markdown. Must be called inside the app context.
pub fn render_markdown(content: &str) -> AnyView {
    let toks = tokenize(content);
    let jumbo = tokens::is_emoji_only(&toks);
    let ctx = use_context::<AppCtx>();
    let nodes = toks
        .into_iter()
        .map(|t| render_token(t, ctx))
        .collect_view();
    if jumbo {
        view! { <span class="jumbo-wrap" data-jumbo="true">{nodes}</span> }.into_any()
    } else {
        nodes.into_any()
    }
}

/// Whether content should use the large emoji style.
pub fn is_jumbo(content: &str) -> bool {
    tokens::is_emoji_only(&tokenize(content))
}

fn render_token(t: Token, ctx: Option<AppCtx>) -> AnyView {
    match t {
        Token::Text(s) => s.into_any(),
        Token::LineBreak => view! { <br/> }.into_any(),
        Token::User(uid) => {
            let name = move || {
                ctx.map(|c| {
                    let g = c.ui.guild.get();
                    c.store(Slices::USERS | Slices::MEMBERS, |s| {
                        if s.user(uid).is_some() || g.is_some_and(|g| s.member(g, uid).is_some()) {
                            s.display_name(g, uid)
                        } else {
                            "unknown-user".into()
                        }
                    })
                })
                .unwrap_or_default()
            };
            view! {
                <span
                    class="mention"
                    role="button"
                    tabindex="0"
                    on:click=move |ev: web_sys::MouseEvent| {
                        if let Some(c) = ctx {
                            c.ui.popout.set(Some(Popout {
                                user: uid,
                                guild: c.ui.guild.get_untracked(),
                                x: ev.client_x() as f64,
                                y: ev.client_y() as f64,
                            }));
                        }
                    }
                >
                    "@"{name}
                </span>
            }
            .into_any()
        }
        Token::Role(rid) => {
            let (name, color) = ctx
                .map(|c| {
                    c.peek(|s| {
                        s.guilds()
                            .find_map(|g| g.role(rid))
                            .map(|r| (r.name.clone(), r.color.map(|c| c.primary.to_css())))
                            .unwrap_or_else(|| ("deleted-role".into(), None))
                    })
                })
                .unwrap_or_default();
            let style = color
                .map(|c| format!("color:{c};background:color-mix(in srgb,{c} 18%,transparent)"));
            view! { <span class="mention" style=style>"@"{name}</span> }.into_any()
        }
        Token::Channel(cid) => {
            let name = ctx
                .map(|c| c.peek(|s| s.channel(cid).map(|ch| ch.name.clone())))
                .unwrap_or_default()
                .unwrap_or_else(|| "unknown-channel".into());
            view! {
                <span
                    class="mention"
                    role="link"
                    tabindex="0"
                    on:click=move |_| {
                        if let Some(c) = ctx {
                            c.open_channel(cid);
                        }
                    }
                >
                    "#"{name}
                </span>
            }
            .into_any()
        }
        Token::Everyone => view! { <span class="mention">"@everyone"</span> }.into_any(),
        Token::Here => view! { <span class="mention">"@here"</span> }.into_any(),
        Token::Emoji { id, name, .. } => {
            let src = ctx.and_then(|c| {
                c.peek(|s| s.find_emoji(id).map(|e| e.key.clone()))
                    .zip(c.client())
                    .map(|(key, cl)| cl.http().media_url(&key))
            });
            match src {
                Some(src) => view! {
                    <img class="custom-emoji" src=src alt=format!(":{name}:") title=format!(":{name}:") draggable="false"/>
                }
                .into_any(),
                None => format!(":{name}:").into_any(),
            }
        }
        Token::Link(url) => match safe_url(&url) {
            Some(u) => {
                let href = u.to_string();
                let open = href.clone();
                view! {
                    <a
                        href=href
                        target="_blank"
                        rel="noopener noreferrer nofollow"
                        on:click=move |ev: web_sys::MouseEvent| {
                            // community: links to this instance (messages, channels, invites) open in-app
                            if let Some(c) = ctx
                                && crate::screens::community::nav::open_internal_link(c, &open)
                            {
                                ev.prevent_default();
                                return;
                            }
                            if crate::platform::is_desktop() {
                                ev.prevent_default();
                                crate::platform::open_external(&open);
                            }
                        }
                    >
                        {url.clone()}
                    </a>
                }
                .into_any()
            }
            None => url.into_any(),
        },
    }
}
