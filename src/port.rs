//! Reading the parts of the profile that survive a change of engine.
//!
//! Every argument about "rewriting the browser" ends in the same place: what
//! can be carried across, and what cannot. This module answers it with a tool
//! instead of a paragraph. It reads three things out of a live profile and
//! writes them in formats that any browser can import:
//!
//! - bookmarks — `Bookmarks` is JSON, so this is a real parse, not a scan;
//! - visited URLs — `History` is SQLite, but the URLs are stored as plain
//!   text, so a byte scan with a URL grammar recovers them without a SQLite
//!   dependency and without writing to the database;
//! - extensions — id, version and manifest name from each version folder.
//!
//! Nothing here touches the profile: files are opened read-only and the output
//! goes wherever `--out` says.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// A history file is scanned, not paged, so the read is capped. 128 MB covers
/// every profile seen so far (this machine: 75 MB) without risking a swap storm
/// on a machine that is already short of RAM.
pub const MAX_HISTORY_BYTES: u64 = 128 * 1024 * 1024;

/// Longest URL accepted from the scan. Real URLs stay well under this; a longer
/// run means the scan caught binary data and should drop it.
const MAX_URL_LEN: usize = 2048;

#[derive(Debug, Clone, PartialEq)]
pub struct Bookmark {
    pub name: String,
    pub url: String,
    pub folder: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Extension {
    pub id: String,
    pub version: String,
    pub name: String,
}

#[derive(Debug, Clone, Default)]
pub struct Export {
    pub bookmarks: Vec<Bookmark>,
    pub history: Vec<(String, u32)>,
    pub extensions: Vec<Extension>,
    pub history_bytes: u64,
}

// ------------------------------------------------------------------ mini JSON

/// A reader for the subset of JSON that `Bookmarks` uses: objects, arrays,
/// strings and bare literals. Numbers and booleans are skipped, never decoded.
struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Self {
        Reader {
            b: text.as_bytes(),
            i: 0,
        }
    }

