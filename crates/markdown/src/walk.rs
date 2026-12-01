//! Read-only traversals: plain text, mentions, URLs, emoji-only detection.

use crate::{Block, Inline, JUMBO_MAX};
use miackalvin_proto::{ChannelId, RoleId, UserId};

fn each_inline<'a>(blocks: &'a [Block], f: &mut impl FnMut(&'a Inline)) {
    fn inl<'a>(nodes: &'a [Inline], f: &mut impl FnMut(&'a Inline)) {
        for n in nodes {
            f(n);
            match n {
                Inline::Bold(c)
                | Inline::Italic(c)
                | Inline::Underline(c)
                | Inline::Strike(c)
                | Inline::Spoiler(c)
                | Inline::Link { label: c, .. } => inl(c, f),
                _ => {}
            }
        }
    }
    for b in blocks {
        match b {
            Block::Paragraph(c) | Block::Heading { content: c, .. } | Block::Subtext(c) => {
                inl(c, f)
            }
            Block::Quote(inner) => each_inline(inner, f),
            Block::List { items, .. } => {
                for item in items {
                    each_inline(item, f);
                }
            }
            Block::CodeBlock { .. } => {}
        }
    }
}

pub fn mentions(blocks: &[Block]) -> (Vec<UserId>, Vec<RoleId>, Vec<ChannelId>, bool) {
    let (mut users, mut roles, mut channels, mut everyone) = (vec![], vec![], vec![], false);
    each_inline(blocks, &mut |n| match n {
        Inline::UserMention(u) => users.push(*u),
        Inline::RoleMention(r) => roles.push(*r),
        Inline::ChannelMention(c) => channels.push(*c),
        Inline::Everyone | Inline::Here => everyone = true,
        _ => {}
    });
    users.sort();
    users.dedup();
    roles.sort();
    roles.dedup();
    channels.sort();
    channels.dedup();
    (users, roles, channels, everyone)
}

pub fn urls(blocks: &[Block]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    each_inline(blocks, &mut |n| {
        let url = match n {
            Inline::Link { url, .. } => url,
            Inline::AutoLink {
                url,
                suppress_embed: false,
            } => url,
            _ => return,
        };
        if !out.iter().any(|u| u == url) {
            out.push(url.clone());
        }
    });
    out
}

pub fn is_emoji_only(blocks: &[Block]) -> bool {
    let mut count = 0usize;
    for b in blocks {
        let Block::Paragraph(nodes) = b else {
            return false;
        };
        for n in nodes {
            match n {
                Inline::UnicodeEmoji(_) | Inline::CustomEmoji { .. } => count += 1,
                Inline::LineBreak => {}
                Inline::Text(t) if t.chars().all(|c| c.is_whitespace() || c == '\u{fe0f}') => {}
                _ => return false,
            }
        }
    }
    (1..=JUMBO_MAX).contains(&count)
}

pub fn plain_text(blocks: &[Block]) -> String {
    let mut out = String::new();
    blocks_plain(blocks, &mut out, "");
    out
}

fn blocks_plain(blocks: &[Block], out: &mut String, indent: &str) {
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        match b {
            Block::Paragraph(c) | Block::Heading { content: c, .. } | Block::Subtext(c) => {
                inline_plain(c, out)
            }
            Block::Quote(inner) => blocks_plain(inner, out, indent),
            Block::CodeBlock { code, .. } => out.push_str(code),
            Block::List {
                ordered,
                start,
                items,
            } => {
                for (k, item) in items.iter().enumerate() {
                    if k > 0 {
                        out.push('\n');
                    }
                    out.push_str(indent);
                    if *ordered {
                        out.push_str(&format!("{}. ", start.saturating_add(k as u32)));
                    } else {
                        out.push_str("• ");
                    }
                    let nested = format!("{indent}  ");
                    blocks_plain(item, out, &nested);
                }
            }
        }
    }
}

pub(crate) fn inline_plain(nodes: &[Inline], out: &mut String) {
    for n in nodes {
        match n {
            Inline::Text(t) | Inline::Code(t) | Inline::UnicodeEmoji(t) => out.push_str(t),
            Inline::Bold(c)
            | Inline::Italic(c)
            | Inline::Underline(c)
            | Inline::Strike(c)
            | Inline::Link { label: c, .. } => inline_plain(c, out),
            Inline::Spoiler(_) => out.push_str("[spoiler]"),
            Inline::AutoLink { url, .. } => out.push_str(url),
            Inline::UserMention(u) => out.push_str(&format!("<@{u}>")),
            Inline::RoleMention(r) => out.push_str(&format!("<@&{r}>")),
            Inline::ChannelMention(c) => out.push_str(&format!("<#{c}>")),
            Inline::Everyone => out.push_str("@everyone"),
            Inline::Here => out.push_str("@here"),
            Inline::CustomEmoji { name, .. } => out.push_str(&format!(":{name}:")),
            Inline::Timestamp { unix, style } => out.push_str(&format!("<t:{unix}:{style}>")),
            Inline::LineBreak => out.push('\n'),
        }
    }
}
