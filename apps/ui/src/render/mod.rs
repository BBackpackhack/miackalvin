//! Message content rendering.
//!
//! [`render_markdown`] is the single entry point for user-authored markdown
//! (messages, bios, event descriptions, onboarding text, embed
//! descriptions). It parses with `miackalvin-markdown` and builds Leptos
//! nodes from the AST — never HTML strings — so user content can't inject
//! markup. Only `http`, `https` and `mailto` URLs ever become links (the
//! parser enforces it; [`safe_url`] re-checks at the edge).

pub mod time;

use crate::components::{Icon, IconName};
use crate::state::{AppCtx, Popout};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::Slices;
use miackalvin_markdown::highlight::{self, TokenKind};
use miackalvin_markdown::{Block, Document, Inline, Options, parse};
use miackalvin_proto::{ChannelId, EmojiId, RoleId, UserId};

/// Render markdown with every construct enabled. Must be called inside the
/// app context (mentions and custom emoji resolve through the store).
pub fn render_markdown(content: &str) -> AnyView {
    render_markdown_with(content, &Options::default())
}

/// Render markdown with a restricted syntax (e.g. no headings in embeds).
pub fn render_markdown_with(content: &str, opts: &Options) -> AnyView {
    let doc = parse(content, opts);
    render_document(&doc)
}

/// Render an already parsed document; emoji-only documents get the large
/// "jumbo" style.
pub fn render_document(doc: &Document) -> AnyView {
    let ctx = use_context::<AppCtx>();
    let jumbo = doc.is_emoji_only();
    let blocks = doc.blocks.iter().map(|b| block(b, ctx)).collect_view();
    view! { <div class="md" class:md-jumbo=jumbo data-jumbo=jumbo.then_some("true")>{blocks}</div> }
        .into_any()
}

/// Whether content should use the large emoji style.
pub fn is_jumbo(content: &str) -> bool {
    parse(content, &Options::default()).is_emoji_only()
}

/// Only http(s) and mailto URLs are ever rendered as links.
pub fn safe_url(url: &str) -> Option<&str> {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:"))
        .then_some(url)
}

fn block(b: &Block, ctx: Option<AppCtx>) -> AnyView {
    match b {
        Block::Paragraph(inl) => view! { <div class="md-p">{inlines(inl, ctx)}</div> }.into_any(),
        Block::Heading { level, content } => {
            let c = inlines(content, ctx);
            match level {
                1 => view! { <h1 class="md-h md-h1">{c}</h1> }.into_any(),
                2 => view! { <h2 class="md-h md-h2">{c}</h2> }.into_any(),
                _ => view! { <h3 class="md-h md-h3">{c}</h3> }.into_any(),
            }
        }
        Block::Subtext(content) => {
            view! { <div class="md-subtext">{inlines(content, ctx)}</div> }.into_any()
        }
        Block::Quote(inner) => {
            let inner = inner.iter().map(|b| block(b, ctx)).collect_view();
            view! { <blockquote class="md-quote">{inner}</blockquote> }.into_any()
        }
        Block::CodeBlock { lang, code } => code_block(lang.as_deref(), code, ctx),
        Block::List {
            ordered,
            start,
            items,
        } => {
            let items = items
                .iter()
                .map(|item| {
                    let parts = item.iter().map(|b| block(b, ctx)).collect_view();
                    view! { <li>{parts}</li> }
                })
                .collect_view();
            if *ordered {
                view! { <ol class="md-list" start=*start>{items}</ol> }.into_any()
            } else {
                view! { <ul class="md-list">{items}</ul> }.into_any()
            }
        }
    }
}

