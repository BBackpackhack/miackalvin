//! Editing operations on `(markdown, selection)`.
//!
//! Every operation takes the source string and a byte-offset selection and
//! returns an [`Edit`]: the new source plus the new selection. The DOM
//! controller applies it and re-renders, so all the interesting behaviour is
//! testable here.

use super::markdown::{Doc, chip_len};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub text: String,
    pub start: usize,
    pub end: usize,
}

impl Edit {
    pub fn caret(text: String, at: usize) -> Self {
        Self {
            text,
            start: at,
            end: at,
        }
    }
}

/// Clamp `i` into `text` and onto a char boundary (rounding down).
pub fn clamp(text: &str, i: usize) -> usize {
    let mut i = i.min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn order(text: &str, a: usize, b: usize) -> (usize, usize) {
    let (a, b) = (clamp(text, a), clamp(text, b));
    if a <= b { (a, b) } else { (b, a) }
}

/// Replace the selection with `with`, caret after it.
pub fn replace(text: &str, start: usize, end: usize, with: &str) -> Edit {
    let (s, e) = order(text, start, end);
    let mut out = String::with_capacity(text.len() + with.len());
    out.push_str(&text[..s]);
    out.push_str(with);
    out.push_str(&text[e..]);
    Edit::caret(out, s + with.len())
}

fn run_before(text: &str, i: usize, c: char) -> usize {
    text[..i].chars().rev().take_while(|x| *x == c).count()
}

fn run_after(text: &str, i: usize, c: char) -> usize {
    text[i..].chars().take_while(|x| *x == c).count()
}

/// Whether runs of `before`/`after` delimiter chars contain `delim`
/// (`*` needs an odd run — `**` alone is bold, not italic).
fn has(delim: &str, before: usize, after: usize) -> bool {
    if delim.len() == 1 {
        before % 2 == 1 && after % 2 == 1
    } else {
        before >= 2 && after >= 2
    }
}

/// Trim whitespace off a selection (markdown needs the delimiters to touch text).
fn trimmed(text: &str, s: usize, e: usize) -> (usize, usize) {
    let sel = &text[s..e];
    let lead = sel.len() - sel.trim_start().len();
    let trail = sel.len() - sel.trim_end().len();
    if lead + trail >= sel.len() {
        (s, e)
    } else {
        (s + lead, e - trail)
    }
}

/// Is the selection wrapped in `delim` (inside or just outside it)?
pub fn is_wrapped(text: &str, start: usize, end: usize, delim: &str) -> bool {
    let (s, e) = order(text, start, end);
    if s == e {
        return false;
    }
    let (s, e) = trimmed(text, s, e);
    let Some(c) = delim.chars().next() else {
        return false;
    };
    let inner = &text[s..e];
    let (lr, tr) = (run_after(inner, 0, c), run_before(inner, inner.len(), c));
    (lr + tr < inner.chars().count() && has(delim, lr, tr))
        || has(delim, run_before(text, s, c), run_after(text, e, c))
}

/// Toggle an inline delimiter (`**`, `*`, `__`, `~~`, `||`, `` ` ``) around
/// the selection. With an empty selection an empty pair is inserted (or an
/// empty pair around the caret removed).
pub fn toggle_inline(text: &str, start: usize, end: usize, delim: &str) -> Edit {
    let (s, e) = order(text, start, end);
    let d = delim.len();
    let Some(c) = delim.chars().next() else {
        return Edit {
            text: text.to_string(),
            start: s,
            end: e,
        };
    };
    if s == e {
        if text[..s].ends_with(delim) && text[s..].starts_with(delim) {
            let out = format!("{}{}", &text[..s - d], &text[s + d..]);
            return Edit::caret(out, s - d);
        }
        let out = format!("{}{delim}{delim}{}", &text[..s], &text[s..]);
        return Edit::caret(out, s + d);
    }
    let (s, e) = trimmed(text, s, e);
    let inner = &text[s..e];
    let (lr, tr) = (run_after(inner, 0, c), run_before(inner, inner.len(), c));
    if lr + tr < inner.chars().count() && has(delim, lr, tr) && inner.len() >= 2 * d {
        let out = format!("{}{}{}", &text[..s], &inner[d..inner.len() - d], &text[e..]);
        return Edit {
            text: out,
            start: s,
            end: e - 2 * d,
        };
    }
    if has(delim, run_before(text, s, c), run_after(text, e, c)) {
        let out = format!("{}{inner}{}", &text[..s - d], &text[e + d..]);
        return Edit {
            text: out,
            start: s - d,
            end: e - d,
        };
    }
    let out = format!("{}{delim}{inner}{delim}{}", &text[..s], &text[e..]);
    Edit {
        text: out,
        start: s + d,
        end: e + d,
    }
}

/// Inline code, or a fenced block when the selection spans several lines.
pub fn toggle_code(text: &str, start: usize, end: usize) -> Edit {
    let (s, e) = order(text, start, end);
    if !text[s..e].contains('\n') {
        return toggle_inline(text, s, e, "`");
    }
    let inner = &text[s..e];
    if let Some(body) = inner.strip_prefix("```")
        && let Some(nl) = body.find('\n')
        && let Some(body) = body[nl + 1..].strip_suffix("```")
    {
        let body = body.strip_suffix('\n').unwrap_or(body);
        let out = format!("{}{body}{}", &text[..s], &text[e..]);
        return Edit {
            text: out,
            start: s,
            end: s + body.len(),
        };
    }
    let lead = if s > 0 && !text[..s].ends_with('\n') {
        "\n"
    } else {
        ""
    };
    let trail = if !text[e..].is_empty() && !text[e..].starts_with('\n') {
        "\n"
    } else {
        ""
    };
    let open = format!("{lead}```\n");
    let out = format!("{}{open}{inner}\n```{trail}{}", &text[..s], &text[e..]);
    Edit {
        text: out,
        start: s + open.len(),
        end: s + open.len() + inner.len(),
    }
}

/// Byte range of the lines touched by `[s, e]`.
fn line_span(text: &str, s: usize, e: usize) -> (usize, usize) {
    let ls = text[..s].rfind('\n').map_or(0, |i| i + 1);
    let le = text[e..].find('\n').map_or(text.len(), |i| e + i);
    (ls, le)
}

/// Add `prefix` (e.g. `"> "`, `"- "`) to every selected line, or remove it
/// if all of them already have it.
pub fn toggle_line_prefix(text: &str, start: usize, end: usize, prefix: &str) -> Edit {
    let (s, e) = order(text, start, end);
    let (ls, le) = line_span(text, s, e);
    let block = &text[ls..le];
    let lines: Vec<&str> = block.split('\n').collect();
    let all = lines.iter().all(|l| l.starts_with(prefix));
    let mut out_lines = Vec::with_capacity(lines.len());
    let mut first_delta: isize = 0;
    let mut total: isize = 0;
    for (i, l) in lines.iter().enumerate() {
        let (nl, delta) = if all {
            (l[prefix.len()..].to_string(), -(prefix.len() as isize))
        } else if l.starts_with(prefix) {
            (l.to_string(), 0)
        } else {
            (format!("{prefix}{l}"), prefix.len() as isize)
        };
        if i == 0 {
            first_delta = delta;
        }
        total += delta;
        out_lines.push(nl);
    }
    let out = format!("{}{}{}", &text[..ls], out_lines.join("\n"), &text[le..]);
    let shift = |p: usize, d: isize| -> usize { (p as isize + d).max(ls as isize) as usize };
    let ns = shift(s, first_delta);
    let ne = shift(e, total);
    Edit {
        start: clamp(&out, ns),
        end: clamp(&out, ne),
        text: out,
    }
}

/// Wrap the selection as a masked link `[text](url)`; with no selection the
/// url is inserted as-is.
pub fn link(text: &str, start: usize, end: usize, url: &str) -> Edit {
    let (s, e) = order(text, start, end);
    let label = text[s..e].trim();
    if label.is_empty() {
        return replace(text, s, e, url);
    }
    let label = label.replace(['[', ']'], "");
    replace(text, s, e, &format!("[{label}]({url})"))
}

/// Line prefix that continues a list or quote: (prefix, content after it).
fn continuation(line: &str) -> Option<(String, String, &str)> {
    let (quote, rest) = if let Some(r) = line.strip_prefix("> ") {
        ("> ", r)
    } else {
        ("", line)
    };
    let indent = rest.len() - rest.trim_start_matches(' ').len();
    let body = &rest[indent..];
    let pad = &rest[..indent];
    for b in ["- ", "* "] {
        if let Some(content) = body.strip_prefix(b) {
            return Some((
                format!("{quote}{pad}{b}"),
                format!("{quote}{pad}{b}"),
                content,
            ));
        }
    }
    let digits = body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if (1..=9).contains(&digits)
        && let Some(content) = body[digits..].strip_prefix(". ")
    {
        let n: u64 = body[..digits].parse().unwrap_or(0);
        return Some((
            format!("{quote}{pad}{}. ", &body[..digits]),
            format!("{quote}{pad}{}. ", n + 1),
            content,
        ));
    }
    if !quote.is_empty() {
        return Some((quote.to_string(), quote.to_string(), rest));
    }
    None
}

/// Shift+Enter: insert a newline, continuing lists (`- `, `1. ` → `2. `)
/// and quotes. On an empty item the marker is removed instead.
pub fn newline(text: &str, start: usize, end: usize) -> Edit {
    let (s, e) = order(text, start, end);
    if in_code_block(text, s) {
        return replace(text, s, e, "\n");
    }
    let ls = text[..s].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[s..].find('\n').map_or(text.len(), |i| s + i);
    let line = &text[ls..line_end];
    if let Some((current, next, content)) = continuation(line) {
        if content.trim().is_empty() && s == e && s == line_end {
            // Empty item: leave the list / quote.
            let out = format!("{}{}", &text[..ls], &text[ls + current.len()..]);
            return Edit::caret(out, ls);
        }
        return replace(text, s, e, &format!("\n{next}"));
    }
    replace(text, s, e, "\n")
}

/// Start of the chip token that ends exactly at `caret`.
pub fn atomic_before(text: &str, caret: usize) -> Option<usize> {
    let caret = clamp(text, caret);
    if !text[..caret].ends_with('>') {
        return None;
    }
    let lt = text[..caret].rfind('<')?;
    (chip_len(&text[lt..]) == Some(caret - lt)).then_some(lt)
}

/// End of the chip token that starts exactly at `caret`.
pub fn atomic_after(text: &str, caret: usize) -> Option<usize> {
    let caret = clamp(text, caret);
    chip_len(&text[caret..]).map(|l| caret + l)
}

/// Is the caret inside a multi-line code block (Enter inserts a newline)?
pub fn in_code_block(text: &str, caret: usize) -> bool {
    let caret = clamp(text, caret);
    code_block_at(text, caret)
        .is_some_and(|b| caret >= b.fence + 3 && (!b.closed || caret + 3 <= b.end))
}

/// A fenced code block around the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBlock {
    /// Byte offset of the opening ```` ``` ````.
    pub fence: usize,
    /// Byte range of the language tag (may be empty).
    pub lang_start: usize,
    pub lang_end: usize,
    pub lang: String,
    /// Byte offset just past the closing fence (or the end of the text).
    pub end: usize,
    pub closed: bool,
}

