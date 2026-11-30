//! DOM side of the rich editor.
//!
//! * [`render`] builds the contenteditable content from a parsed [`Doc`]
//!   with `createElement`/`createTextNode` only — never `innerHTML`, so no
//!   markup from the user (or a paste) can ever reach the DOM.
//! * [`read`] walks whatever the browser made of it after an edit and turns
//!   it back into the markdown string (chips contribute their `data-md`),
//!   mapping the DOM selection to byte offsets on the way.
//! * [`Layout::locate`] maps byte offsets back to DOM positions to restore
//!   the caret after a re-render.

use crate::logic::composer::markdown::{Chip, Doc, Line, LineKind, SpanKind};
use crate::logic::mentions::byte_to_utf16;
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, Node};

/// How a chip is displayed.
pub struct ChipView {
    pub label: String,
    /// Extra class (`mention`, `ce-emoji`, …).
    pub class: &'static str,
    /// Image URL (custom emoji).
    pub img: Option<String>,
}

const ZWSP: char = '\u{200B}';

enum SegKind {
    /// A text node holding exactly `src`.
    Text(String),
    /// A chip element, the `index`-th child of its line.
    Chip { index: u32 },
    /// Caret anchor after a chip (zero width, zero markdown length).
    Zwsp,
}

struct Seg {
    node: Node,
    start: usize,
    end: usize,
    kind: SegKind,
}

struct LineLayout {
    el: Element,
    start: usize,
    end: usize,
    segs: Vec<Seg>,
}

/// Byte offset ⇄ DOM position map of the last render.
pub struct Layout {
    lines: Vec<LineLayout>,
}

fn line_class(l: &Line) -> String {
    let mut c = String::from("ce-line");
    match l.kind {
        LineKind::Plain => {}
        LineKind::Heading(n) => c.push_str(&format!(" ce-h ce-h{n}")),
        LineKind::Subtext => c.push_str(" ce-sub"),
        LineKind::Bullet => c.push_str(" ce-li"),
        LineKind::Ordered => c.push_str(" ce-li ce-ol"),
        LineKind::FenceOpen => c.push_str(" ce-code ce-fence-open"),
        LineKind::Code => c.push_str(" ce-code"),
        LineKind::FenceClose => c.push_str(" ce-code ce-fence-close"),
    }
    if l.quote {
        c.push_str(" ce-quote");
    }
    c
}

fn el(doc: &Document, tag: &str, class: &str) -> Option<Element> {
    let e = doc.create_element(tag).ok()?;
    if !class.is_empty() {
        e.set_class_name(class);
    }
    Some(e)
}

