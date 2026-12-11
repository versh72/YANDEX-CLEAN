//! CSS parsing, selector matching and the cascade order.
//!
//! Supports what a page actually uses to lay out: type, class, id and universal
//! selectors, descendant combinators, comma groups, and declarations in the
//! common property set. Anything unknown is kept and ignored by the style
//! resolver rather than treated as a parse error.

use crate::html::{Document, Element};

#[derive(Debug, Clone, PartialEq)]
pub struct Declaration {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Simple {
    Universal,
    Tag(String),
    Class(String),
    Id(String),
}

/// A selector is a chain of compound selectors joined by descendant
/// combinators: `#main .card p` becomes three compounds, outermost first.
#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    pub compounds: Vec<Vec<Simple>>,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub selector: Selector,
    pub declarations: Vec<Declaration>,
    /// Source order, used to break specificity ties the way the spec does.
    pub order: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
}

impl Stylesheet {
    pub fn add(&mut self, other: Stylesheet) {
        let base = self.rules.len();
        for (i, mut rule) in other.rules.into_iter().enumerate() {
            rule.order = base + i;
            self.rules.push(rule);
        }
    }

    /// Declarations that apply to one element, weakest first, so a later entry
    /// overwrites an earlier one. Inline styles are applied by the resolver and
    /// therefore are not included here.
    pub fn matching(&self, doc: &Document, node: usize) -> Vec<&Declaration> {
        let mut hits: Vec<(u32, usize, &Declaration)> = Vec::new();
        let Some(element) = doc.element(node) else {
            return Vec::new();
        };
        for rule in &self.rules {
            if matches_selector(doc, node, element, &rule.selector) {
                let weight = specificity(&rule.selector);
                for declaration in &rule.declarations {
                    hits.push((weight, rule.order, declaration));
                }
            }
        }
        hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        hits.into_iter().map(|(_, _, d)| d).collect()
    }
}

/// (ids, classes, tags) packed into one integer, the same ordering the cascade
/// uses. Higher wins; 100 per class keeps tags from outranking a class.
pub fn specificity(selector: &Selector) -> u32 {
    let mut ids = 0;
    let mut classes = 0;
    let mut tags = 0;
    for compound in &selector.compounds {
        for simple in compound {
            match simple {
                Simple::Id(_) => ids += 1,
                Simple::Class(_) => classes += 1,
                Simple::Tag(_) => tags += 1,
                Simple::Universal => {}
            }
        }
    }
    ids * 10_000 + classes * 100 + tags
}

fn matches_simple(element: &Element, simple: &Simple) -> bool {
    match simple {
        Simple::Universal => true,
        Simple::Tag(name) => element.name == *name,
        Simple::Class(name) => element.classes().any(|c| c == name),
        Simple::Id(name) => element.attr("id") == Some(name.as_str()),
    }
}

fn matches_compound(element: &Element, compound: &[Simple]) -> bool {
    compound
        .iter()
        .all(|simple| matches_simple(element, simple))
}

impl Selector {
    /// Right-to-left match: the last compound must be the element itself, and
    /// every earlier compound must match some ancestor, in order.
    fn matches(&self, doc: &Document, node: usize, element: &Element) -> bool {
        let Some(last) = self.compounds.last() else {
            return false;
        };
        if !matches_compound(element, last) {
            return false;
        }
        let mut remaining = &self.compounds[..self.compounds.len() - 1];
        let mut current = doc.nodes[node].parent;
        while !remaining.is_empty() {
            let Some(ancestor) = current else {
                return false;
            };
            let Some(parent_element) = doc.element(ancestor) else {
                current = doc.nodes[ancestor].parent;
                continue;
            };
            if matches_compound(parent_element, &remaining[remaining.len() - 1]) {
                remaining = &remaining[..remaining.len() - 1];
            }
            current = doc.nodes[ancestor].parent;
        }
        true
    }
}

fn matches_selector(doc: &Document, node: usize, element: &Element, selector: &Selector) -> bool {
    selector.matches(doc, node, element)
}