/// The multi-line code block containing `caret`, if any.
pub fn code_block_at(text: &str, caret: usize) -> Option<CodeBlock> {
    let caret = clamp(text, caret);
    let doc = Doc::parse(text);
    let mut at = 0;
    let mut open: Option<CodeBlock> = None;
    for (i, line) in doc.lines.iter().enumerate() {
        if i > 0 {
            at += 1;
        }
        let ls = at;
        if let Some(c) = line.fence_close
            && let Some(mut b) = open.take()
        {
            b.end = ls + c + 3;
            b.closed = true;
            if caret >= b.fence && caret <= b.end {
                return Some(b);
            }
        }
        if let Some(o) = line.fence_open {
            let lang_start = ls + o + 3;
            let lang_end = ls + line.len();
            open = Some(CodeBlock {
                fence: ls + o,
                lang_start,
                lang_end,
                lang: text[lang_start..lang_end].trim().to_string(),
                end: text.len(),
                closed: false,
            });
        }
        at += line.len();
    }
    open.filter(|b| caret >= b.fence)
}

/// Set the language tag of a code block, keeping the caret in place.
pub fn set_code_lang(text: &str, block: &CodeBlock, lang: &str, caret: usize) -> Edit {
    let mut out = String::with_capacity(text.len() + lang.len());
    out.push_str(&text[..block.lang_start]);
    out.push_str(lang);
    out.push_str(&text[block.lang_end..]);
    let old = block.lang_end - block.lang_start;
    let caret = if caret >= block.lang_end {
        caret + lang.len() - old
    } else if caret > block.lang_start {
        block.lang_start + lang.len()
    } else {
        caret
    };
    Edit::caret(out.clone(), clamp(&out, caret))
}