/// Replace the editor content with `model`.
pub fn render(
    doc: &Document,
    root: &Element,
    model: &Doc,
    resolve: &dyn Fn(&Chip) -> ChipView,
) -> Layout {
    root.set_text_content(None);
    let mut lines = Vec::with_capacity(model.lines.len());
    let mut at = 0usize;
    for (i, line) in model.lines.iter().enumerate() {
        if i > 0 {
            at += 1;
        }
        let Some(line_el) = el(doc, "div", &line_class(line)) else {
            continue;
        };
        let start = at;
        let mut segs = Vec::with_capacity(line.spans.len());
        for (k, sp) in line.spans.iter().enumerate() {
            if sp.src.is_empty() {
                continue;
            }
            match &sp.kind {
                SpanKind::Chip(c) => {
                    let v = resolve(c);
                    let Some(chip) = el(doc, "span", &format!("ce-chip {}", v.class)) else {
                        continue;
                    };
                    let _ = chip.set_attribute("contenteditable", "false");
                    let _ = chip.set_attribute("data-md", &sp.src);
                    match v.img {
                        Some(src) => {
                            if let Some(img) = el(doc, "img", "custom-emoji") {
                                let _ = img.set_attribute("src", &src);
                                let _ = img.set_attribute("alt", &v.label);
                                let _ = img.set_attribute("draggable", "false");
                                let _ = chip.append_child(&img);
                            }
                        }
                        None => chip.set_text_content(Some(&v.label)),
                    }
                    let index = line_el.child_nodes().length();
                    let _ = line_el.append_child(&chip);
                    segs.push(Seg {
                        node: chip.into(),
                        start: at,
                        end: at + sp.len(),
                        kind: SegKind::Chip { index },
                    });
                    at += sp.len();
                    let text_follows = line.spans[k + 1..]
                        .iter()
                        .find(|s| !s.src.is_empty())
                        .is_some_and(|s| !matches!(s.kind, SpanKind::Chip(_)));
                    if !text_follows {
                        let t = doc.create_text_node(&ZWSP.to_string());
                        let _ = line_el.append_child(&t);
                        segs.push(Seg {
                            node: t.into(),
                            start: at,
                            end: at,
                            kind: SegKind::Zwsp,
                        });
                    }
                }
                kind => {
                    let mut classes = sp.style.classes();
                    match kind {
                        SpanKind::Marker => classes.insert(0, "md-mk"),
                        SpanKind::Link => classes.push("md-url"),
                        _ => {}
                    }
                    let Some(span) = el(doc, "span", &classes.join(" ")) else {
                        continue;
                    };
                    let t = doc.create_text_node(&sp.src);
                    let _ = span.append_child(&t);
                    let _ = line_el.append_child(&span);
                    segs.push(Seg {
                        node: t.into(),
                        start: at,
                        end: at + sp.len(),
                        kind: SegKind::Text(sp.src.clone()),
                    });
                    at += sp.len();
                }
            }
        }
        if segs.is_empty()
            && let Some(br) = el(doc, "br", "")
        {
            let _ = line_el.append_child(&br);
        }
        let _ = root.append_child(&line_el);
        lines.push(LineLayout {
            el: line_el,
            start,
            end: at,
            segs,
        });
    }
    Layout { lines }
}

impl Layout {
    /// DOM position (node, offset) for a byte offset in the source.
    pub fn locate(&self, pos: usize) -> Option<(Node, u32)> {
        let line = self
            .lines
            .iter()
            .find(|l| pos >= l.start && pos <= l.end)
            .or_else(|| self.lines.last())?;
        let pos = pos.clamp(line.start, line.end);
        for seg in &line.segs {
            match &seg.kind {
                SegKind::Text(src) if pos >= seg.start && pos <= seg.end => {
                    return Some((seg.node.clone(), byte_to_utf16(src, pos - seg.start) as u32));
                }
                SegKind::Chip { index } if pos == seg.start => {
                    return Some((line.el.clone().into(), *index));
                }
                SegKind::Chip { index } if pos > seg.start && pos < seg.end => {
                    return Some((line.el.clone().into(), index + 1));
                }
                SegKind::Zwsp if pos == seg.start => return Some((seg.node.clone(), 1)),
                _ => {}
            }
        }
        Some((line.el.clone().into(), line.el.child_nodes().length()))
    }
}

/// A selection endpoint (node + DOM offset).
pub type Mark = (Node, u32);

struct Reader {
    out: String,
    pending: bool,
    blocks: usize,
    marks: [Option<Mark>; 2],
    found: [Option<(usize, bool)>; 2],
}

fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "DIV"
            | "P"
            | "LI"
            | "PRE"
            | "BLOCKQUOTE"
            | "UL"
            | "OL"
            | "H1"
            | "H2"
            | "H3"
            | "H4"
            | "H5"
            | "H6"
    )
}

impl Reader {
    fn record(&mut self, i: usize) {
        if self.found[i].is_none() {
            self.found[i] = Some((self.out.len(), self.pending));
        }
    }

    fn flush(&mut self) {
        if self.pending {
            self.out.push('\n');
            self.pending = false;
        }
    }

    fn mark_is(&self, i: usize, node: &Node) -> Option<u32> {
        self.marks[i]
            .as_ref()
            .filter(|(n, _)| n == node)
            .map(|(_, o)| *o)
    }

    fn walk_children(&mut self, node: &Node) {
        let kids = node.child_nodes();
        let n = kids.length();
        for idx in 0..n {
            for i in 0..2 {
                if self.mark_is(i, node) == Some(idx) {
                    self.record(i);
                }
            }
            if let Some(k) = kids.item(idx) {
                self.walk(&k);
            }
        }
        for i in 0..2 {
            if self.mark_is(i, node).is_some_and(|o| o >= n) {
                self.record(i);
            }
        }
    }

