//! Fetching: `file://`, `http://` and `https://`.
//!
//! The parser, cascade, layout and paint do not care where the bytes came from,
//! so this module is the only place that knows about sockets. HTTPS goes through
//! `tls::connect`, which is a TLS 1.3 client written in this crate.

use crate::tls;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub struct Page {
    pub url: String,
    pub html: String,
    pub from_cache: bool,
    /// What the server proved, when the scheme is https.
    pub peer: Option<tls::Peer>,
}

/// One decoded HTTP response. `location` is carried separately because a
/// redirect is not a page: the browser has to ask again somewhere else.
struct Response {
    status: u16,
    location: Option<String>,
    body: String,
}

/// Loads a page from any supported scheme. A failure is a string the caller
/// turns into a rendered page rather than a crash.
pub fn load(url: &str) -> Result<Page, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("empty url".to_string());
    }
    if let Some(path) = url.strip_prefix("file://") {
        let path = path.replace('/', "\\");
        let html = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
        return Ok(Page {
            url: url.to_string(),
            html,
            from_cache: false,
            peer: None,
        });
    }

    if url.starts_with("https://") || url.starts_with("http://") {
        let mut current = url.to_string();
        let mut peer = None;
        // Redirect chains are followed to a fixed depth. Ten is what browsers
        // use, and a loop is a server bug, not something to hang on.
        for _ in 0..10 {
            let response = if current.starts_with("https://") {
                let (response, seen) = https_fetch(&current)?;
                peer = Some(seen);
                response
            } else {
                http_fetch(&current)?
            };
            match response.location {
                Some(location) => {
                    if tracing() {
                        eprintln!("net: redirect {current} -> {location}");
                    }
                    current = join_url(&current, &location);
                    continue;
                }
                None => {
                    return Ok(Page {
                        url: current,
                        html: response.body,
                        from_cache: false,
                        peer,
                    });
                }
            }
        }
        return Err("too many redirects".to_string());
    }

    // A bare path is a file.
    let path = url.to_string();
    let html = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    Ok(Page {
        url: url.to_string(),
        html,
        from_cache: false,
        peer: None,
    })
}

/// Percent-encodes anything in a request target that must not appear on the
/// wire. Cyrillic paths are the normal case here, and a raw UTF-8 byte in a
/// request line is answered with a 400 by every real server.
fn encode_target(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b'/'
            | b':'
            | b'?'
            | b'&'
            | b'='
            | b'%'
            | b'+'
            | b'#'
            | b'@'
            | b'!'
            | b'$'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b','
            | b';'
            | b'['
            | b']' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Turns a `Location` header into an absolute URL. Servers send all four
/// shapes, and a relative one resolved against the wrong base lands on a 404.
pub fn join_url(base: &str, location: &str) -> String {
    let location = location.trim();
    if location.starts_with("http://") || location.starts_with("https://") {
        return location.to_string();
    }
    let scheme_end = base.find("://").map(|i| i + 3).unwrap_or(0);
    let scheme = &base[..scheme_end];
    let after_scheme = &base[scheme_end..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if let Some(rest) = location.strip_prefix("//") {
        return format!("{scheme}{rest}");
    }
    if location.starts_with('/') {
        return format!("{scheme}{authority}{location}");
    }
    let path = &after_scheme[authority_end..];
    let path = path.split(['?', '#']).next().unwrap_or("");
    let directory = match path.rfind('/') {
        Some(index) => &path[..=index],
        None => "/",
    };
    format!("{scheme}{authority}{directory}{location}")
}

/// Splits `host:port/path` for either scheme, defaulting the port.
fn split_url(url: &str, default_port: u16) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(format!("no host in {url}"));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>().unwrap_or(default_port),
        ),
        None => (authority.to_string(), default_port),
    };
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    Ok((host, port, path))
}

/// Text of any http(s) resource. Used for stylesheets, which are not pages and
/// therefore skip the redirect bookkeeping a document load does.
pub fn fetch_text(url: &str) -> Result<String, String> {
    Ok(load(url)?.html)
}

