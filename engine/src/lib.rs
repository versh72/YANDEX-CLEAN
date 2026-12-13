//! A browser engine written from scratch in Rust.
//!
//! Nothing here wraps Chromium, WebView2 or Electron. The pipeline is:
//!
//! ```text
//! bytes -> html::parse -> css::parse -> style::compute -> layout::build
//!       -> layout::layout -> paint::Renderer -> window or PNG
//! ```
//!
//! Every stage is a plain module with no unsafe except in `paint`, where GDI
//! needs raw handles. The dependency list is one crate: `windows-sys`.

pub mod crypto;
pub mod css;
pub mod ecdsa;
pub mod html;
pub mod layout;
pub mod net;
pub mod paint;
pub mod png;
pub mod rsa;
pub mod style;
pub mod tls;
pub mod x509;

use std::path::{Path, PathBuf};

pub use html::Document;

/// Everything a page needs after parsing: the tree and the combined stylesheet.
pub struct Parsed {
    pub doc: Document,
    pub sheet: css::Stylesheet,
}

/// Parses a document and collects its CSS from `<style>` blocks, local
/// `<link rel="stylesheet">` files and stylesheets served over the network.
/// `page_url` is what relative `href`s resolve against, so a site that links
/// `/w/load.php?..` gets its styling instead of a wall of text.
pub fn parse_page(source: &str, base: Option<&Path>, page_url: Option<&str>) -> Parsed {
    let doc = html::parse(source);
    let mut css_text = String::new();

    for id in doc.find_all("style") {
        let kind = doc.element(id).and_then(|e| e.attr("type"));
        if matches!(kind, Some(t) if !t.contains("css")) {
            continue;
        }
        css_text.push_str(&doc.text_content(id));
        css_text.push('\n');
    }

    if let Some(base) = base {
        for id in doc.find_all("link") {
            let element = match doc.element(id) {
                Some(e) => e,
                None => continue,
            };
            let is_stylesheet = element
                .attr("rel")
                .map(|rel| {
                    rel.split_ascii_whitespace()
                        .any(|r| r.eq_ignore_ascii_case("stylesheet"))
                })
                .unwrap_or(false);
            if !is_stylesheet {
                continue;
            }
            let Some(href) = element.attr("href") else {
                continue;
            };
            let path = resolve_path(base, href);
            if let Ok(text) = std::fs::read_to_string(&path) {
                css_text.push_str(&text);
                css_text.push('\n');
            }
        }
    }

    // Stylesheets served over the network. This is what separates a page that
    // looks like a document from a page that looks like a wall of text, and the
    // TLS layer is already here, so there is no reason to skip them.
    let mut remote = 0usize;
    for id in doc.find_all("link") {
        if remote >= 12 {
            break;
        }
        let Some(element) = doc.element(id) else {
            continue;
        };
        let is_stylesheet = element
            .attr("rel")
            .map(|rel| {
                rel.split_ascii_whitespace()
                    .any(|r| r.eq_ignore_ascii_case("stylesheet"))
            })
            .unwrap_or(false);
        if !is_stylesheet {
            continue;
        }
        let Some(href) = element.attr("href") else {
            continue;
        };
        let href = href.trim();
        let target = if href.starts_with("//") {
            format!("https:{href}")
        } else if href.starts_with("http://") || href.starts_with("https://") {
            href.to_string()
        } else if let Some(page_url) = page_url {
            // Root-relative and plain-relative hrefs, the common case.
            net::join_url(page_url, href)
        } else {
            continue;
        };
        if !target.starts_with("https://") {
            continue;
        }
        match net::fetch_text(&target) {
            Ok(text) if text.len() < 4 * 1024 * 1024 => {
                css_text.push_str(&text);
                css_text.push('\n');
                remote += 1;
            }
            _ => {}
        }
    }

    Parsed {
        doc,
        sheet: css::parse(&css_text),
    }
}

fn resolve_path(base: &Path, href: &str) -> PathBuf {
    let href = href.split(['?', '#']).next().unwrap_or(href);
    if Path::new(href).is_absolute() {
        return PathBuf::from(href);
    }
    let joined = base.join(href);
    // A page is often written with forward slashes on Windows.
    PathBuf::from(joined.to_string_lossy().replace('/', "\\"))
}

/// Directory a loaded page belongs to, used to resolve relative asset paths.
pub fn base_dir(url: &str) -> Option<PathBuf> {
    let path = url.strip_prefix("file://").unwrap_or(url);
    if path.starts_with("http://") || path.starts_with("https://") {
        return None;
    }
    Path::new(path).parent().map(|p| p.to_path_buf())
}

/// Document title for the window caption, or the URL when there is none.
pub fn title_of(doc: &Document) -> String {
    doc.find_first("title")
        .map(|id| doc.text_content(id).trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_default()
}

/// Renders a page that could not be loaded, so a failure is visible instead of
/// a blank window. This is part of the engine, not an error path bolted on.
pub fn error_page(message: &str) -> String {
    format!(
        "<!doctype html><html><head><title>yc-engine</title></head>\
         <body style=\"margin:0;padding:32px;font-family:Segoe UI;background:#14161a;color:#e8eaed\">\
         <h1 style=\"margin:0 0 12px;font-size:22px;color:#ff6b6b\">Could not load</h1>\
         <pre style=\"font-size:13px;color:#9aa0a6;white-space:pre-wrap\">{}</pre>\
         </body></html>",
        message
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_blocks_reach_the_cascade() {
        let parsed = parse_page("<style>p { color: red }</style><p>x</p>", None, None);
        let p = parsed.doc.find_first("p").unwrap();
        let styles = style::compute(&parsed.doc, &parsed.sheet);
        assert_eq!(styles[p].color.r, 255);
    }

    #[test]
    fn title_is_extracted() {
        let doc = html::parse("<title>Hello</title><p>x</p>");
        assert_eq!(title_of(&doc), "Hello");
    }

    #[test]
    fn error_page_escapes_the_message() {
        let page = error_page("<script>");
        assert!(page.contains("&lt;script&gt;"));
        assert!(!page.contains("<script>"));
    }
}