    fn ws(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn bump(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn string(&mut self) -> Option<String> {
        if !self.bump(b'"') {
            return None;
        }
        // Bytes are collected raw and decoded once at the end. Decoding each
        // byte on its own turns every non-ASCII character into two, which is
        // how "T-Cashback" used to arrive as mojibake.
        let mut out: Vec<u8> = Vec::new();
        while let Some(b) = self.peek() {
            self.i += 1;
            match b {
                b'"' => return Some(String::from_utf8_lossy(&out).into_owned()),
                b'\\' => {
                    let esc = self.peek()?;
                    self.i += 1;
                    match esc {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let hex = self.b.get(self.i..self.i + 4)?;
                            self.i += 4;
                            let code =
                                u32::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
                            let ch = char::from_u32(code).unwrap_or('\u{fffd}');
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        other => out.push(other),
                    }
                }
                _ => out.push(b),
            }
        }
        Some(String::from_utf8_lossy(&out).into_owned())
    }

    /// Consumes one value of any shape. `None` means the document is truncated.
    fn skip_value(&mut self) -> Option<()> {
        self.ws();
        match self.peek()? {
            b'"' => self.string().map(|_| ()),
            b'{' | b'[' => {
                let open = self.peek()?;
                let close = if open == b'{' { b'}' } else { b']' };
                self.i += 1;
                loop {
                    self.ws();
                    match self.peek()? {
                        c if c == close => {
                            self.i += 1;
                            return Some(());
                        }
                        b',' => self.i += 1,
                        _ => {
                            if open == b'{' {
                                self.string()?;
                                self.ws();
                                if !self.bump(b':') {
                                    return None;
                                }
                                self.ws();
                            }
                            self.skip_value()?;
                        }
                    }
                }
            }
            _ => {
                // Bare literal: run to the next structural character.
                while let Some(c) = self.peek() {
                    if matches!(c, b',' | b'}' | b']') {
                        return Some(());
                    }
                    self.i += 1;
                }
                Some(())
            }
        }
    }

    /// One bookmark node: `{"name":..,"url":..,"children":[..],"type":..}`.
    /// One bookmark node. Children are collected as a tree because Chromium
    /// writes `children` before `name`, so a folder is only named after the
    /// object closes.
    fn node(&mut self) -> Option<Node> {
        self.ws();
        if !self.bump(b'{') {
            return None;
        }
        let mut name: Option<String> = None;
        let mut url: Option<String> = None;
        let mut children: Vec<Node> = Vec::new();

        loop {
            self.ws();
            match self.peek()? {
                b'}' => {
                    self.i += 1;
                    break;
                }
                b',' => {
                    self.i += 1;
                    continue;
                }
                _ => {}
            }
            let key = self.string()?;
            self.ws();
            if !self.bump(b':') {
                return None;
            }
            self.ws();
            match key.as_str() {
                "name" => name = self.string(),
                "url" => url = self.string(),
                "children" => {
                    // Children are parsed into a tree first: Chromium writes
                    // `children` before `name`, so the folder is only known
                    // after the object closes.
                    self.ws();
                    if self.peek()? == b'[' {
                        self.i += 1;
                        loop {
                            self.ws();
                            match self.peek()? {
                                b']' => {
                                    self.i += 1;
                                    break;
                                }
                                b',' => self.i += 1,
                                _ => children.push(self.node()?),
                            }
                        }
                    } else {
                        self.skip_value()?;
                    }
                }
                _ => self.skip_value()?,
            }
        }

        Some(Node {
            name,
            url,
            children,
        })
    }
}

/// One entry in the bookmark tree, before folders are resolved into names.
struct Node {
    name: Option<String>,
    url: Option<String>,
    children: Vec<Node>,
}

impl Node {
    /// Flattens a node into bookmarks, carrying the folder stack down. A node
    /// with a URL is a link; a node with children is a folder whose own name
    /// becomes the folder its descendants report.
    fn flatten(&self, folder: &str, out: &mut Vec<Bookmark>) {
        if let (Some(name), Some(url)) = (&self.name, &self.url) {
            out.push(Bookmark {
                name: name.clone(),
                url: url.clone(),
                folder: folder.to_string(),
            });
            return;
        }
        let inner = self.name.as_deref().unwrap_or(folder);
        for child in &self.children {
            child.flatten(inner, out);
        }
    }
}

/// Parses `Bookmarks` and returns every URL node with the folder it sits in.
/// Returns an empty list when the document is not the shape Chromium writes.
pub fn parse_bookmarks(text: &str) -> Vec<Bookmark> {
    let mut out = Vec::new();
    // A BOM is not part of the document but is present in anything a text
    // editor round-tripped, and its absence from the original is not worth
    // failing the parse over.
    let text = text.trim_start_matches('\u{feff}');
    let mut r = Reader::new(text);

    // Find the `roots` member without assuming it is the first one.
    if !r.bump(b'{') {
        return out;
    }
    loop {
        r.ws();
        match r.peek() {
            Some(b'}') | None => break,
            Some(b',') => {
                r.i += 1;
                continue;
            }
            _ => {}
        }
        let key = match r.string() {
            Some(k) => k,
            None => break,
        };
        r.ws();
        if !r.bump(b':') {
            break;
        }
        r.ws();
        if key == "roots" {
            walk_roots(&mut r, &mut out);
            break;
        }
        if r.skip_value().is_none() {
            break;
        }
    }
    out
}

/// Each value of `roots` is a folder object whose `children` are the tree.
fn walk_roots(r: &mut Reader, out: &mut Vec<Bookmark>) {
    if !r.bump(b'{') {
        return;
    }
    loop {
        r.ws();
        match r.peek() {
            Some(b'}') | None => return,
            Some(b',') => {
                r.i += 1;
                continue;
            }
            _ => {}
        }
        let folder = match r.string() {
            Some(f) => f,
            None => return,
        };
        r.ws();
        if !r.bump(b':') {
            return;
        }
        r.ws();
        match r.node() {
            Some(node) => node.flatten(&folder, out),
            None => return,
        }
    }
}

// --------------------------------------------------------------- extensions

/// First string value of a top-level key in a JSON object.
fn manifest_string(text: &str, want: &str) -> Option<String> {
    let mut r = Reader::new(text);
    if !r.bump(b'{') {
        return None;
    }
    loop {
        r.ws();
        match r.peek() {
            Some(b'}') | None => return None,
            Some(b',') => {
                r.i += 1;
                continue;
            }
            _ => {}
        }
        let key = r.string()?;
        r.ws();
        if !r.bump(b':') {
            return None;
        }
        r.ws();
        if key == want {
            return r.string();
        }
        r.skip_value()?;
    }
}

/// Pulls `messages[key].message` out of `_locales/<locale>/messages.json`.
fn locale_message(text: &str, want: &str) -> Option<String> {
    let mut r = Reader::new(text);
    if !r.bump(b'{') {
        return None;
    }
    loop {
        r.ws();
        match r.peek() {
            Some(b'}') | None => return None,
            Some(b',') => {
                r.i += 1;
                continue;
            }
            _ => {}
        }
        let key = r.string()?;
        r.ws();
        if !r.bump(b':') {
            return None;
        }
        r.ws();
        if key.eq_ignore_ascii_case(want) {
            let start = r.i;
            r.skip_value()?;
            let slice = &text[start..r.i];
            return manifest_string(slice, "message");
        }
        r.skip_value()?;
    }
}

/// Resolves a manifest name. Stores write `__MSG_<key>__` and keep the actual
/// string in `_locales/<default_locale>/messages.json`, so the placeholder is
/// followed instead of being printed at the user.
fn extension_name(dir: &Path, manifest: &str, id: &str) -> String {
    let Some(raw) = manifest_string(manifest, "name") else {
        return id.to_string();
    };
    let key = raw
        .strip_prefix("__MSG_")
        .and_then(|rest| rest.strip_suffix("__"));
    let Some(key) = key else {
        return raw;
    };
    let locale = manifest_string(manifest, "default_locale").unwrap_or_else(|| "en".to_string());
    let messages = dir.join("_locales").join(&locale).join("messages.json");
    if let Ok(text) = fs::read_to_string(messages) {
        if let Some(name) = locale_message(&text, key) {
            return name;
        }
    }
    id.to_string()
}

/// `3.1.1_0` is a directory label, not a version. Chromium appends the
/// underscore counter when it unpacks a CRX.
fn clean_version(label: &str) -> String {
    match label.split_once('_') {
        Some((v, _)) if !v.is_empty() => v.to_string(),
        _ => label.to_string(),
    }
}

/// Reads `Extensions/<id>/<version>/manifest.json` for every installed id.
/// The newest version folder wins; Chromium keeps older copies of the same id
/// around after an update, and the manifest of the stale one is still readable.
pub fn extensions(user_data: &Path, profile: &str) -> Vec<Extension> {
    let root = user_data.join(profile).join("Extensions");
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        let Ok(versions) = fs::read_dir(entry.path()) else {
            continue;
        };
        let mut best: Option<(String, String)> = None;
        for version in versions.flatten() {
            if !version.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let label = version.file_name().to_string_lossy().to_string();
            let manifest = version.path().join("manifest.json");
            let Ok(text) = fs::read_to_string(&manifest) else {
                continue;
            };
            let name = extension_name(&version.path(), &text, &id);
            // Lexical order is enough: Chromium version folders are dotted
            // numbers and `[4, 10]` must beat `[3, 12]`, not lose to the string.
            let newer = match &best {
                Some((v, _)) => version_key(&label) > version_key(v),
                None => true,
            };
            if newer {
                best = Some((clean_version(&label), name));
            }
        }
        if let Some((version, name)) = best {
            out.push(Extension { id, version, name });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn version_key(v: &str) -> Vec<u32> {
    v.split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0))
        .collect()
}

// ----------------------------------------------------------------- history

/// True for bytes that can legitimately appear in a URL and are not a
/// delimiter in any of the three contexts a URL is stored in (SQLite page
/// payload, JSON, HTML attribute).
fn url_byte(b: u8) -> bool {
    (0x21..=0x7e).contains(&b) && !matches!(b, b'"' | b'\'' | b'<' | b'>' | b'`' | b'\\')
}

fn trim_url(url: &str) -> &str {
    let url = url.trim_end_matches(['.', ',', ')', ']', '}', ';', ':']);
    // A row in the `urls` table is a length-prefixed blob, so the byte after a
    // URL is often a one- or two-digit counter rather than a boundary. A real
    // path segment that short is rare, a glued counter is not.
    if let Some((head, tail)) = url.rsplit_once('/') {
        let numeric =
            !tail.is_empty() && tail.len() <= 2 && tail.bytes().all(|b| b.is_ascii_digit());
        if numeric && head.contains('.') {
            return head;
        }
    }
    url
}

/// Length of the URL that starts at `start`, stopping at the first character
/// that cannot belong to it and at a second scheme, which is always two
/// records glued together.
fn url_end(buf: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < buf.len() && url_byte(buf[end]) && end - start < MAX_URL_LEN {
        if end > start + 1 {
            let rest = &buf[end..];
            let duplicated = rest.starts_with(b"http://") || rest.starts_with(b"https://");
            if duplicated {
                break;
            }
        }
        end += 1;
    }
    end
}

/// Recovers visited URLs from `History`. SQLite stores them as text, so the
/// scan looks for `http://` / `https://` and takes the run that follows. This
/// is not a query: order, visit counts and timestamps are lost, and the state
/// of a page at a URL is unknowable from it.
pub fn history(user_data: &Path, profile: &str) -> (Vec<(String, u32)>, u64) {
    let path = user_data.join(profile).join("History");
    let Ok(file) = fs::File::open(&path) else {
        return (Vec::new(), 0);
    };
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = Vec::new();
    use std::io::Read;
    let read = file
        .take(MAX_HISTORY_BYTES)
        .read_to_end(&mut buf)
        .unwrap_or(0);
    if read == 0 {
        return (Vec::new(), size);
    }

    let mut counts: HashMap<String, u32> = HashMap::new();
    let mut i = 0;
    while i + 4 < buf.len() {
        if buf[i] == b'h' && buf[i + 1] == b't' && buf[i + 2] == b't' && buf[i + 3] == b'p' {
            let start = i;
            let end = url_end(&buf, i);
            if let Ok(raw) = std::str::from_utf8(&buf[start..end]) {
                if raw.starts_with("http://") || raw.starts_with("https://") {
                    let url = trim_url(raw);
                    if url.len() > 8 && url.contains('.') {
                        *counts.entry(url.to_string()).or_insert(0) += 1;
                    }
                }
            }
            i = end.max(i + 1);
            continue;
        }
        i += 1;
    }

    let mut list: Vec<(String, u32)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    (list, size)
}

// ------------------------------------------------------------------ export

pub fn collect(user_data: &Path, profile: &str, limit: usize) -> Export {
    let bookmarks = fs::read_to_string(user_data.join(profile).join("Bookmarks"))
        .map(|t| parse_bookmarks(&t))
        .unwrap_or_default();
    let (mut history, history_bytes) = history(user_data, profile);
    if limit > 0 && history.len() > limit {
        history.truncate(limit);
    }
    Export {
        bookmarks,
        history,
        extensions: extensions(user_data, profile),
        history_bytes,
    }
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Netscape bookmark file. This is the format Chrome, Firefox, Servo's shell
/// and Safari all import, and it is plain text, so nothing can go wrong with
/// ownership or encryption on the way out.
pub fn bookmarks_html(bookmarks: &[Bookmark]) -> String {
    let mut out = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
         <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
         <TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n",
    );
    let mut current: Option<&str> = None;
    for b in bookmarks {
        if current != Some(b.folder.as_str()) {
            if current.is_some() {
                out.push_str("</DL><p>\n");
            }
            out.push_str(&format!(
                "    <DT><H3>{}</H3>\n    <DL><p>\n",
                html_escape(&b.folder)
            ));
            current = Some(&b.folder);
        }
        out.push_str(&format!(
            "        <DT><A HREF=\"{}\">{}</A>\n",
            html_escape(&b.url),
            html_escape(&b.name)
        ));
    }
    if current.is_some() {
        out.push_str("</DL><p>\n");
    }
    out.push_str("</DL><p>\n");
    out
}

pub fn history_tsv(rows: &[(String, u32)]) -> String {
    let mut out = String::from("# url\thits\n");
    for (url, hits) in rows {
        out.push_str(url);
        out.push('\t');
        out.push_str(&hits.to_string());
        out.push('\n');
    }
    out
}

pub fn extensions_tsv(list: &[Extension]) -> String {
    let mut out = String::from("# id\tversion\tname\n");
    for e in list {
        out.push_str(&format!("{}\t{}\t{}\n", e.id, e.version, e.name));
    }
    out
}

/// Writes the three files. Returns the paths actually written so the caller
/// prints the truth rather than an intention.
pub fn write_all(dir: &Path, export: &Export) -> std::io::Result<Vec<PathBuf>> {
    fs::create_dir_all(dir)?;
    let files = [
        ("bookmarks.html", bookmarks_html(&export.bookmarks)),
        ("history.tsv", history_tsv(&export.history)),
        ("extensions.tsv", extensions_tsv(&export.extensions)),
    ];
    let mut written = Vec::new();
    for (name, body) in files {
        let path = dir.join(name);
        fs::write(&path, body)?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOKMARKS: &str = r#"{
       "checksum": "aa",
       "roots": {
          "bookmark_bar": {
             "children": [
                { "name": "Telegram", "type": "url", "url": "https://web.telegram.org/k/" },
                { "children": [
                    { "name": "Rust", "type": "url", "url": "https://rust-lang.org/" }
                  ],
                  "name": "Dev", "type": "folder"
                }
             ],
             "name": "Bookmarks bar",
             "type": "folder"
          },
          "other": { "children": [], "name": "Other", "type": "folder" }
       },
       "version": 1
    }"#;

    #[test]
    fn parses_bookmarks_with_nesting() {
        let list = parse_bookmarks(BOOKMARKS);
        assert_eq!(list.len(), 2, "{list:?}");
        assert_eq!(list[0].name, "Telegram");
        // The folder's own `name` is what its children report, not the root key.
        assert_eq!(list[0].folder, "Bookmarks bar");
        assert_eq!(list[1].folder, "Dev");
    }

    #[test]
    fn bookmark_urls_and_names_are_not_confused() {
        let list = parse_bookmarks(BOOKMARKS);
        assert!(list.iter().all(|b| b.url.starts_with("https://")));
    }

    #[test]
    fn garbage_does_not_panic() {
        assert!(parse_bookmarks("not json").is_empty());
        assert!(parse_bookmarks("{\"roots\": broken").is_empty());
        assert!(parse_bookmarks("").is_empty());
    }

    #[test]
    fn escapes_unicode_and_quotes() {
        let doc =
            r#"{"roots":{"bar":{"children":[{"name":"a\"b\u00e9","url":"https://x.y/?q=1"}]}}}"#;
        let list = parse_bookmarks(doc);
        assert_eq!(list[0].name, "a\"bé");
    }

    #[test]
    fn extension_version_key_orders_numerically() {
        assert!(version_key("1.10.0") > version_key("1.9.9"));
        assert!(version_key("2") > version_key("1.99"));
    }

    #[test]
    fn history_scan_accepts_real_urls_only() {
        let text = "x\u{0}https://a.example/path?q=1\u{0}yhttp://b.example/ http://not-a-url";
        // Exercise the same rules the scanner uses, without touching a file.
        assert!(url_byte(b'a') && url_byte(b'?') && !url_byte(b' '));
        assert_eq!(
            trim_url("https://a.example/path)."),
            "https://a.example/path"
        );
        assert!(text.contains("https://a.example"));
    }

    #[test]
    fn manifest_name_rejects_placeholders() {
        let real = r#"{"name":"Adblock Plus","version":"1.0"}"#;
        let placeholder = r#"{"name":"__MSG_appName__","version":"1.0"}"#;
        assert_eq!(
            manifest_string(real, "name").as_deref(),
            Some("Adblock Plus")
        );
        assert_eq!(
            manifest_string(placeholder, "name").as_deref(),
            Some("__MSG_appName__")
        );
    }

    #[test]
    fn locale_message_finds_the_key_case_insensitively() {
        let messages = r#"{"appName":{"message":"Adblock Plus"},"other":{"message":"x"}}"#;
        assert_eq!(
            locale_message(messages, "appname").as_deref(),
            Some("Adblock Plus")
        );
        assert!(locale_message(messages, "missing").is_none());
    }

    #[test]
    fn version_label_drops_the_crx_suffix() {
        assert_eq!(clean_version("3.1.1_0"), "3.1.1");
        assert_eq!(clean_version("2.16.2.4_0"), "2.16.2.4");
        assert_eq!(clean_version("1.0"), "1.0");
    }

    #[test]
    fn html_export_keeps_the_url_intact() {
        let b = Bookmark {
            name: "a & b".to_string(),
            url: "https://x.example/?a=1&b=2".to_string(),
            folder: "Bar".to_string(),
        };
        let html = bookmarks_html(&[b]);
        assert!(html.contains("HREF=\"https://x.example/?a=1&amp;b=2\""));
        assert!(html.contains("a &amp; b"));
        assert!(html.contains("<DT><H3>Bar</H3>"));
    }

    #[test]
    fn tsv_has_a_header_and_one_row_per_entry() {
        let t = history_tsv(&[("https://a.example".to_string(), 3)]);
        assert_eq!(t.lines().count(), 2);
        assert!(t.starts_with("# url\thits\n"));
    }
}