/// Parses a stylesheet. Errors are local: a rule that cannot be understood is
/// skipped, and the rest of the sheet still applies.
pub fn parse(text: &str) -> Stylesheet {
    let clean = strip_comments(text);
    let mut sheet = Stylesheet::default();
    let bytes = clean.as_bytes();
    let mut i = 0;
    let mut order = 0;

    while i < bytes.len() {
        // Selector list runs to the opening brace.
        let selector_start = i;
        let mut brace = None;
        while i < bytes.len() {
            match bytes[i] {
                b'{' => {
                    brace = Some(i);
                    break;
                }
                // A stray `}` means the sheet is broken; skip it.
                b'}' => i += 1,
                _ => i += 1,
            }
        }
        let Some(brace) = brace else { break };
        let selector_text = clean[selector_start..brace].trim();
        i = brace + 1;

        let body_start = i;
        let mut depth = 1;
        while i < bytes.len() {
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        let body = &clean[body_start..i.min(clean.len())];
        if i < bytes.len() {
            i += 1;
        }

        if selector_text.starts_with('@') {
            // `@media` needs a viewport to evaluate; the declarations inside it
            // are still worth keeping for a desktop window, so they are parsed
            // as if the condition held.
            if let Some(inner) = body.find('{') {
                if let Some(close) = body.rfind('}') {
                    let nested = parse(&body[inner + 1..close]);
                    sheet.add(nested);
                }
            }
            continue;
        }

        let declarations = parse_declarations(body);
        if declarations.is_empty() {
            continue;
        }
        for selector in parse_selector_list(selector_text) {
            sheet.rules.push(Rule {
                selector,
                declarations: declarations.clone(),
                order,
            });
            order += 1;
        }
    }

    sheet
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

pub fn parse_declarations(body: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    // `;` inside a string or a `url(...)` is not a separator, so the split is
    // done by hand rather than with `split(';')`.
    let mut depth = 0i32;
    let mut in_string: Option<char> = None;
    let mut start = 0;
    let bytes = body.as_bytes();
    for (i, &byte) in bytes.iter().enumerate() {
        let ch = byte as char;
        if let Some(quote) = in_string {
            if ch == quote {
                in_string = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_string = Some(ch),
            '(' => depth += 1,
            ')' => depth -= 1,
            ';' if depth <= 0 => {
                push_declaration(&mut out, &body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    push_declaration(&mut out, &body[start..]);
    out
}

fn push_declaration(out: &mut Vec<Declaration>, chunk: &str) {
    let chunk = chunk.trim();
    if chunk.is_empty() {
        return;
    }
    let Some((name, value)) = chunk.split_once(':') else {
        return;
    };
    let name = name.trim().to_ascii_lowercase();
    let value = value
        .trim()
        .trim_end_matches("!important")
        .trim()
        .to_string();
    if name.is_empty() || value.is_empty() {
        return;
    }
    out.push(Declaration { name, value });
}

pub fn parse_selector_list(text: &str) -> Vec<Selector> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let bytes = text.as_bytes();
    for (i, &byte) in bytes.iter().enumerate() {
        match byte as char {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth <= 0 => {
                if let Some(selector) = parse_selector(&text[start..i]) {
                    out.push(selector);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    if let Some(selector) = parse_selector(&text[start..]) {
        out.push(selector);
    }
    out
}

/// Parses one complex selector. Unsupported syntax (`:hover`, `>`, `+`) is
/// stripped to its leftmost usable part so the rule still applies somewhere
/// instead of nowhere.
pub fn parse_selector(text: &str) -> Option<Selector> {
    let text = text.trim();
    if text.is_empty() || text.contains(':') || text.contains('[') {
        // Pseudo-classes depend on interaction state the engine does not track
        // yet; dropping the whole rule would lose real styling, so the part
        // before the colon is kept when there is one.
        let head = text.split(':').next().unwrap_or("").trim();
        if head.is_empty() || head.contains('[') {
            return None;
        }
        return parse_selector(head);
    }
    let mut compounds = Vec::new();
    for chunk in text.split_ascii_whitespace() {
        let mut compound = Vec::new();
        let mut current = String::new();
        let mut chars = chunk.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '.' | '#' => {
                    if !current.is_empty() {
                        compound.push(classify(&current));
                        current.clear();
                    }
                    let mut name = String::new();
                    while let Some(&next) = chars.peek() {
                        if next == '.' || next == '#' {
                            break;
                        }
                        name.push(next);
                        chars.next();
                    }
                    if name.is_empty() {
                        continue;
                    }
                    if ch == '.' {
                        compound.push(Simple::Class(name));
                    } else {
                        compound.push(Simple::Id(name));
                    }
                }
                '*' => {
                    if current.is_empty() {
                        compound.push(Simple::Universal);
                    }
                }
                '>' | '+' | '~' => {}
                _ => current.push(ch),
            }
        }
        if !current.is_empty() {
            compound.push(classify(&current));
        }
        if !compound.is_empty() {
            compounds.push(compound);
        }
    }
    if compounds.is_empty() {
        return None;
    }
    Some(Selector { compounds })
}

fn classify(name: &str) -> Simple {
    if name == "*" {
        Simple::Universal
    } else {
        Simple::Tag(name.to_ascii_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html;

    #[test]
    fn parses_rules_and_declarations() {
        let sheet = parse("body { color: #000; margin: 0 } .a, #b p { color: red }");
        assert_eq!(sheet.rules.len(), 3);
        assert_eq!(sheet.rules[0].declarations.len(), 2);
    }

    #[test]
    fn specificity_orders_id_over_class_over_tag() {
        let id = parse_selector("#a").unwrap();
        let class = parse_selector(".a").unwrap();
        let tag = parse_selector("div").unwrap();
        assert!(specificity(&id) > specificity(&class));
        assert!(specificity(&class) > specificity(&tag));
    }

    #[test]
    fn descendant_selectors_match_ancestors() {
        let doc = html::parse("<div class='card'><p>x</p></div>");
        let sheet = parse(".card p { color: red }");
        let p = doc.find_first("p").unwrap();
        assert!(!sheet.matching(&doc, p).is_empty());

        let doc = html::parse("<div><span><p>x</p></span></div>");
        let p = doc.find_first("p").unwrap();
        assert!(sheet.matching(&doc, p).is_empty());
    }

    #[test]
    fn later_rules_win_at_equal_specificity() {
        let doc = html::parse("<p>x</p>");
        let sheet = parse("p { color: red } p { color: blue }");
        let p = doc.find_first("p").unwrap();
        let decls = sheet.matching(&doc, p);
        assert_eq!(decls.last().unwrap().value, "blue");
    }

    #[test]
    fn declarations_split_respects_strings_and_functions() {
        let decls = parse_declarations("background: url(a;b.png); font-family: 'a;b'; color: #fff");
        assert_eq!(decls.len(), 3);
        assert_eq!(decls[0].value, "url(a;b.png)");
    }

    #[test]
    fn broken_sheet_does_not_hang_or_panic() {
        for bad in ["", "{", "}", "p {", "p { color", "@media", "p { a: b } }"] {
            let _ = parse(bad);
        }
    }
}
