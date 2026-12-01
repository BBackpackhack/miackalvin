//! Block parsing: a line-by-line scan with a cursor.
//!
//! Precedence at the start of each line: fenced code (only when a closing
//! fence exists), quotes (top level only), headings/subtext, list items;
//! everything else accumulates into the current paragraph. Paragraph lines
//! are contiguous in the source, so a paragraph is a single slice parsed
//! inline (newlines become [`crate::Inline::LineBreak`]). Leading and trailing
//! blank lines of a paragraph are dropped.

use crate::inline::{Ctx, parse_inline};
use crate::{Block, MAX_DEPTH, Options};

pub fn parse_blocks(text: &str, opts: &Options, quotes: bool) -> Vec<Block> {
    let mut p = BlockParser {
        text,
        opts,
        quotes,
        out: vec![],
        para: None,
        fence_fail_from: None,
    };
    p.run();
    p.out
}

struct BlockParser<'a> {
    text: &'a str,
    opts: &'a Options,
    quotes: bool,
    out: Vec<Block>,
    /// Byte range of the paragraph being accumulated.
    para: Option<(usize, usize)>,
    /// A closing-fence search from this position (or later) already failed.
    fence_fail_from: Option<usize>,
}

/// End of the line starting at `pos` (exclusive, excluding the newline).
fn line_end(text: &str, pos: usize) -> usize {
    text[pos..].find('\n').map_or(text.len(), |i| pos + i)
}

/// Start of the next line after the one ending at `end`.
fn next_line(text: &str, end: usize) -> usize {
    if end < text.len() { end + 1 } else { end }
}

fn is_blank(s: &str) -> bool {
    s.trim().is_empty()
}

pub struct ListLine<'a> {
    pub indent: usize,
    pub ordered: bool,
    pub number: u32,
    pub content: &'a str,
}

pub fn list_line(line: &str) -> Option<ListLine<'_>> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let rest = &line[indent..];
    let (ordered, number, after) = if let Some(r) = rest.strip_prefix(['-', '*']) {
        (false, 0, r)
    } else {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 9 || rest.as_bytes().get(digits) != Some(&b'.') {
            return None;
        }
        (true, rest[..digits].parse().ok()?, &rest[digits + 1..])
    };
    if !after.starts_with(' ') {
        return None;
    }
    let content = after.trim_start();
    if content.trim().is_empty() {
        return None;
    }
    Some(ListLine {
        indent,
        ordered,
        number,
        content,
    })
}

/// `# `, `## `, `### ` → (level, content); `-# ` → level 0 (subtext).
fn heading(line: &str) -> Option<(u8, &str)> {
    let (level, rest) = if let Some(r) = line.strip_prefix("-# ") {
        (0, r)
    } else {
        let hashes = line.bytes().take_while(|&c| c == b'#').count();
        if !(1..=3).contains(&hashes) {
            return None;
        }
        (hashes as u8, line[hashes..].strip_prefix(' ')?)
    };
    if is_blank(rest) {
        return None;
    }
    Some((level, rest))
}

fn is_lang(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'+' | b'#' | b'.' | b'-'))
}

impl<'a> BlockParser<'a> {
    fn ctx(&self) -> Ctx {
        Ctx::top(self.opts)
    }

    fn flush_para(&mut self) {
        let Some((a, b)) = self.para.take() else {
            return;
        };
        let slice = &self.text[a..b];
        // Drop leading/trailing blank lines.
        let mut lines: Vec<(usize, usize)> = vec![];
        let mut pos = 0;
        loop {
            let e = line_end(slice, pos);
            lines.push((pos, e));
            if e >= slice.len() {
                break;
            }
            pos = e + 1;
        }
        let first = lines.iter().position(|&(s, e)| !is_blank(&slice[s..e]));
        let last = lines.iter().rposition(|&(s, e)| !is_blank(&slice[s..e]));
        let (Some(f), Some(l)) = (first, last) else {
            return;
        };
        let body = &slice[lines[f].0..lines[l].1];
        self.out
            .push(Block::Paragraph(parse_inline(body, self.ctx())));
    }

    fn add_para_line(&mut self, start: usize, end: usize) {
        self.para = Some(match self.para {
            Some((a, _)) => (a, end),
            None => (start, end),
        });
    }

    /// Closing fence for an opener whose backticks end at `from`.
    fn find_fence(&mut self, from: usize) -> Option<usize> {
        if self.fence_fail_from.is_some_and(|f| from >= f) {
            return None;
        }
        match self.text[from..].find("```") {
            Some(i) => Some(from + i),
            None => {
                self.fence_fail_from = Some(from);
                None
            }
        }
    }