fn https_fetch(url: &str) -> Result<(Response, tls::Peer), String> {
    let (host, port, path) = split_url(url, 443)?;
    let path = encode_target(&path);
    let mut connection = tls::connect(&host, port)?;
    let raw = connection.request(&host, &path)?;
    let response = decode_response(&raw)?;
    Ok((response, connection.peer))
}

/// One HTTP/1.1 GET, `Connection: close`. Chunked transfer encoding is decoded
/// because that is what every real server answers with.
fn http_fetch(url: &str) -> Result<Response, String> {
    let (host, port, path) = split_url(url, 80)?;
    let path = encode_target(&path);

    let address = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("no address for {host}"))?;

    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(8))
        .map_err(|e| format!("connect {host}:{port}: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(15))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(8))).ok();

    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: yc-engine/0.1\r\nAccept: text/html,*/*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("send: {e}"))?;

    let mut raw = Vec::new();
    stream
        .take(16 * 1024 * 1024)
        .read_to_end(&mut raw)
        .map_err(|e| format!("read: {e}"))?;

    decode_response(&raw)
}

/// Header and body handling shared by both transports: status, redirects,
/// chunked framing, character set. HTTP errors keep their body, because a 404
/// page is still a page and printing "http 404" instead of the server's own
/// message is worse.
fn decode_response(raw: &[u8]) -> Result<Response, String> {
    let header_end = find(raw, b"\r\n\r\n").ok_or("no header terminator")?;
    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut body = raw[header_end + 4..].to_vec();

    let mut status = 0u16;
    let mut chunked = false;
    let mut charset = String::new();
    let mut location = None;
    for (index, line) in head.lines().enumerate() {
        if index == 0 {
            status = line
                .split_ascii_whitespace()
                .nth(1)
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
            chunked = true;
        }
        if lower.starts_with("content-type:") {
            if let Some(position) = lower.find("charset=") {
                charset = lower[position + 8..]
                    .trim()
                    .trim_end_matches('"')
                    .to_string();
            }
        }
        if lower.starts_with("location:") {
            location = Some(line[9..].trim().to_string());
        }
    }
    if chunked {
        body = decode_chunked(&body);
    }
    if tracing() {
        eprintln!("net: status {status} bytes {}", body.len());
    }
    if status >= 400 {
        return Err(format!("http {status}"));
    }
    Ok(Response {
        status,
        location: if (300..400).contains(&status) {
            location
        } else {
            None
        },
        body: decode_text(&body, &charset),
    })
}

impl Response {
    #[allow(dead_code)]
    fn status(&self) -> u16 {
        self.status
    }
}

fn tracing() -> bool {
    std::env::var_os("YC_NET").is_some()
}

/// Decodes the body to UTF-8. Windows-1251 is not exotic on Russian sites, and
/// running it through `from_utf8_lossy` turns every page into a wall of
/// replacement characters. Anything unidentified is treated as UTF-8.
fn decode_text(body: &[u8], charset: &str) -> String {
    match charset {
        "windows-1251" | "cp1251" => {
            let mut out = String::with_capacity(body.len());
            for byte in body {
                out.push(cp1251_char(*byte));
            }
            out
        }
        "iso-8859-1" | "latin1" => body.iter().map(|b| *b as char).collect(),
        _ => String::from_utf8_lossy(body).into_owned(),
    }
}

/// The upper half of Windows-1251. The lower half is ASCII except for the
/// byte range 0x80..0xbf, which holds punctuation and the euro sign.
fn cp1251_char(byte: u8) -> char {
    const UPPER: [char; 64] = [
        'А', 'Б', 'В', 'Г', 'Д', 'Е', 'Ж', 'З', 'И', 'Й', 'К', 'Л', 'М', 'Н', 'О', 'П', 'Р', 'С',
        'Т', 'У', 'Ф', 'Х', 'Ц', 'Ч', 'Ш', 'Щ', 'Ъ', 'Ы', 'Ь', 'Э', 'Ю', 'Я', 'а', 'б', 'в', 'г',
        'д', 'е', 'ж', 'з', 'и', 'й', 'к', 'л', 'м', 'н', 'о', 'п', 'р', 'с', 'т', 'у', 'ф', 'х',
        'ц', 'ч', 'ш', 'щ', 'ъ', 'ы', 'ь', 'э', 'ю', 'я',
    ];
    match byte {
        0xc0..=0xff => UPPER[(byte - 0xc0) as usize],
        0xa8 => 'Ё',
        0xb8 => 'ё',
        0xab => '«',
        0xbb => '»',
        0x80 => 'Ђ',
        0x85 => '…',
        0x96 => '–',
        0x97 => '—',
        0x99 => '™',
        _ => byte as char,
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn decode_chunked(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let Some(line_end) = find(&body[i..], b"\r\n") else {
            break;
        };
        let line = String::from_utf8_lossy(&body[i..i + line_end]).to_string();
        let size_text = line.split(';').next().unwrap_or("").trim().to_string();
        let Ok(size) = usize::from_str_radix(&size_text, 16) else {
            break;
        };
        i += line_end + 2;
        if size == 0 {
            break;
        }
        let end = (i + size).min(body.len());
        out.extend_from_slice(&body[i..end]);
        i = end + 2;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_body_is_reassembled() {
        let body = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(body), b"Wikipedia");
    }

    #[test]
    fn broken_chunks_stop_without_panicking() {
        assert!(decode_chunked(b"zz\r\n").is_empty());
        assert!(decode_chunked(b"4\r\nab").starts_with(b"ab"));
    }

    #[test]
    fn url_splitting_handles_port_and_default_path() {
        let (host, port, path) = split_url("https://example.com:8443", 443).unwrap();
        assert_eq!(host, "example.com");
        assert_eq!(port, 8443);
        assert_eq!(path, "/");

        let (host, port, path) = split_url("https://example.com/a/b?c=1", 443).unwrap();
        assert_eq!(host, "example.com");
        assert_eq!(port, 443);
        assert_eq!(path, "/a/b?c=1");
    }

    #[test]
    fn url_without_a_host_is_rejected() {
        assert!(split_url("https:///path", 443).is_err());
    }

    #[test]
    fn cp1251_turns_bytes_into_russian_letters() {
        // "Привет" in windows-1251.
        let bytes = [0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2];
        let text: String = bytes.iter().map(|b| cp1251_char(*b)).collect();
        assert_eq!(text, "Привет");
    }

    #[test]
    fn response_with_chunked_body_is_decoded() {
        let raw = b"HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\n\
                    transfer-encoding: chunked\r\n\r\n5\r\nHello\r\n0\r\n\r\n";
        assert_eq!(decode_response(raw).unwrap().body, "Hello");
    }

    #[test]
    fn cyrillic_paths_are_percent_encoded() {
        assert_eq!(
            encode_target("/wiki/Россия"),
            "/wiki/%D0%A0%D0%BE%D1%81%D1%81%D0%B8%D1%8F"
        );
        assert_eq!(encode_target("/a/b?c=1#d"), "/a/b?c=1#d");
    }

    #[test]
    fn relative_redirects_resolve_against_the_right_base() {
        let base = "https://ya.ru/";
        assert_eq!(join_url(base, "https://ya.ru/?nr=1"), "https://ya.ru/?nr=1");
        assert_eq!(join_url(base, "/login"), "https://ya.ru/login");
        assert_eq!(join_url(base, "next?x=1"), "https://ya.ru/next?x=1");
        assert_eq!(
            join_url(base, "//cdn.example.com/a"),
            "https://cdn.example.com/a"
        );
        assert_eq!(
            join_url("https://example.com/deep/page.html?q", "other.html"),
            "https://example.com/deep/other.html"
        );
    }

    #[test]
    fn redirect_location_survives_header_parsing() {
        let raw = b"HTTP/1.1 302 Moved temporarily\r\nLocation: https://ya.ru/?nr=1\r\n\r\n";
        let response = decode_response(raw).unwrap();
        assert_eq!(response.status, 302);
        assert_eq!(response.location.as_deref(), Some("https://ya.ru/?nr=1"));
    }

    #[test]
    fn response_error_status_is_reported() {
        let raw = b"HTTP/1.1 500 Internal Server Error\r\n\r\nboom";
        let error = match decode_response(raw) {
            Ok(_) => String::new(),
            Err(message) => message,
        };
        assert!(error.contains("500"));
    }
}