fn code_block(lang: Option<&str>, code: &str, ctx: Option<AppCtx>) -> AnyView {
    let label = lang.map(str::to_string);
    let body = match lang.filter(|l| highlight::supported(l)) {
        Some(l) => highlight::highlight(l, code)
            .into_iter()
            .map(|(kind, text)| {
                if kind == TokenKind::Plain {
                    text.into_any()
                } else {
                    view! { <span class=format!("hl-{}", kind.as_str())>{text}</span> }.into_any()
                }
            })
            .collect_view()
            .into_any(),
        None => code.to_string().into_any(),
    };
    let copy = code.to_string();
    view! {
        <div class="md-codeblock">
            <div class="md-codeblock-bar">
                <span class="md-codeblock-lang">{label}</span>
                <button
                    type="button"
                    class="md-codeblock-copy"
                    title=t!("md.copy_code")
                    aria-label=t!("md.copy_code")
                    on:click=move |_| {
                        crate::platform::copy_to_clipboard(&copy);
                        if let Some(c) = ctx {
                            c.toaster.success(t!("md.code_copied"));
                        }
                    }
                >
                    <Icon name=IconName::Copy/>
                </button>
            </div>
            <pre><code data-lang=lang.map(str::to_string)>{body}</code></pre>
        </div>
    }
    .into_any()
}

fn inlines(nodes: &[Inline], ctx: Option<AppCtx>) -> AnyView {
    nodes
        .iter()
        .map(|n| inline(n, ctx))
        .collect_view()
        .into_any()
}

fn inline(n: &Inline, ctx: Option<AppCtx>) -> AnyView {
    match n {
        Inline::Text(s) => s.clone().into_any(),
        Inline::LineBreak => view! { <br/> }.into_any(),
        Inline::Bold(c) => view! { <strong>{inlines(c, ctx)}</strong> }.into_any(),
        Inline::Italic(c) => view! { <em>{inlines(c, ctx)}</em> }.into_any(),
        Inline::Underline(c) => view! { <u>{inlines(c, ctx)}</u> }.into_any(),
        Inline::Strike(c) => view! { <s>{inlines(c, ctx)}</s> }.into_any(),
        Inline::Spoiler(c) => spoiler(c, ctx),
        Inline::Code(s) => view! { <code class="md-code">{s.clone()}</code> }.into_any(),
        Inline::Link { url, label } => link(url, inlines(label, ctx), true, ctx),
        Inline::AutoLink { url, .. } => link(url, url.clone().into_any(), false, ctx),
        Inline::UserMention(u) => user_mention(*u, ctx),
        Inline::RoleMention(r) => role_mention(*r, ctx),
        Inline::ChannelMention(c) => channel_mention(*c, ctx),
        Inline::Everyone => view! { <span class="mention">"@everyone"</span> }.into_any(),
        Inline::Here => view! { <span class="mention">"@here"</span> }.into_any(),
        Inline::CustomEmoji { id, name, animated } => custom_emoji(*id, name, *animated, ctx),
        Inline::UnicodeEmoji(e) => {
            let title = emoji_title(e);
            view! { <span class="emoji" title=title>{e.clone()}</span> }.into_any()
        }
        Inline::Timestamp { unix, style } => time::timestamp(*unix, *style),
    }
}

fn emoji_title(e: &str) -> Option<String> {
    emojis::get(e).map(|em| match em.shortcode() {
        Some(code) => format!(":{code}:"),
        None => em.name().to_string(),
    })
}

fn spoiler(c: &[Inline], ctx: Option<AppCtx>) -> AnyView {
    let revealed = RwSignal::new(false);
    let reveal = move || revealed.set(true);
    view! {
        <span
            class="md-spoiler"
            class:revealed=move || revealed.get()
            role="button"
            tabindex="0"
            aria-expanded=move || if revealed.get() { "true" } else { "false" }
            aria-label=move || (!revealed.get()).then(|| t!("md.spoiler"))
            on:click=move |ev: web_sys::MouseEvent| {
                if !revealed.get_untracked() {
                    // First click only reveals (don't follow links inside).
                    ev.prevent_default();
                    ev.stop_propagation();
                    reveal();
                }
            }
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if matches!(ev.key().as_str(), "Enter" | " ") && !revealed.get_untracked() {
                    ev.prevent_default();
                    reveal();
                }
            }
        >
            <span class="md-spoiler-content" aria-hidden=move || (!revealed.get()).then_some("true")>
                {inlines(c, ctx)}
            </span>
        </span>
    }
    .into_any()
}

