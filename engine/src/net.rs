//! Fetching: `file://`, plain `http://`, and a clear answer for `https://`.
//!
//! HTTPS needs a TLS implementation, and shipping a fake one would be worse than
//! saying so. The parser, cascade, layout and paint do not care where the bytes
//! came from, so the TLS layer can land later without touching any of them.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub struct Page {
    pub url: String,
    pub html: String,
    pub from_cache: bool,
}

/// Loads a page. `file:` and `http:` are supported; `https:` returns an error
/// that the caller turns into a rendered page rather than a crash.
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
        });
    }
    if url.starts_with("http://") {
        let body = http_get(url)?;
        return Ok(Page {
            url: url.to_string(),
            html: body,
            from_cache: false,
        });
    }
    if url.starts_with("https://") {
        return Err(format!(
            "https is not implemented in this build: no TLS layer yet\n{url}"
        ));
    }
    // A bare path is a file.
    let path = url.to_string();
    let html = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    Ok(Page {
        url: url.to_string(),
        html,
        from_cache: false,
    })
}

/// One HTTP/1.1 GET, `Connection: close`. Chunked transfer encoding is decoded
/// because that is what every real server answers with.
pub fn http_get(url: &str) -> Result<String, String> {
    let rest = url.strip_prefix("http://").ok_or("not an http url")?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().unwrap_or(80)),
        None => (authority, 80),
    };

    let address = (host, port)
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

    let header_end = find(&raw, b"\r\n\r\n").ok_or("no header terminator")?;
    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut body = raw[header_end + 4..].to_vec();

    let mut status = 0u16;
    let mut chunked = false;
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
    }
    if chunked {
        body = decode_chunked(&body);
    }
    if status >= 400 {
        return Err(format!("http {status}"));
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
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
    fn https_says_what_is_missing() {
        match load("https://example.com") {
            Ok(_) => panic!("https loaded without a TLS layer"),
            Err(error) => assert!(error.contains("TLS")),
        }
    }
}