/// Languages offered by the code block picker (`""` = plain text).
pub const CODE_LANGS: &[(&str, &str)] = &[
    ("", "Plain text"),
    ("rust", "Rust"),
    ("js", "JavaScript"),
    ("ts", "TypeScript"),
    ("py", "Python"),
    ("go", "Go"),
    ("c", "C"),
    ("cpp", "C++"),
    ("cs", "C#"),
    ("java", "Java"),
    ("kotlin", "Kotlin"),
    ("swift", "Swift"),
    ("rb", "Ruby"),
    ("php", "PHP"),
    ("sh", "Shell"),
    ("ps1", "PowerShell"),
    ("sql", "SQL"),
    ("json", "JSON"),
    ("toml", "TOML"),
    ("yaml", "YAML"),
    ("xml", "XML"),
    ("html", "HTML"),
    ("css", "CSS"),
    ("md", "Markdown"),
    ("diff", "Diff"),
    ("ansi", "ANSI"),
];

#[cfg(test)]
mod tests {
    use super::*;

    const U: &str = "0190f1b2-3c4d-7e8f-9a0b-1c2d3e4f5a6b";

    fn sel(e: &Edit) -> &str {
        &e.text[e.start..e.end]
    }

    #[test]
    fn wrap_and_unwrap() {
        let e = toggle_inline("say hello now", 4, 9, "**");
        assert_eq!(e.text, "say **hello** now");
        assert_eq!(sel(&e), "hello");
        // Toggling again (selection inside the markers) unwraps.
        let e2 = toggle_inline(&e.text, e.start, e.end, "**");
        assert_eq!(e2.text, "say hello now");
        assert_eq!(sel(&e2), "hello");
        // Selection including the markers also unwraps.
        let e3 = toggle_inline("**hi**", 0, 6, "**");
        assert_eq!(e3.text, "hi");
        // Whitespace is kept outside the markers.
        assert_eq!(toggle_inline("a  b  c", 1, 6, "*").text, "a  *b*  c");
    }