    fn walk(&mut self, node: &Node) {
        match node.node_type() {
            Node::TEXT_NODE => {
                let data = node.node_value().unwrap_or_default();
                let offs = [self.mark_is(0, node), self.mark_is(1, node)];
                let mut units = 0u32;
                for c in data.chars() {
                    for (i, o) in offs.iter().enumerate() {
                        if *o == Some(units) {
                            self.record(i);
                        }
                    }
                    units += c.len_utf16() as u32;
                    if c == ZWSP || c == '\u{FEFF}' {
                        continue;
                    }
                    self.flush();
                    self.out.push(if c == '\u{A0}' { ' ' } else { c });
                }
                for (i, o) in offs.iter().enumerate() {
                    if o.is_some() {
                        self.record(i);
                    }
                }
            }
            Node::ELEMENT_NODE => {
                let Some(e) = node.dyn_ref::<Element>() else {
                    return;
                };
                if let Some(md) = e.get_attribute("data-md") {
                    let mut after = [false; 2];
                    for (i, a) in after.iter_mut().enumerate() {
                        if let Some((mn, mo)) = self.marks[i].clone()
                            && (&mn == node || node.contains(Some(&mn)))
                        {
                            if &mn == node && mo == 0 {
                                self.record(i);
                            } else {
                                *a = true;
                            }
                        }
                    }
                    self.flush();
                    self.out.push_str(&md);
                    for (i, a) in after.iter().enumerate() {
                        if *a {
                            self.record(i);
                        }
                    }
                    return;
                }
                let tag = e.tag_name().to_ascii_uppercase();
                if tag == "BR" {
                    self.flush();
                    self.pending = true;
                    return;
                }
                let block = is_block(&tag);
                if block {
                    if !self.out.is_empty() || self.blocks > 0 {
                        self.pending = true;
                    }
                    self.blocks += 1;
                }
                self.walk_children(node);
                if block {
                    self.pending = true;
                }
            }
            _ => {}
        }
    }

    fn finish(self) -> (String, [Option<usize>; 2]) {
        let out = self.out;
        let fix = |f: Option<(usize, bool)>| {
            f.map(|(at, was_pending)| {
                if was_pending && out.as_bytes().get(at) == Some(&b'\n') {
                    at + 1
                } else {
                    at
                }
            })
        };
        let found = [fix(self.found[0]), fix(self.found[1])];
        (out, found)
    }
}

/// Read the editor content back as markdown, plus the byte offsets of the
/// given selection marks (anchor, focus) when they are inside `root`.
pub fn read(
    root: &Element,
    anchor: Option<Mark>,
    focus: Option<Mark>,
) -> (String, Option<usize>, Option<usize>) {
    let mut r = Reader {
        out: String::new(),
        pending: false,
        blocks: 0,
        marks: [anchor, focus],
        found: [None, None],
    };
    r.walk_children(root);
    let (out, [a, f]) = r.finish();
    (out, a, f)
}

/// The window selection's (anchor, focus) if both are inside `root`.
pub fn selection_marks(root: &Element) -> Option<(Mark, Mark)> {
    let sel = web_sys::window()?.get_selection().ok()??;
    let a = sel.anchor_node()?;
    let f = sel.focus_node()?;
    let inside = |n: &Node| root.contains(Some(n));
    (inside(&a) && inside(&f)).then(|| ((a, sel.anchor_offset()), (f, sel.focus_offset())))
}

/// Put the window selection at DOM positions.
pub fn set_selection(anchor: &Mark, focus: &Mark) {
    if let Some(sel) = web_sys::window().and_then(|w| w.get_selection().ok().flatten()) {
        let _ = sel.set_base_and_extent(&anchor.0, anchor.1, &focus.0, focus.1);
    }
}

/// Viewport rect of the current (non-collapsed) selection.
pub fn selection_rect() -> Option<web_sys::DomRect> {
    let sel = web_sys::window()?.get_selection().ok()??;
    if sel.range_count() == 0 {
        return None;
    }
    let r = sel.get_range_at(0).ok()?.get_bounding_client_rect();
    (r.width() > 0.0 || r.height() > 0.0).then_some(r)
}
