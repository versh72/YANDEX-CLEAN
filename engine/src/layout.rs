//! Block and inline layout.
//!
//! The box tree is built from the DOM, then laid out top-down with the
//! containing width known and the height returned upward. Inline content wraps
//! into lines through the `Metrics` backend, so the same layout code produces
//! the same result whether text is measured by GDI or by the test stub.

use crate::html::{Document, Kind};
use crate::style::{Align, Computed, Display, Edge};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }
}

/// One run of text and the node whose computed style applies to it.
#[derive(Debug, Clone)]
pub struct TextRun {
    pub text: String,
    pub style_of: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Line {
    pub runs: Vec<TextRun>,
    pub rect: Rect,
    /// Baseline offset from the top of the line box.
    pub baseline: f32,
}

#[derive(Debug, Clone, Default)]
pub struct BoxNode {
    /// Node that produced this box. Anonymous boxes reuse their parent's.
    pub node: usize,
    pub rect: Rect,
    pub content: Rect,
    /// Inline content of this box. Non-empty only when the box holds text.
    pub runs: Vec<TextRun>,
    pub lines: Vec<Line>,
    pub children: Vec<BoxNode>,
    pub anonymous: bool,
    /// Margins resolved during layout, kept for painting borders and for the
    /// parent's margin collapsing.
    pub margin: Edge,
}

pub trait Metrics {
    fn measure(&self, text: &str, style: &Computed) -> f32;
}

/// Fallback used by tests and by `--dump`: half the font size per character is
/// wrong for a real font, but it is stable and needs no device context.
pub struct ApproxMetrics;

impl Metrics for ApproxMetrics {
    fn measure(&self, text: &str, style: &Computed) -> f32 {
        let per_char = style.font_size * if style.bold { 0.52 } else { 0.48 };
        text.chars().count() as f32 * per_char
    }
}

/// Builds the box tree from `<body>`, or from the document when there is no body.
pub fn build(doc: &Document, styles: &[Computed]) -> BoxNode {
    let root = doc
        .find_first("body")
        .or_else(|| {
            doc.nodes[doc.root]
                .children
                .iter()
                .copied()
                .find(|&id| styles[id].display != Display::None)
        })
        .unwrap_or(doc.root);

    let mut node = BoxNode {
        node: root,
        ..BoxNode::default()
    };
    if styles[root].display != Display::None {
        build_children(doc, styles, root, &mut node);
    }
    node
}

fn build_children(doc: &Document, styles: &[Computed], node: usize, out: &mut BoxNode) {
    let mut pending: Vec<TextRun> = Vec::new();

    for &child in &doc.nodes[node].children {
        match &doc.nodes[child].kind {
            Kind::Text(text) => {
                let collapsed = collapse_whitespace(text);
                if collapsed.trim().is_empty() && pending.is_empty() {
                    continue;
                }
                pending.push(TextRun {
                    text: collapsed,
                    style_of: child,
                });
            }
            Kind::Element(element) => match styles[child].display {
                Display::None => {}
                Display::Inline => {
                    if element.name == "br" {
                        pending.push(TextRun {
                            text: "\n".to_string(),
                            style_of: child,
                        });
                    } else {
                        collect_inline(doc, styles, child, &mut pending);
                    }
                }
                Display::Block => {
                    flush_inline(styles, node, &mut pending, out);
                    let mut boxed = BoxNode {
                        node: child,
                        ..BoxNode::default()
                    };
                    build_children(doc, styles, child, &mut boxed);
                    out.children.push(boxed);
                }
            },
            Kind::Document => {}
        }
    }
    flush_inline(styles, node, &mut pending, out);
}

fn flush_inline(styles: &[Computed], node: usize, pending: &mut Vec<TextRun>, out: &mut BoxNode) {
    let _ = styles;
    if pending.is_empty() {
        return;
    }
    out.children.push(BoxNode {
        node,
        runs: std::mem::take(pending),
        anonymous: true,
        ..BoxNode::default()
    });
}

fn collect_inline(doc: &Document, styles: &[Computed], node: usize, out: &mut Vec<TextRun>) {
    if styles[node].display == Display::None {
        return;
    }
    for &child in &doc.nodes[node].children {
        match &doc.nodes[child].kind {
            Kind::Text(text) => out.push(TextRun {
                text: collapse_whitespace(text),
                style_of: child,
            }),
            Kind::Element(element) => {
                if styles[child].display == Display::None {
                    continue;
                }
                if element.name == "br" {
                    out.push(TextRun {
                        text: "\n".to_string(),
                        style_of: child,
                    });
                    continue;
                }
                collect_inline(doc, styles, child, out);
            }
            Kind::Document => {}
        }
    }
}

/// Collapses runs of whitespace into one space, which is what `white-space:
/// normal` means. A non-breaking space is a character, not a break.
pub fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !space {
                out.push(' ');
                space = true;
            }
        } else {
            out.push(ch);
            space = false;
        }
    }
    out
}