    #[test]
    fn bold_vs_italic_runs() {
        // Italic on bold text adds a layer instead of stripping a star.
        let e = toggle_inline("**bold**", 2, 6, "*");
        assert_eq!(e.text, "***bold***");
        assert!(is_wrapped(&e.text, e.start, e.end, "*"));
        assert!(is_wrapped(&e.text, e.start, e.end, "**"));
        let e = toggle_inline(&e.text, e.start, e.end, "**");
        assert_eq!(e.text, "*bold*");
        assert!(!is_wrapped("**b**", 2, 3, "*"));
        assert!(is_wrapped("**b**", 2, 3, "**"));
    }

    #[test]
    fn empty_selection_pairs() {
        let e = toggle_inline("ab", 1, 1, "||");
        assert_eq!(e.text, "a||||b");
        assert_eq!(e.start, 3);
        let e2 = toggle_inline(&e.text, e.start, e.end, "||");
        assert_eq!(e2.text, "ab");
        assert_eq!(e2.start, 1);
    }

    #[test]
    fn code_inline_and_block() {
        assert_eq!(toggle_code("a b c", 2, 3).text, "a `b` c");
        let e = toggle_code("x\nfn a()\nfn b()\ny", 2, 15);
        assert_eq!(e.text, "x\n```\nfn a()\nfn b()\n```\ny");
        assert_eq!(sel(&e), "fn a()\nfn b()");
        let e = toggle_code("pre fn a()\nb", 4, 12);
        assert_eq!(e.text, "pre \n```\nfn a()\nb\n```");
        let e = toggle_code("```\na\nb\n```", 0, 11);
        assert_eq!(e.text, "a\nb");
    }