    fn run(&mut self) {
        let text = self.text;
        let mut pos = 0;
        while pos < text.len() {
            let end = line_end(text, pos);
            let line = &text[pos..end];

            // Fenced code.
            if line.starts_with("```")
                && let Some(close) = self.find_fence(pos + 3)
            {
                self.flush_para();
                let between = &text[pos + 3..close];
                let (lang, mut code) = match between.split_once('\n') {
                    Some((first, rest)) if is_lang(first) => (Some(first.to_string()), rest),
                    Some(("", rest)) => (None, rest),
                    _ => (None, between),
                };
                if let Some(c) = code.strip_suffix('\n') {
                    code = c;
                }
                self.out.push(Block::CodeBlock {
                    lang,
                    code: code.to_string(),
                });
                pos = close + 3;
                if text[pos..].starts_with('\n') {
                    pos += 1;
                }
                continue;
            }

            if self.quotes {
                if line.starts_with(">>> ") {
                    let inner = &text[pos + 4..];
                    if !is_blank(inner) {
                        self.flush_para();
                        let blocks = parse_blocks(inner, self.opts, false);
                        if !blocks.is_empty() {
                            self.out.push(Block::Quote(blocks));
                        }
                        return;
                    }
                }
                if line.starts_with("> ") {
                    // Gather the group of consecutive `> ` lines.
                    let mut inner = String::new();
                    let mut p = pos;
                    let mut any = false;
                    loop {
                        let e = line_end(text, p);
                        let Some(l) = text[p..e].strip_prefix("> ") else {
                            break;
                        };
                        if !inner.is_empty() || p != pos {
                            inner.push('\n');
                        }
                        inner.push_str(l);
                        any |= !is_blank(l);
                        if e >= text.len() {
                            p = e;
                            break;
                        }
                        p = e + 1;
                    }
                    let group_end = if p >= text.len() { text.len() } else { p - 1 };
                    if any {
                        self.flush_para();
                        let blocks = parse_blocks(&inner, self.opts, false);
                        self.out.push(Block::Quote(blocks));
                    } else {
                        // Only empty quote lines: plain paragraph text.
                        self.add_para_line(pos, group_end);
                    }
                    pos = next_line(text, group_end);
                    if group_end >= text.len() {
                        break;
                    }
                    continue;
                }
            }

            if self.opts.allow_headings
                && let Some((level, content)) = heading(line)
            {
                self.flush_para();
                let content = parse_inline(content, self.ctx());
                self.out.push(if level == 0 {
                    Block::Subtext(content)
                } else {
                    Block::Heading { level, content }
                });
                pos = next_line(text, end);
                if end >= text.len() {
                    break;
                }
                continue;
            }

            if self.opts.allow_lists && list_line(line).is_some() {
                self.flush_para();
                let (block, next) = self.list(pos, 0, 0);
                self.out.push(block);
                pos = next;
                continue;
            }

            self.add_para_line(pos, end);
            if end >= text.len() {
                break;
            }
            pos = end + 1;
        }
        self.flush_para();
    }

    /// Parse a list whose first line starts at `pos`. Returns the block and
    /// the position after its last line.
    fn list(&mut self, mut pos: usize, min_indent: usize, depth: usize) -> (Block, usize) {
        let text = self.text;
        let mut items: Vec<Vec<Block>> = vec![];
        let mut level: Option<(usize, bool, u32)> = None;
        while pos < text.len() {
            let end = line_end(text, pos);
            let Some(l) = list_line(&text[pos..end]) else {
                break;
            };
            match level {
                None => level = Some((l.indent, l.ordered, l.number)),
                Some((ind, ordered, _)) => {
                    if l.indent < min_indent {
                        break;
                    }
                    if l.indent >= ind + 2 && depth + 1 < MAX_DEPTH {
                        let (nested, next) = self.list(pos, ind + 2, depth + 1);
                        if let Some(item) = items.last_mut() {
                            item.push(nested);
                        }
                        pos = next;
                        continue;
                    }
                    if l.ordered != ordered {
                        break;
                    }
                }
            }
            items.push(vec![Block::Paragraph(parse_inline(l.content, self.ctx()))]);
            pos = next_line(text, end);
            if end >= text.len() {
                pos = text.len();
                break;
            }
        }
        let (_, ordered, start) = level.unwrap_or((0, false, 0));
        (
            Block::List {
                ordered,
                start: if ordered { start } else { 0 },
                items,
            },
            pos,
        )
    }
}