/// Lays out the tree for a viewport of `width`. Returns the content height.
pub fn layout(root: &mut BoxNode, width: f32, styles: &[Computed], metrics: &dyn Metrics) -> f32 {
    layout_box(root, 0.0, 0.0, width, styles, metrics);
    root.rect.bottom()
}

/// Positions one box and its descendants, returning the border-box height.
fn layout_box(
    b: &mut BoxNode,
    x: f32,
    y: f32,
    containing_w: f32,
    styles: &[Computed],
    metrics: &dyn Metrics,
) -> f32 {
    let style = &styles[b.node];
    let font = style.font_size;

    let (margin, padding, border) = if b.anonymous {
        // An anonymous box carries no box model of its own; it exists so that
        // inline content between two blocks has somewhere to live.
        (Edge::default(), Edge::default(), Edge::default())
    } else {
        (
            style.margin.resolve(containing_w, font),
            style.padding.resolve(containing_w, font),
            style.border,
        )
    };
    b.margin = margin;

    let fixed_width = style
        .width
        .map(|len| len.resolve(containing_w, font).max(0.0));

    let width = match fixed_width {
        Some(w) => w,
        None => (containing_w - margin.horizontal() - padding.horizontal() - border.horizontal())
            .max(0.0),
    };

    // `margin: 0 auto` centres a fixed-width block; without this every card on
    // every page hugs the left edge. Only the left margin moves the box, so the
    // right one is computed and dropped.
    let free = (containing_w - width - padding.horizontal() - border.horizontal()).max(0.0);
    let mut margin_left = margin.left;
    if style.margin.left.is_auto() {
        margin_left = if style.margin.right.is_auto() {
            free / 2.0
        } else {
            (free - margin.right).max(0.0)
        };
    }

    b.rect.x = (x + margin_left).round();
    b.rect.y = y.round();
    b.rect.w = (width + padding.horizontal() + border.horizontal()).round();
    b.content.x = (b.rect.x + border.left + padding.left).round();
    b.content.y = (b.rect.y + border.top + padding.top).round();
    b.content.w = width;

    let mut content_height = 0.0;
    if !b.runs.is_empty() {
        b.lines = lay_out_lines(&b.runs, b.content, styles, metrics);
        content_height = b
            .lines
            .last()
            .map(|line| line.rect.bottom() - b.content.y)
            .unwrap_or(0.0);
    }

    if !b.children.is_empty() {
        let mut cursor = b.content.y;
        let mut previous_bottom: Option<f32> = None;
        for child in &mut b.children {
            let child_margin = child_margin(child, styles, b.content.w);
            let gap = match previous_bottom {
                // Adjacent vertical margins collapse: the larger one wins.
                Some(previous) => previous.max(child_margin.top),
                None => child_margin.top,
            };
            cursor += gap;
            let height = layout_box(child, b.content.x, cursor, b.content.w, styles, metrics);
            cursor += height;
            previous_bottom = Some(child_margin.bottom);
        }
        if let Some(bottom) = previous_bottom {
            cursor += bottom;
        }
        content_height = content_height.max(cursor - b.content.y);
    }

    if let Some(len) = style.height {
        content_height = content_height.max(len.resolve(containing_w, font).max(0.0));
    }

    b.content.h = content_height.round();
    b.rect.h = (content_height + padding.vertical() + border.vertical()).round();
    b.rect.h
}

fn child_margin(child: &BoxNode, styles: &[Computed], containing_w: f32) -> Edge {
    if child.anonymous {
        Edge::default()
    } else {
        let style = &styles[child.node];
        style.margin.resolve(containing_w, style.font_size)
    }
}

/// Breaks the runs into lines that fit `content.w`, honouring `text-align`.
fn lay_out_lines(
    runs: &[TextRun],
    content: Rect,
    styles: &[Computed],
    metrics: &dyn Metrics,
) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut current: Vec<TextRun> = Vec::new();
    let mut current_w = 0.0f32;
    let mut current_h = 0.0f32;
    let mut y = content.y;

    let flush = |current: &mut Vec<TextRun>,
                 current_w: &mut f32,
                 current_h: &mut f32,
                 y: &mut f32,
                 lines: &mut Vec<Line>| {
        if current.is_empty() {
            *current_w = 0.0;
            *current_h = 0.0;
            return;
        }
        // A trailing space at the end of a line is not drawn and must not
        // count towards the width used for alignment.
        if let Some(last) = current.last_mut() {
            let trimmed = last.text.trim_end().to_string();
            *current_w -= metrics_width(last, styles, metrics);
            last.text = trimmed;
            *current_w += metrics_width(last, styles, metrics);
        }
        let height = (*current_h).max(16.0);
        let runs = std::mem::take(current);
        let align = styles[runs[0].style_of].align;
        let x = match align {
            Align::Left => content.x,
            Align::Center => content.x + (content.w - *current_w).max(0.0) / 2.0,
            Align::Right => content.x + (content.w - *current_w).max(0.0),
        };
        lines.push(Line {
            runs,
            rect: Rect {
                x: x.round(),
                y: (*y).round(),
                w: *current_w,
                h: height,
            },
            baseline: height * 0.8,
        });
        *y += height;
        *current_w = 0.0;
        *current_h = 0.0;
    };

    for run in runs {
        let style = &styles[run.style_of];
        for (piece, is_space) in split_words(&run.text) {
            let piece_text = piece;
            if piece_text == "\n" {
                flush(
                    &mut current,
                    &mut current_w,
                    &mut current_h,
                    &mut y,
                    &mut lines,
                );
                continue;
            }
            let piece_run = TextRun {
                text: piece_text,
                style_of: run.style_of,
            };
            let piece_w = metrics.measure(&piece_run.text, style);
            let would_overflow = current_w + piece_w > content.w && !current.is_empty();
            if would_overflow && !is_space {
                flush(
                    &mut current,
                    &mut current_w,
                    &mut current_h,
                    &mut y,
                    &mut lines,
                );
            }
            if is_space && current.is_empty() {
                // A space at the start of a line is dropped, not indented.
                continue;
            }
            current_w += piece_w;
            current_h = current_h.max(style.font_size * style.line_height);
            current.push(piece_run);
        }
    }
    flush(
        &mut current,
        &mut current_w,
        &mut current_h,
        &mut y,
        &mut lines,
    );
    lines
}