    #[test]
    fn line_prefixes() {
        let e = toggle_line_prefix("one\ntwo\nthree", 1, 5, "> ");
        assert_eq!(e.text, "> one\n> two\nthree");
        assert_eq!(&e.text[e.start..e.end], "ne\n> t");
        let e2 = toggle_line_prefix(&e.text, e.start, e.end, "> ");
        assert_eq!(e2.text, "one\ntwo\nthree");
        // Mixed lines: add where missing.
        assert_eq!(toggle_line_prefix("- a\nb", 0, 5, "- ").text, "- a\n- b");
        // Caret only.
        assert_eq!(toggle_line_prefix("x", 1, 1, "> ").text, "> x");
    }

    #[test]
    fn links() {
        assert_eq!(
            link("see docs", 4, 8, "https://d.io").text,
            "see [docs](https://d.io)"
        );
        assert_eq!(link("a ", 2, 2, "https://x.y").text, "a https://x.y");
    }

    #[test]
    fn newline_continues_lists() {
        let t = "- one";
        let e = newline(t, t.len(), t.len());
        assert_eq!(e.text, "- one\n- ");
        assert_eq!(e.start, e.text.len());
        let e = newline("3. c", 4, 4);
        assert_eq!(e.text, "3. c\n4. ");
        let e = newline("> hi", 4, 4);
        assert_eq!(e.text, "> hi\n> ");
        let e = newline("> - x", 5, 5);
        assert_eq!(e.text, "> - x\n> - ");
        let e = newline("  * nested", 10, 10);
        assert_eq!(e.text, "  * nested\n  * ");
        // Empty item exits the list.
        let e = newline("- a\n- ", 6, 6);
        assert_eq!(e.text, "- a\n");
        assert_eq!(e.start, 4);
        // Plain text and code blocks: just a newline.
        assert_eq!(newline("ab", 1, 1).text, "a\nb");
        assert_eq!(newline("```\n- x", 7, 7).text, "```\n- x\n");
    }

    #[test]
    fn atomic_tokens() {
        let t = format!("hi <@{U}> x");
        let end = 3 + U.len() + 3;
        assert_eq!(atomic_before(&t, end), Some(3));
        assert_eq!(atomic_before(&t, end - 1), None);
        assert_eq!(atomic_after(&t, 3), Some(end));
        assert_eq!(atomic_after(&t, 4), None);
        assert_eq!(atomic_before("a <b>", 5), None);
        let t = format!("<:wave:{U}>");
        assert_eq!(atomic_before(&t, t.len()), Some(0));
    }

    #[test]
    fn code_block_detection() {
        let t = "hi\n```rust\nlet a = 1;\n```\nafter";
        assert!(!in_code_block(t, 1));
        assert!(!in_code_block(t, 5), "inside the fence marker");
        assert!(in_code_block(t, 10), "after the language");
        assert!(in_code_block(t, 14));
        assert!(in_code_block(t, 22), "start of closing line");
        assert!(!in_code_block(t, 25), "after closing fence");
        assert!(!in_code_block(t, t.len()));
        assert!(!in_code_block("```one line```", 6));
        assert!(in_code_block("```\nopen", 8));
        let b = code_block_at(t, 14).unwrap();
        assert_eq!(b.fence, 3);
        assert_eq!(b.lang, "rust");
        assert_eq!(&t[b.lang_start..b.lang_end], "rust");
        assert_eq!(b.end, 25);
        assert!(code_block_at(t, 1).is_none());
        assert!(code_block_at(t, t.len()).is_none());
        let open = code_block_at("x\n```\nabc", 8).unwrap();
        assert_eq!(open.lang, "");
        assert_eq!(open.end, 9);
    }

    #[test]
    fn code_lang_change_keeps_caret() {
        let t = "```rust\nlet a;\n```";
        let b = code_block_at(t, 10).unwrap();
        let e = set_code_lang(t, &b, "py", 10);
        assert_eq!(e.text, "```py\nlet a;\n```");
        assert_eq!(e.start, 8);
        let b = code_block_at("```\nx\n```", 4).unwrap();
        assert_eq!(
            set_code_lang("```\nx\n```", &b, "go", 4).text,
            "```go\nx\n```"
        );
    }

    #[test]
    fn replace_clamps() {
        let e = replace("héllo", 2, 2, "X");
        assert!(e.text.starts_with('h'));
        assert_eq!(replace("ab", 9, 0, "!").text, "!");
        assert_eq!(clamp("é", 1), 0);
    }
}