fn link(url: &str, label: AnyView, masked: bool, ctx: Option<AppCtx>) -> AnyView {
    let Some(href) = safe_url(url).map(str::to_string) else {
        return label;
    };
    let open = href.clone();
    // Masked links show their real target on hover.
    let title = masked.then(|| href.clone());
    view! {
        <a
            class="md-link"
            href=href
            title=title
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
            {label}
        </a>
    }
    .into_any()
}

fn user_mention(uid: UserId, ctx: Option<AppCtx>) -> AnyView {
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
        .unwrap_or_else(|| "unknown-user".into())
    };
    let open = move |x: f64, y: f64| {
        if let Some(c) = ctx {
            c.ui.popout.set(Some(Popout {
                user: uid,
                guild: c.ui.guild.get_untracked(),
                x,
                y,
            }));
        }
    };
    view! {
        <span
            class="mention"
            role="button"
            tabindex="0"
            on:click=move |ev: web_sys::MouseEvent| open(ev.client_x() as f64, ev.client_y() as f64)
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if ev.key() == "Enter" {
                    open(0.0, 0.0);
                }
            }
        >
            "@"{name}
        </span>
    }
    .into_any()
}

fn role_mention(rid: RoleId, ctx: Option<AppCtx>) -> AnyView {
    let (name, color) = ctx
        .map(|c| {
            c.peek(|s| {
                s.guilds()
                    .find_map(|g| g.role(rid))
                    .map(|r| (r.name.clone(), r.color.map(|c| c.primary.to_css())))
                    .unwrap_or_else(|| ("deleted-role".into(), None))
            })
        })
        .unwrap_or_else(|| ("deleted-role".into(), None));
    let style =
        color.map(|c| format!("color:{c};background:color-mix(in srgb,{c} 18%,transparent)"));
    view! { <span class="mention role-mention" style=style>"@"{name}</span> }.into_any()
}

fn channel_mention(cid: ChannelId, ctx: Option<AppCtx>) -> AnyView {
    let name = ctx
        .and_then(|c| c.peek(|s| s.channel(cid).map(|ch| ch.name.clone())))
        .unwrap_or_else(|| "unknown-channel".into());
    view! {
        <span
            class="mention channel-mention"
            role="link"
            tabindex="0"
            on:click=move |_| {
                if let Some(c) = ctx {
                    c.open_channel(cid);
                }
            }
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if ev.key() == "Enter"
                    && let Some(c) = ctx
                {
                    c.open_channel(cid);
                }
            }
        >
            "#"{name}
        </span>
    }
    .into_any()
}

fn custom_emoji(id: EmojiId, name: &str, animated: bool, ctx: Option<AppCtx>) -> AnyView {
    let src = ctx.and_then(|c| {
        c.peek(|s| s.find_emoji(id).map(|e| e.key.clone()))
            .zip(c.client())
            .map(|(key, cl)| cl.http().media_url(&key))
    });
    let label = format!(":{name}:");
    match src {
        Some(src) => view! {
            <img
                class="custom-emoji"
                class:animated=animated
                src=src
                alt=label.clone()
                title=label
                draggable="false"
                loading="lazy"
            />
        }
        .into_any(),
        None => label.into_any(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_urls() {
        assert_eq!(safe_url("JavaScript:alert(1)"), None);
        assert_eq!(safe_url("data:text/html,x"), None);
        assert_eq!(safe_url("https://ok"), Some("https://ok"));
        assert_eq!(safe_url("mailto:a@b"), Some("mailto:a@b"));
    }

    #[test]
    fn jumbo_detection() {
        assert!(is_jumbo("🦀 🎉"));
        assert!(!is_jumbo("🦀 rust"));
        assert!(!is_jumbo(""));
    }
}
