//! Discord-flavoured markdown → typed AST.
//!
//! [`parse`] turns message text into a [`Document`]: blocks (paragraphs,
//! headings, subtext, quotes, fenced code, lists) containing inline nodes
//! (emphasis, spoilers, code, links, mentions, emoji, timestamps). There is
//! **no HTML output**: renderers build their own nodes from the AST, so user
//! input can never inject markup. Only `http`, `https` and `mailto` URLs ever
//! become links.
//!
//! Parsing is roughly linear in the input size: delimiter closers are found
//! through precomputed indexes, nesting is capped at [`MAX_DEPTH`] and inputs
//! longer than [`MAX_INPUT_CHARS`] are not parsed for markup at all (they
//! render as plain text).
//!
//! [`Document::to_markdown`] serialises back to markdown such that
//! `parse(&doc.to_markdown(), opts) == doc` for every document produced by
//! [`parse`] with the same options.

#![forbid(unsafe_code)]

mod block;
mod emoji;
pub mod highlight;
mod inline;
mod serialize;
mod walk;

use miackalvin_proto::{ChannelId, EmojiId, RoleId, UserId};

/// Maximum nesting depth of inline formatting and of lists.
pub const MAX_DEPTH: usize = 16;
/// Inputs longer than this (in chars) are rendered as plain text.
pub const MAX_INPUT_CHARS: usize = 8000;
/// Maximum number of emoji for "jumbo" emoji-only rendering.
pub const JUMBO_MAX: usize = 27;

/// Which optional block/inline constructs are recognised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Options {
    /// `# h1`, `## h2`, `### h3` and `-# subtext`.
    pub allow_headings: bool,
    /// `- item`, `* item`, `1. item`.
    pub allow_lists: bool,
    /// `[label](url)`.
    pub allow_masked_links: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            allow_headings: true,
            allow_lists: true,
            allow_masked_links: true,
        }
    }
}

/// A parsed message.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Document {
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(tag = "type", content = "value", rename_all = "snake_case")
)]
pub enum Block {
    Paragraph(Vec<Inline>),
    /// `#`, `##`, `###` (level 1–3).
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    /// `-# small text`.
    Subtext(Vec<Inline>),
    /// `> ` lines, or `>>> ` for the rest of the message. Quotes don't nest.
    Quote(Vec<Block>),
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    /// Each item is a paragraph optionally followed by nested lists.
    List {
        ordered: bool,
        start: u32,
        items: Vec<Vec<Block>>,
    },
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(tag = "type", content = "value", rename_all = "snake_case")
)]
pub enum Inline {
    Text(String),
    Bold(Vec<Inline>),
    Italic(Vec<Inline>),
    Underline(Vec<Inline>),
    Strike(Vec<Inline>),
    Spoiler(Vec<Inline>),
    Code(String),
    /// `[label](url)`.
    Link {
        url: String,
        label: Vec<Inline>,
    },
    /// A bare URL, or `<url>` (`suppress_embed = true`).
    AutoLink {
        url: String,
        suppress_embed: bool,
    },
    UserMention(UserId),
    RoleMention(RoleId),
    ChannelMention(ChannelId),
    Everyone,
    Here,
    /// `<:name:id>` / `<a:name:id>`.
    CustomEmoji {
        id: EmojiId,
        name: String,
        animated: bool,
    },
    /// A literal emoji or one written as `:shortcode:`.
    UnicodeEmoji(String),
    /// `<t:unix>` / `<t:unix:style>`; style is one of `tTdDfFR` (default `f`).
    Timestamp {
        unix: i64,
        style: char,
    },
    LineBreak,
}

/// Parse markdown into a document.
pub fn parse(src: &str, opts: &Options) -> Document {
    let normalized;
    let src = if src.contains('\r') {
        normalized = src.replace("\r\n", "\n");
        normalized.as_str()
    } else {
        src
    };
    if src.chars().count() > MAX_INPUT_CHARS {
        return Document {
            blocks: plain_paragraph(src),
        };
    }
    Document {
        blocks: block::parse_blocks(src, opts, true),
    }
}

/// Over-long input: one paragraph of text and line breaks, no markup.
fn plain_paragraph(src: &str) -> Vec<Block> {
    let src = src.trim_matches('\n');
    if src.trim().is_empty() {
        return vec![];
    }
    let mut out = vec![];
    for (i, line) in src.split('\n').enumerate() {
        if i > 0 {
            out.push(Inline::LineBreak);
        }
        if !line.is_empty() {
            out.push(Inline::Text(line.to_string()));
        }
    }
    vec![Block::Paragraph(out)]
}

impl Document {
    /// Text with all markup removed (for notifications, previews, search).
    /// Mentions keep their raw `<@id>` form so callers can resolve names;
    /// spoilers are hidden.
    pub fn to_plain_text(&self) -> String {
        walk::plain_text(&self.blocks)
    }

    /// Serialise back to markdown; `parse(&d.to_markdown(), opts) == d`.
    pub fn to_markdown(&self) -> String {
        serialize::blocks(&self.blocks)
    }

    /// Mentioned users and roles (sorted, deduplicated) and whether
    /// `@everyone`/`@here` was used. Mentions inside code never count.
    pub fn mentions(&self) -> (Vec<UserId>, Vec<RoleId>, Vec<ChannelId>, bool) {
        walk::mentions(&self.blocks)
    }

    /// Link targets in document order, deduplicated; `<url>` links (embed
    /// suppressed) are excluded.
    pub fn urls(&self) -> Vec<String> {
        walk::urls(&self.blocks)
    }

    /// Only emoji (1–[`JUMBO_MAX`] of them) and whitespace → render large.
    pub fn is_emoji_only(&self) -> bool {
        walk::is_emoji_only(&self.blocks)
    }
}

#[cfg(test)]
mod tests;
