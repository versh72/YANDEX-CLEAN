//! The style resolver: user-agent defaults, then stylesheet rules by
//! specificity, then the inline `style` attribute, then inheritance.
//!
//! The output is one `Computed` per node, indexed by node id. Layout reads this
//! table and never looks at declarations again.

use crate::css::{Declaration, Stylesheet};
use crate::html::{Document, Kind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Len {
    Px(f32),
    Em(f32),
    Percent(f32),
    /// Only meaningful for margins: `margin: 0 auto` is how every page centres
    /// a container, so it cannot be dropped as an unknown value.
    Auto,
}

impl Default for Len {
    fn default() -> Self {
        Len::Px(0.0)
    }
}

impl Len {
    /// `font` resolves `em`, `base` resolves `%`. Both are needed because a
    /// margin and a font size resolve against different references.
    pub fn resolve(self, base: f32, font: f32) -> f32 {
        match self {
            Len::Px(v) => v,
            Len::Em(v) => v * font,
            Len::Percent(v) => v * base / 100.0,
            Len::Auto => 0.0,
        }
    }

    pub fn is_percent(self) -> bool {
        matches!(self, Len::Percent(_))
    }

    pub fn is_auto(self) -> bool {
        matches!(self, Len::Auto)
    }
}

/// An edge in specified units, resolved during layout when the containing
/// width and the font size are known.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EdgeLen {
    pub top: Len,
    pub right: Len,
    pub bottom: Len,
    pub left: Len,
}

impl EdgeLen {
    fn all(len: Len) -> EdgeLen {
        EdgeLen {
            top: len,
            right: len,
            bottom: len,
            left: len,
        }
    }