fn metrics_width(run: &TextRun, styles: &[Computed], metrics: &dyn Metrics) -> f32 {
    metrics.measure(&run.text, &styles[run.style_of])
}

/// Splits a run into words and single spaces. A `\n` is emitted on its own.
fn split_words(text: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut word = String::new();
    for ch in text.chars() {
        match ch {
            '\n' => {
                if !word.is_empty() {
                    out.push((std::mem::take(&mut word), false));
                }
                out.push(("\n".to_string(), false));
            }
            ' ' => {
                if !word.is_empty() {
                    out.push((std::mem::take(&mut word), false));
                }
                out.push((" ".to_string(), true));
            }
            _ => word.push(ch),
        }
    }
    if !word.is_empty() {
        out.push((word, false));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css;
    use crate::html;
    use crate::style;

    fn layout_of(source: &str, width: f32) -> (Document, Vec<Computed>, BoxNode) {
        let doc = html::parse(source);
        let sheet = css::parse(source);
        let styles = style::compute(&doc, &sheet);
        let mut root = build(&doc, &styles);
        layout(&mut root, width, &styles, &ApproxMetrics);
        (doc, styles, root)
    }

    fn line_count(b: &BoxNode) -> usize {
        b.lines.len() + b.children.iter().map(line_count).sum::<usize>()
    }

    #[test]
    fn block_children_stack_vertically() {
        let (_doc, _styles, root) = layout_of(
            "<body style='margin:0'><div style='height:10px'></div><div style='height:20px'></div></body>",
            100.0,
        );
        assert_eq!(root.rect.w, 100.0);
        let first = &root.children[0];
        let second = &root.children[1];
        assert!(first.rect.y < second.rect.y);
        assert!((root.rect.h - 30.0).abs() < 1.0, "root h {}", root.rect.h);
    }

    #[test]
    fn body_margin_shrinks_the_line_box_not_the_page() {
        let (_doc, _styles, root) =
            layout_of("<body><div style='height:10px'></div></body>", 100.0);
        assert_eq!(root.rect.w, 84.0);
        assert_eq!(root.children[0].rect.x, 8.0);
    }

    #[test]
    fn text_wraps_into_multiple_lines() {
        let (_doc, _styles, root) = layout_of(
            "<body style='margin:0'><p style='margin:0'>word word word word word word</p></body>",
            60.0,
        );
        let paragraph = &root.children[0];
        assert!(line_count(paragraph) > 1, "{}", line_count(paragraph));
    }

    #[test]
    fn auto_margins_centre_a_fixed_width_block() {
        let (_doc, _styles, root) = layout_of(
            "<body style='margin:0'><div style='width:50px;margin:0 auto'></div></body>",
            200.0,
        );
        let child = &root.children[0];
        assert!((child.rect.x - 75.0).abs() < 1.0, "x {}", child.rect.x);
    }

    #[test]
    fn nested_blocks_use_the_parent_content_width() {
        let (_doc, _styles, root) = layout_of(
            "<body style='margin:0'><div style='padding:10px'><div style='height:5px'></div></div></body>",
            100.0,
        );
        let outer = &root.children[0];
        let inner = &outer.children[0];
        assert_eq!(inner.rect.w, 80.0);
    }

    #[test]
    fn inline_text_gives_a_line_box() {
        let (_doc, _styles, root) = layout_of(
            "<body style='margin:0'><p style='margin:0'>hi</p></body>",
            500.0,
        );
        let p = &root.children[0];
        assert_eq!(line_count(p), 1);
        assert!(p.rect.h > 10.0, "p h {}", p.rect.h);
    }

    #[test]
    fn whitespace_collapses() {
        assert_eq!(collapse_whitespace("a   b\n\tc"), "a b c");
    }
}
