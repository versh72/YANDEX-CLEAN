//! HTML tokenizer and tree builder.
//!
//! Not a specification-complete parser: it handles the parts a rendering engine
//! needs to make a decision — elements, attributes, text, comments, doctype,
//! character references — and it never panics on malformed input. Every
//! unterminated construct is closed at end of input rather than treated as a
//! fatal error, because a browser that stops at the first bad byte is a browser
//! that shows a white window on half the real web.

/// One element in the tree.
#[derive(Debug, Clone)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class")
            .unwrap_or("")
            .split_ascii_whitespace()
            .filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Clone)]
pub enum Kind {
    Document,
    Element(Element),
    Text(String),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: Kind,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct Document {
    pub nodes: Vec<Node>,
    pub root: usize,
}

impl Document {
    pub fn element(&self, id: usize) -> Option<&Element> {
        match &self.nodes[id].kind {
            Kind::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn text(&self, id: usize) -> Option<&str> {
        match &self.nodes[id].kind {
            Kind::Text(t) => Some(t),
            _ => None,
        }
    }

    /// Concatenated text of every descendant, which is what `textContent`
    /// means and what the layout needs out of `<style>` and `<title>`.
    pub fn text_content(&self, id: usize) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: usize, out: &mut String) {
        match &self.nodes[id].kind {
            Kind::Text(t) => out.push_str(t),
            _ => {
                for &child in &self.nodes[id].children {
                    self.collect_text(child, out);
                }
            }
        }
    }

    /// Depth-first walk in document order.
    pub fn walk(&self, f: &mut impl FnMut(usize)) {
        self.walk_from(self.root, f);
    }

    fn walk_from(&self, id: usize, f: &mut impl FnMut(usize)) {
        f(id);
        for &child in &self.nodes[id].children {
            self.walk_from(child, f);
        }
    }

    pub fn find_first(&self, tag: &str) -> Option<usize> {
        let mut found = None;
        self.walk(&mut |id| {
            if found.is_none() {
                if let Some(e) = self.element(id) {
                    if e.name == tag {
                        found = Some(id);
                    }
                }
            }
        });
        found
    }

    pub fn find_all(&self, tag: &str) -> Vec<usize> {
        let mut out = Vec::new();
        self.walk(&mut |id| {
            if let Some(e) = self.element(id) {
                if e.name == tag {
                    out.push(id);
                }
            }
        });
        out
    }
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

fn is_void(name: &str) -> bool {
    VOID.contains(&name)
}

/// Builds a tree from HTML text. The document node is always index 0.
pub fn parse(input: &str) -> Document {
    let mut doc = Document {
        nodes: vec![Node {
            kind: Kind::Document,
            parent: None,
            children: Vec::new(),
        }],
        root: 0,
    };
    // Open elements, innermost last. The document node is never popped, so the
    // stack always has somewhere to attach a node to.
    let mut stack: Vec<usize> = vec![0];
    let mut tokenizer = Tokenizer::new(input);

    while let Some(token) = tokenizer.next_token() {
        match token {
            Token::Text(raw) => {
                let text = decode_entities(&raw);
                if text.is_empty() {
                    continue;
                }
                let parent = *stack.last().unwrap();
                // Adjacent text is one node: the tokenizer emits it in pieces
                // when an entity splits it, and two nodes would wrap apart.
                if let Some(&last) = doc.nodes[parent].children.last() {
                    if let Kind::Text(existing) = &mut doc.nodes[last].kind {
                        existing.push_str(&text);
                        continue;
                    }
                }
                let id = doc.nodes.len();
                doc.nodes.push(Node {
                    kind: Kind::Text(text),
                    parent: Some(parent),
                    children: Vec::new(),
                });
                doc.nodes[parent].children.push(id);
            }
            Token::StartTag {
                name,
                attrs,
                self_closing,
            } => {
                let parent = *stack.last().unwrap();
                let id = doc.nodes.len();
                doc.nodes.push(Node {
                    kind: Kind::Element(Element {
                        name: name.clone(),
                        attrs,
                    }),
                    parent: Some(parent),
                    children: Vec::new(),
                });
                doc.nodes[parent].children.push(id);
                if !self_closing && !is_void(&name) {
                    stack.push(id);
                }
            }
            Token::EndTag(name) => {
                // Walk up to the matching open element. An end tag with no
                // match is ignored, which is what a browser does.
                if let Some(pos) = stack.iter().rposition(|&id| match &doc.nodes[id].kind {
                    Kind::Element(e) => e.name == name,
                    _ => false,
                }) {
                    if pos > 0 {
                        stack.truncate(pos);
                    }
                }
            }
            Token::Comment | Token::Doctype => {}
        }
    }

    doc
}

enum Token {
    Text(String),
    StartTag {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    EndTag(String),
    Comment,
    Doctype,
}

struct Tokenizer<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Tokenizer<'a> {
    fn new(s: &'a str) -> Self {
        Tokenizer {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn next_token(&mut self) -> Option<Token> {
        if self.pos >= self.bytes.len() {
            return None;
        }
        if self.peek_at(0) != Some(b'<') {
            return Some(self.text());
        }
        match self.peek_at(1) {
            Some(b'!') => {
                if self.starts_with("<!--") {
                    self.skip_comment();
                    return Some(Token::Comment);
                }
                self.skip_to(b'>');
                Some(Token::Doctype)
            }
            Some(b'/') => {
                self.pos += 2;
                let name = self.tag_name().to_ascii_lowercase();
                self.skip_to(b'>');
                if name.is_empty() {
                    // A stray `</>` is text, not markup.
                    return Some(Token::Text("</>".to_string()));
                }
                Some(Token::EndTag(name))
            }
            Some(c) if c.is_ascii_alphabetic() => {
                self.pos += 1;
                let name = self.tag_name().to_ascii_lowercase();
                let mut attrs = Vec::new();
                let mut self_closing = false;
                loop {
                    self.skip_space();
                    match self.peek_at(0) {
                        None => break,
                        Some(b'>') => {
                            self.pos += 1;
                            break;
                        }
                        Some(b'/') => {
                            if self.peek_at(1) == Some(b'>') {
                                self_closing = true;
                                self.pos += 2;
                                break;
                            }
                            self.pos += 1;
                        }
                        Some(_) => {
                            let (key, value) = self.attribute();
                            if !key.is_empty() {
                                attrs.push((key, value));
                            }
                        }
                    }
                }
                Some(Token::StartTag {
                    name,
                    attrs,
                    self_closing,
                })
            }
            _ => {
                // `<` that opens nothing is ordinary text.
                self.pos += 1;
                Some(Token::Text("<".to_string()))
            }
        }
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.bytes[self.pos..].starts_with(prefix.as_bytes())
    }

    fn text(&mut self) -> Token {
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'<' {
            self.pos += 1;
        }
        Token::Text(String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned())
    }

    fn skip_comment(&mut self) {
        self.pos += 4;
        while self.pos < self.bytes.len() {
            if self.starts_with("-->") {
                self.pos += 3;
                return;
            }
            self.pos += 1;
        }
    }

    fn skip_to(&mut self, byte: u8) {
        while self.pos < self.bytes.len() {
            let current = self.bytes[self.pos];
            self.pos += 1;
            if current == byte {
                return;
            }
        }
    }

    fn skip_space(&mut self) {
        while matches!(
            self.peek_at(0),
            Some(b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
        ) {
            self.pos += 1;
        }
    }

    fn tag_name(&mut self) -> String {
        let start = self.pos;
        while matches!(self.peek_at(0), Some(c) if c.is_ascii_alphanumeric() || c == b'-' || c == b':' || c == b'_')
        {
            self.pos += 1;
        }
        String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
    }

    fn attribute(&mut self) -> (String, String) {
        let start = self.pos;
        while matches!(self.peek_at(0), Some(c) if !matches!(c, b'=' | b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r'))
        {
            self.pos += 1;
        }
        let key = String::from_utf8_lossy(&self.bytes[start..self.pos]).to_ascii_lowercase();
        self.skip_space();
        if self.peek_at(0) != Some(b'=') {
            return (key, String::new());
        }
        self.pos += 1;
        self.skip_space();
        let value = match self.peek_at(0) {
            Some(quote @ (b'"' | b'\'')) => {
                self.pos += 1;
                let start = self.pos;
                while let Some(c) = self.peek_at(0) {
                    if c == quote {
                        break;
                    }
                    self.pos += 1;
                }
                let raw = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
                if self.peek_at(0) == Some(quote) {
                    self.pos += 1;
                }
                raw
            }
            Some(_) => {
                let start = self.pos;
                while matches!(self.peek_at(0), Some(c) if !matches!(c, b'>' | b' ' | b'\t' | b'\n' | b'\r'))
                {
                    self.pos += 1;
                }
                String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
            }
            None => String::new(),
        };
        (key, decode_entities(&value))
    }
}

/// Decodes the character references that appear in real documents. Unknown
/// references are left as written, which is what browsers do.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'&' {
                i += 1;
            }
            out.push_str(&s[start..i]);
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && j - i < 12 && bytes[j] != b';' && bytes[j] != b'&' {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b';' {
            let name = &s[i + 1..j];
            if let Some(ch) = entity(name) {
                out.push(ch);
                i = j + 1;
                continue;
            }
        }
        out.push('&');
        i += 1;
    }
    out
}

fn entity(name: &str) -> Option<char> {
    let named = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "hellip" => '\u{2026}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "laquo" => '\u{ab}',
        "raquo" => '\u{bb}',
        "rsquo" => '\u{2019}',
        "lsquo" => '\u{2018}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "nbsp_placeholder" => ' ',
        _ => {
            if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                return u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
            }
            if let Some(dec) = name.strip_prefix('#') {
                return dec.parse::<u32>().ok().and_then(char::from_u32);
            }
            return None;
        }
    };
    Some(named)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_nested_tree() {
        let doc = parse("<div><p>hi</p></div>");
        let div = doc.find_first("div").unwrap();
        let p = doc.find_first("p").unwrap();
        assert_eq!(doc.nodes[p].parent, Some(div));
        assert_eq!(doc.text_content(p), "hi");
    }

    #[test]
    fn void_elements_do_not_swallow_siblings() {
        let doc = parse("<div><br><span>x</span></div>");
        let div = doc.find_first("div").unwrap();
        let span = doc.find_first("span").unwrap();
        assert_eq!(doc.nodes[span].parent, Some(div));
        assert_eq!(doc.find_all("span").len(), 1);
    }

    #[test]
    fn attributes_survive_quotes_and_entities() {
        let doc = parse(r#"<a href="x?a=1&amp;b=2" class='one two'>t</a>"#);
        let a = doc.find_first("a").unwrap();
        let el = doc.element(a).unwrap();
        assert_eq!(el.attr("href"), Some("x?a=1&b=2"));
        assert_eq!(el.classes().collect::<Vec<_>>(), vec!["one", "two"]);
    }

    #[test]
    fn unclosed_tags_are_closed_at_end_of_input() {
        let doc = parse("<div><p>text");
        let p = doc.find_first("p").unwrap();
        assert_eq!(doc.text_content(p), "text");
    }

    #[test]
    fn comments_and_doctype_disappear() {
        let doc = parse("<!DOCTYPE html><!-- hidden --><p>x</p>");
        assert_eq!(doc.find_all("p").len(), 1);
        let text = doc.text_content(doc.root);
        assert!(!text.contains("hidden"));
        assert!(text.contains('x'));
    }

    #[test]
    fn malformed_input_does_not_panic() {
        for bad in [
            "",
            "<",
            "</>",
            "<div",
            "<div class=",
            "<div class=>",
            "<!",
            "<!--",
            "&#xZZ;",
            "<p>> & <b",
        ] {
            let _ = parse(bad);
        }
    }

    #[test]
    fn numeric_entities_decode() {
        assert_eq!(decode_entities("&#65;&#x42;"), "AB");
        assert_eq!(decode_entities("&#xZZ;"), "&#xZZ;");
        assert_eq!(decode_entities("&nbsp;"), "\u{a0}");
    }
}