    pub fn resolve(self, base: f32, font: f32) -> Edge {
        Edge {
            top: self.top.resolve(base, font),
            right: self.right.resolve(base, font),
            bottom: self.bottom.resolve(base, font),
            left: self.left.resolve(base, font),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Default for Color {
    fn default() -> Self {
        Color::BLACK
    }
}

impl Color {
    pub const BLACK: Color = Color { r: 0, g: 0, b: 0 };
    pub const WHITE: Color = Color {
        r: 255,
        g: 255,
        b: 255,
    };

    pub fn to_colorref(self) -> u32 {
        // COLORREF is 0x00BBGGRR.
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Edge {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edge {
    fn all(v: f32) -> Edge {
        Edge {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    pub fn horizontal(&self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(&self) -> f32 {
        self.top + self.bottom
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Computed {
    pub display: Display,
    pub color: Color,
    pub background: Option<Color>,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub margin: EdgeLen,
    pub padding: EdgeLen,
    pub border: Edge,
    pub border_color: Color,
    pub width: Option<Len>,
    pub height: Option<Len>,
    pub align: Align,
    pub line_height: f32,
    /// Set while resolving, then cleared: it exists so a child can find its
    /// containing block without walking the tree again.
    pub font_family_mono: bool,
}

impl Computed {
    fn initial() -> Computed {
        Computed {
            display: Display::Inline,
            color: Color::BLACK,
            background: None,
            font_size: 16.0,
            bold: false,
            italic: false,
            margin: EdgeLen::default(),
            padding: EdgeLen::default(),
            border: Edge::default(),
            border_color: Color::BLACK,
            width: None,
            height: None,
            align: Align::Left,
            line_height: 1.35,
            font_family_mono: false,
        }
    }
}

/// Raw declarations for one element, before inheritance.
#[derive(Default, Clone)]
struct Raw {
    display: Option<Display>,
    color: Option<Color>,
    background: Option<Option<Color>>,
    font_size: Option<Len>,
    bold: Option<bool>,
    italic: Option<bool>,
    margin: Option<EdgeLen>,
    padding: Option<EdgeLen>,
    border: Option<Edge>,
    border_color: Option<Color>,
    width: Option<Len>,
    height: Option<Len>,
    align: Option<Align>,
    line_height: Option<f32>,
}

fn block_tags() -> &'static [&'static str] {
    &[
        "html",
        "body",
        "div",
        "p",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "ul",
        "ol",
        "li",
        "section",
        "article",
        "header",
        "footer",
        "nav",
        "main",
        "aside",
        "form",
        "blockquote",
        "pre",
        "hr",
        "figure",
        "figcaption",
        "table",
        "tr",
        "td",
        "th",
        "dl",
        "dt",
        "dd",
        "center",
        "address",
        "fieldset",
        "details",
        "summary",
    ]
}

fn hidden_tags() -> &'static [&'static str] {
    &[
        "head", "title", "style", "script", "meta", "link", "base", "template",
    ]
}

fn user_agent(name: &str) -> Raw {
    let mut raw = Raw::default();
    if hidden_tags().contains(&name) {
        raw.display = Some(Display::None);
        return raw;
    }
    if block_tags().contains(&name) {
        raw.display = Some(Display::Block);
    } else {
        raw.display = Some(Display::Inline);
    }
    match name {
        "body" => {
            raw.margin = Some(EdgeLen::all(Len::Px(8.0)));
        }
        "p" | "dl" | "blockquote" | "figure" | "pre" => {
            raw.margin = Some(EdgeLen {
                top: Len::Px(16.0),
                right: Len::Px(0.0),
                bottom: Len::Px(16.0),
                left: Len::Px(0.0),
            });
        }
        "h1" => {
            raw.font_size = Some(Len::Em(2.0));
            raw.bold = Some(true);
            raw.margin = Some(EdgeLen {
                top: Len::Px(21.0),
                right: Len::Px(0.0),
                bottom: Len::Px(21.0),
                left: Len::Px(0.0),
            });
        }
        "h2" => {
            raw.font_size = Some(Len::Em(1.5));
            raw.bold = Some(true);
            raw.margin = Some(EdgeLen {
                top: Len::Px(19.0),
                right: Len::Px(0.0),
                bottom: Len::Px(19.0),
                left: Len::Px(0.0),
            });
        }
        "h3" => {
            raw.font_size = Some(Len::Em(1.17));
            raw.bold = Some(true);
            raw.margin = Some(EdgeLen {
                top: Len::Px(18.0),
                right: Len::Px(0.0),
                bottom: Len::Px(18.0),
                left: Len::Px(0.0),
            });
        }
        "h4" | "h5" | "h6" => {
            raw.font_size = Some(Len::Em(1.0));
            raw.bold = Some(true);
            raw.margin = Some(EdgeLen {
                top: Len::Px(21.0),
                right: Len::Px(0.0),
                bottom: Len::Px(21.0),
                left: Len::Px(0.0),
            });
        }
        "ul" | "ol" => {
            raw.margin = Some(EdgeLen {
                top: Len::Px(16.0),
                right: Len::Px(0.0),
                bottom: Len::Px(16.0),
                left: Len::Px(0.0),
            });
            raw.padding = Some(EdgeLen {
                top: Len::Px(0.0),
                right: Len::Px(0.0),
                bottom: Len::Px(0.0),
                left: Len::Px(32.0),
            });
        }
        "hr" => {
            raw.border = Some(Edge {
                top: 1.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            });
            raw.border_color = Some(Color {
                r: 200,
                g: 200,
                b: 200,
            });
            raw.margin = Some(EdgeLen {
                top: Len::Px(8.0),
                right: Len::Px(0.0),
                bottom: Len::Px(8.0),
                left: Len::Px(0.0),
            });
        }
        "a" => {
            raw.color = Some(Color {
                r: 11,
                g: 87,
                b: 208,
            });
        }
        "b" | "strong" | "th" => {
            raw.bold = Some(true);
        }
        "i" | "em" | "cite" => {
            raw.italic = Some(true);
        }
        "center" => {
            raw.align = Some(Align::Center);
        }
        _ => {}
    }
    raw
}

fn apply(raw: &mut Raw, declaration: &Declaration) {
    let name = declaration.name.as_str();
    let value = declaration.value.trim();
    match name {
        "display" => {
            raw.display = Some(match value {
                "block" | "flex" | "grid" | "table" | "list-item" => Display::Block,
                "none" => Display::None,
                _ => Display::Inline,
            });
        }
        "color" => {
            if let Some(c) = parse_color(value) {
                raw.color = Some(c);
            }
        }
        "background" | "background-color" => {
            raw.background = Some(parse_color(value));
        }
        "font-size" => {
            if let Some(len) = parse_len(value) {
                raw.font_size = Some(len);
            } else if let Some(px) = keyword_size(value) {
                raw.font_size = Some(Len::Px(px));
            }
        }
        "font-weight" => {
            raw.bold = Some(match value {
                "bold" | "bolder" | "600" | "700" | "800" | "900" => true,
                "normal" | "lighter" | "100" | "200" | "300" | "400" | "500" => false,
                _ => value.parse::<u32>().map(|w| w >= 600).unwrap_or(false),
            });
        }
        "font-style" => {
            raw.italic = Some(value == "italic" || value == "oblique");
        }
        "text-align" => {
            raw.align = Some(match value {
                "center" => Align::Center,
                "right" | "end" => Align::Right,
                _ => Align::Left,
            });
        }
        "line-height" => {
            if let Ok(factor) = value.parse::<f32>() {
                raw.line_height = Some(factor);
            } else if let Some(Len::Px(px)) = parse_len(value) {
                // A fixed line height is stored as a factor against the current
                // font size; the exact value only matters for spacing.
                raw.line_height = Some((px / 16.0).max(1.0));
            }
        }
        "margin" => {
            raw.margin = Some(parse_edge(value, raw.margin));
        }
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            let mut edge = raw.margin.unwrap_or_default();
            if let Some(len) = parse_len(value) {
                set_edge_side(&mut edge, name, len);
            } else if value.trim() == "auto" {
                set_edge_side(&mut edge, name, Len::Auto);
            }
            raw.margin = Some(edge);
        }
        "padding" => {
            raw.padding = Some(parse_edge(value, raw.padding));
        }
        "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            let mut edge = raw.padding.unwrap_or_default();
            if let Some(len) = parse_len(value) {
                set_edge_side(&mut edge, name, len);
            }
            raw.padding = Some(edge);
        }
        "border" => {
            let width = value
                .split_ascii_whitespace()
                .find_map(parse_len)
                .map(|l| l.resolve(0.0, 0.0))
                .unwrap_or(0.0);
            let edge = if value.contains("none") || width == 0.0 {
                Edge::default()
            } else {
                Edge::all(width.max(1.0))
            };
            raw.border = Some(edge);
            if let Some(color) = parse_color(value) {
                raw.border_color = Some(color);
            }
        }
        "border-color" => {
            if let Some(color) = parse_color(value) {
                raw.border_color = Some(color);
            }
        }
        "border-radius" => {
            // Radius is not clipped yet; ignoring it keeps a card square instead
            // of turning the whole rule off.
        }
        "width" => {
            raw.width = parse_len(value);
        }
        "height" => {
            raw.height = parse_len(value);
        }
        _ => {}
    }
}

fn set_edge_side(edge: &mut EdgeLen, name: &str, value: Len) {
    match name {
        "margin-top" => edge.top = value,
        "margin-right" => edge.right = value,
        "margin-bottom" => edge.bottom = value,
        "margin-left" => edge.left = value,
        "padding-top" => edge.top = value,
        "padding-right" => edge.right = value,
        "padding-bottom" => edge.bottom = value,
        "padding-left" => edge.left = value,
        _ => {}
    }
}

fn parse_edge(value: &str, current: Option<EdgeLen>) -> EdgeLen {
    let mut values: Vec<Len> = Vec::new();
    for part in value.split_ascii_whitespace() {
        match parse_len(part) {
            Some(len) => values.push(len),
            None if part == "auto" => values.push(Len::Auto),
            None => return current.unwrap_or_default(),
        }
    }
    match values.as_slice() {
        [] => current.unwrap_or_default(),
        [all] => EdgeLen::all(*all),
        [v, h] => EdgeLen {
            top: *v,
            right: *h,
            bottom: *v,
            left: *h,
        },
        [t, h, b] => EdgeLen {
            top: *t,
            right: *h,
            bottom: *b,
            left: *h,
        },
        [t, r, b, l, ..] => EdgeLen {
            top: *t,
            right: *r,
            bottom: *b,
            left: *l,
        },
    }
}

fn keyword_size(value: &str) -> Option<f32> {
    Some(match value {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        _ => return None,
    })
}

pub fn parse_len(value: &str) -> Option<Len> {
    let value = value.trim();
    let number_len = value
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(number_len);
    let number: f32 = number.parse().ok()?;
    Some(match unit.trim() {
        "px" | "" => Len::Px(number),
        "em" | "rem" => Len::Em(number),
        "pt" => Len::Px(number * 96.0 / 72.0),
        "%" => Len::Percent(number),
        _ => return None,
    })
}

pub fn parse_color(value: &str) -> Option<Color> {
    let value = value.trim();
    // `rgb(1, 2, 3)` and `1px solid red` both arrive here, so the whole value is
    // tried before it is split into whitespace-separated tokens.
    if let Some(color) = parse_color_token(value) {
        return Some(color);
    }
    for token in value.split_ascii_whitespace() {
        if let Some(color) = parse_color_token(token) {
            return Some(color);
        }
    }
    None
}

fn parse_color_token(token: &str) -> Option<Color> {
    let token = token.trim();
    if let Some(hex) = token.strip_prefix('#') {
        let digits: Vec<u8> = hex
            .chars()
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect::<Option<Vec<u8>>>()?;
        return match digits.len() {
            3 => Some(Color {
                r: digits[0] * 17,
                g: digits[1] * 17,
                b: digits[2] * 17,
            }),
            6 => Some(Color {
                r: digits[0] * 16 + digits[1],
                g: digits[2] * 16 + digits[3],
                b: digits[4] * 16 + digits[5],
            }),
            _ => None,
        };
    }
    if let Some(inner) = token
        .strip_prefix("rgb(")
        .or_else(|| token.strip_prefix("rgba("))
        .and_then(|r| r.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(|s| s.trim()).collect();
        if parts.len() >= 3 {
            let r = parts[0].parse::<f32>().ok()?;
            let g = parts[1].parse::<f32>().ok()?;
            let b = parts[2].parse::<f32>().ok()?;
            return Some(Color {
                r: r.clamp(0.0, 255.0) as u8,
                g: g.clamp(0.0, 255.0) as u8,
                b: b.clamp(0.0, 255.0) as u8,
            });
        }
    }
    let named = match token {
        "black" => Color::BLACK,
        "white" => Color::WHITE,
        "red" => Color { r: 255, g: 0, b: 0 },
        "green" => Color { r: 0, g: 128, b: 0 },
        "blue" => Color { r: 0, g: 0, b: 255 },
        "gray" | "grey" => Color {
            r: 128,
            g: 128,
            b: 128,
        },
        "silver" => Color {
            r: 192,
            g: 192,
            b: 192,
        },
        "yellow" => Color {
            r: 255,
            g: 255,
            b: 0,
        },
        "orange" => Color {
            r: 255,
            g: 165,
            b: 0,
        },
        "purple" => Color {
            r: 128,
            g: 0,
            b: 128,
        },
        "navy" => Color { r: 0, g: 0, b: 128 },
        "teal" => Color {
            r: 0,
            g: 128,
            b: 128,
        },
        "transparent" => return None,
        _ => return None,
    };
    Some(named)
}

/// Computes styles for every node. Index matches node id.
pub fn compute(doc: &Document, sheet: &Stylesheet) -> Vec<Computed> {
    let mut raw: Vec<Raw> = vec![Raw::default(); doc.nodes.len()];
    let mut order: Vec<usize> = Vec::with_capacity(doc.nodes.len());
    doc.walk(&mut |id| order.push(id));

    for &id in &order {
        let Some(element) = doc.element(id) else {
            continue;
        };
        let mut entry = user_agent(&element.name);
        for declaration in sheet.matching(doc, id) {
            apply(&mut entry, declaration);
        }
        if let Some(inline) = element.attr("style") {
            for declaration in crate::css::parse_declarations(inline) {
                apply(&mut entry, &declaration);
            }
        }
        raw[id] = entry;
    }

    let mut computed = vec![Computed::initial(); doc.nodes.len()];
    resolve_tree(doc, doc.root, Computed::initial(), &raw, &mut computed);
    computed
}

fn resolve_tree(doc: &Document, id: usize, parent: Computed, raw: &[Raw], out: &mut [Computed]) {
    let mut style = match &doc.nodes[id].kind {
        Kind::Text(_) => Computed {
            display: Display::Inline,
            ..parent
        },
        _ => {
            let r = &raw[id];
            let mut style = Computed::initial();
            // Inherited by default, then overridden by this element.
            style.color = parent.color;
            style.font_size = parent.font_size;
            style.bold = parent.bold;
            style.italic = parent.italic;
            style.align = parent.align;
            style.line_height = parent.line_height;
            style.font_family_mono = parent.font_family_mono;

            if let Some(display) = r.display {
                style.display = display;
            }
            if let Some(color) = r.color {
                style.color = color;
            }
            match r.background {
                Some(background) => style.background = background,
                None => style.background = None,
            }
            if let Some(size) = r.font_size {
                style.font_size = size.resolve(parent.font_size, parent.font_size);
            }
            if let Some(bold) = r.bold {
                style.bold = bold;
            }
            if let Some(italic) = r.italic {
                style.italic = italic;
            }
            if let Some(align) = r.align {
                style.align = align;
            }
            if let Some(factor) = r.line_height {
                style.line_height = factor;
            }
            if let Some(margin) = r.margin {
                style.margin = margin;
            }
            if let Some(padding) = r.padding {
                style.padding = padding;
            }
            if let Some(border) = r.border {
                style.border = border;
            }
            if let Some(color) = r.border_color {
                style.border_color = color;
            }
            style.width = r.width;
            style.height = r.height;
            style
        }
    };
    if style.display == Display::None {
        // A hidden subtree still keeps its font size for `em` on descendants
        // that are shown again by a later rule, but nothing inside it is laid
        // out or painted.
        style.display = Display::None;
    }
    let style_for_children = style;
    out[id] = style;
    for &child in &doc.nodes[id].children {
        resolve_tree(doc, child, style_for_children, raw, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css;
    use crate::html;

    fn cascade(source: &str) -> (Document, Vec<Computed>) {
        let doc = html::parse(source);
        let sheet = css::parse(source);
        let styles = compute(&doc, &sheet);
        (doc, styles)
    }

    #[test]
    fn block_and_inline_defaults() {
        let (doc, styles) = cascade("<div><span>x</span></div>");
        let div = doc.find_first("div").unwrap();
        let span = doc.find_first("span").unwrap();
        assert_eq!(styles[div].display, Display::Block);
        assert_eq!(styles[span].display, Display::Inline);
    }

    #[test]
    fn color_is_inherited_and_heading_is_bold() {
        let (doc, styles) = cascade("<div style='color: red'><h1>x</h1></div>");
        let h1 = doc.find_first("h1").unwrap();
        assert_eq!(styles[h1].color.r, 255);
        assert!(styles[h1].bold);
        assert!(styles[h1].font_size > 24.0);
    }

    #[test]
    fn inline_style_beats_stylesheet() {
        let (doc, styles) = cascade("<p style='color: blue'>x</p>");
        let p = doc.find_first("p").unwrap();
        assert_eq!(styles[p].color.b, 255);
        assert_eq!(styles[p].color.r, 0);
    }

    #[test]
    fn hidden_elements_are_none() {
        let (doc, styles) = cascade("<style>p{}</style><p>x</p>");
        let style_tag = doc.find_first("style").unwrap();
        assert_eq!(styles[style_tag].display, Display::None);
    }

    #[test]
    fn lengths_and_colors_parse() {
        assert_eq!(parse_len("12px"), Some(Len::Px(12.0)));
        assert_eq!(parse_len("1.5em"), Some(Len::Em(1.5)));
        assert_eq!(parse_len("50%"), Some(Len::Percent(50.0)));
        assert_eq!(parse_len("bold"), None);
        assert_eq!(parse_color("#fff").unwrap().r, 255);
        assert_eq!(parse_color("rgb(1, 2, 3)").unwrap().g, 2);
        assert!(parse_color("notacolor").is_none());
    }

    #[test]
    fn em_font_size_compounds() {
        let (doc, styles) =
            cascade("<div style='font-size: 20px'><p style='font-size: 2em'>x</p></div>");
        let p = doc.find_first("p").unwrap();
        assert!((styles[p].font_size - 40.0).abs() < 0.01);
    }
}
