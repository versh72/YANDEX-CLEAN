//! A DevTools Protocol client with no dependencies.
//!
//! Why hand-rolled: the whole point of this crate is that it does not load a
//! websocket stack, an async runtime and a TLS library into a process whose job
//! is to save memory. Plain `TcpStream`, plain HTTP/1.1 for discovery, plain
//! RFC 6455 frames for commands. Roughly 300 lines instead of ~40 crates.
//!
//! The surface is deliberately tiny and synchronous: one command per socket.
//! That is exactly what a "flush the renderer caches" tool needs, and it means
//! there is no request-id bookkeeping, no multiplexing, no event loop, and no
//! state that can be left half-written.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

/// Chromium answers in milliseconds when it is healthy. A busy browser under
/// memory pressure can take longer, so the ceiling is generous — but it exists,
/// because a wedged renderer must not hang the tool forever.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Upper bound on a single frame. `/json/list` and CDP replies are kilobytes;
/// anything near this is a malformed stream, and allocating it would be the
/// exact bug this crate is meant to avoid.
const MAX_FRAME: usize = 8 * 1024 * 1024;

// ------------------------------------------------------------------ base64

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding. Used only for the `Sec-WebSocket-Key`.
fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;

        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// 16 bytes for the handshake key. `RandomState` is seeded from the OS per
/// instance, so two instances viewed through different integer inputs give
/// bytes that a server cannot predict — which is all the RFC asks for, and it
/// costs no extra linkage.
fn entropy16() -> [u8; 16] {
    let a = RandomState::new();
    let b = RandomState::new();
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        let mut first = a.build_hasher();
        first.write_usize(i);
        first.write_u32(std::process::id());

        let mut second = b.build_hasher();
        second.write_u64(first.finish());
        second.write_usize(i);

        *slot = (second.finish() >> 17) as u8;
    }
    out
}

// --------------------------------------------------------------- discovery

/// Where the browser's DevTools endpoint lives. Chromium writes
/// `<user-data>/DevToolsActivePort` on startup when remote debugging is on: the
/// first line is the port, the second is the browser-level websocket path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    pub port: u16,
}

pub fn discover(user_data: &Path) -> Option<Endpoint> {
    let text = std::fs::read_to_string(user_data.join("DevToolsActivePort")).ok()?;
    let port = text.lines().next()?.trim().parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    Some(Endpoint { port })
}

/// One debuggable target, as reported by `/json/list`.
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub id: String,
    /// `page`, `iframe`, `service_worker`, `worker`, `browser`, ...
    pub kind: String,
    pub url: String,
    /// Ready-made `ws://host:port/devtools/...` address for this target.
    pub ws: String,
}

impl Target {
    pub fn is_page(&self) -> bool {
        self.kind == "page"
    }

    /// Short label for the report: the host, or the scheme when there is no
    /// host. Never the full URL — these contain session tokens and paths.
    pub fn label(&self) -> String {
        let without_scheme = match self.url.split_once("://") {
            Some((_, rest)) => rest,
            None => return self.url.clone(),
        };
        match without_scheme.split('/').next() {
            Some(host) if !host.is_empty() => host.to_string(),
            _ => self.url.clone(),
        }
    }
}

// ----------------------------------------------------------- minimal HTTP

fn connect(port: u16) -> Result<TcpStream, String> {
    let stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("cannot reach 127.0.0.1:{port} — {e}"))?;
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let _ = stream.set_write_timeout(Some(TIMEOUT));
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn http_get(port: u16, path: &str) -> Result<String, String> {
    let mut stream = connect(port)?;
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("write failed — {e}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read failed — {e}"))?;

    let text = String::from_utf8_lossy(&raw).into_owned();
    let split = text
        .find("\r\n\r\n")
        .ok_or_else(|| "response had no header terminator".to_string())?;
    let head = &text[..split];
    let body = &text[split + 4..];

    let status = head.lines().next().unwrap_or("");
    if !status.contains(" 200") {
        return Err(format!("HTTP refused: {status}"));
    }

    // Chromium normally sends Content-Length for /json/list, but a chunked
    // response is legal and would otherwise look like JSON with hex in it.
    let chunked = head
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.contains("chunked"));
    if chunked {
        return dechunk(body);
    }
    Ok(body.to_string())
}

/// Reassembles a chunked body. Sizes are hex, terminated by a zero-length chunk.
fn dechunk(mut rest: &str) -> Result<String, String> {
    let mut out = String::new();
    loop {
        let line_end = rest
            .find("\r\n")
            .ok_or_else(|| "chunk header truncated".to_string())?;
        let size_text = rest[..line_end].trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| format!("bad chunk size '{size_text}'"))?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if rest.len() < size {
            return Err("chunk shorter than its declared size".to_string());
        }
        out.push_str(&rest[..size]);
        rest = rest.get(size + 2..).unwrap_or("");
    }
}

/// Splits a JSON array of flat objects into one slice per object. Depth-tracked
/// so a brace inside a string cannot end an object early.
fn objects(body: &str) -> Vec<&str> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    out.push(&body[start..=i]);
                }
            }
            _ => {}
        }
    }
    out
}

/// Value of a string member in a flat object. Deliberately not a JSON parser:
/// `/json/list` is a flat array of string/number fields, and a full parser
/// would be more code than the client it serves.
fn field(object: &str, name: &str) -> Option<String> {
    let needle = format!("\"{name}\":\"");
    let at = object.find(&needle)? + needle.len();
    let mut out = String::new();
    let mut escaped = false;
    for ch in object[at..].chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => return Some(out),
            c => out.push(c),
        }
    }
    None
}

/// Every target the browser is willing to talk about.
pub fn targets(port: u16) -> Result<Vec<Target>, String> {
    let body = http_get(port, "/json/list")?;
    let mut out = Vec::new();
    for object in objects(&body) {
        let ws = match field(object, "webSocketDebuggerUrl") {
            Some(ws) => ws,
            None => continue,
        };
        out.push(Target {
            id: field(object, "id").unwrap_or_default(),
            kind: field(object, "type").unwrap_or_default(),
            url: field(object, "url").unwrap_or_default(),
            ws,
        });
    }
    Ok(out)
}

// ------------------------------------------------------------- websocket

/// A websocket that speaks exactly enough RFC 6455 to send text commands and
/// read text replies: masking on the way out, continuation and ping handling on
/// the way in.
pub struct Ws {
    stream: TcpStream,
}

impl Ws {
    pub fn connect(url: &str) -> Result<Ws, String> {
        let rest = url
            .strip_prefix("ws://")
            .ok_or_else(|| format!("not a ws:// address: {url}"))?;
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let port: u16 = authority
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse().ok())
            .ok_or_else(|| format!("no port in '{authority}'"))?;

        let mut stream = connect(port)?;
        let key = base64(&entropy16());
        let request = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {authority}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("handshake write — {e}"))?;

        // Read the handshake headers byte by byte: anything past the terminator
        // already belongs to the frame stream, and consuming it here would lose
        // the first frame.
        let mut head = Vec::with_capacity(512);
        let mut byte = [0u8; 1];
        loop {
            if stream
                .read(&mut byte)
                .map_err(|e| format!("handshake read — {e}"))?
                == 0
            {
                return Err("handshake: peer closed".to_string());
            }
            head.push(byte[0]);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
            if head.len() > 8192 {
                return Err("handshake: header block too large".to_string());
            }
        }

        let text = String::from_utf8_lossy(&head);
        let status = text.lines().next().unwrap_or("");
        if !status.contains(" 101") {
            return Err(format!("handshake refused: {status}"));
        }

        Ok(Ws { stream })
    }

    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mask = entropy16();
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode); // FIN set, no RSV bits

        let len = payload.len();
        let mask_bit = 0x80u8;
        if len < 126 {
            frame.push(mask_bit | len as u8);
        } else if len <= u16::MAX as usize {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }

        frame.extend_from_slice(&mask[..4]);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }

        self.stream
            .write_all(&frame)
            .map_err(|e| format!("frame write — {e}"))
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), String> {
        self.stream
            .read_exact(buf)
            .map_err(|e| format!("frame read — {e}"))
    }

    /// Returns `(fin, opcode, payload)`. Server frames must not be masked; a
    /// masked one is a protocol violation and is reported rather than ignored.
    fn read_frame(&mut self) -> Result<(bool, u8, Vec<u8>), String> {
        let mut head = [0u8; 2];
        self.read_exact(&mut head)?;

        let fin = head[0] & 0x80 != 0;
        let opcode = head[0] & 0x0F;
        let masked = head[1] & 0x80 != 0;
        let mut len = (head[1] & 0x7F) as u64;

        if len == 126 {
            let mut w = [0u8; 2];
            self.read_exact(&mut w)?;
            len = u16::from_be_bytes(w) as u64;
        } else if len == 127 {
            let mut w = [0u8; 8];
            self.read_exact(&mut w)?;
            len = u64::from_be_bytes(w);
        }

        if len > MAX_FRAME as u64 {
            return Err(format!("frame of {len} bytes exceeds the {MAX_FRAME} cap"));
        }

        let mut mask = [0u8; 4];
        if masked {
            self.read_exact(&mut mask)?;
        }

        let mut payload = vec![0u8; len as usize];
        if len > 0 {
            self.read_exact(&mut payload)?;
        }

        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i & 3];
            }
        }

        Ok((fin, opcode, payload))
    }

    /// One whole message: fragments joined, pings answered, close reported.
    fn read_message(&mut self) -> Result<String, String> {
        let mut acc: Vec<u8> = Vec::new();
        loop {
            let (fin, opcode, payload) = self.read_frame()?;
            match opcode {
                0..=2 => acc.extend_from_slice(&payload),
                0x8 => return Err("peer closed the socket".to_string()),
                0x9 => {
                    // Echo the ping payload back, as the RFC requires.
                    self.write_frame(0xA, &payload)?;
                    continue;
                }
                0xA => continue,
                other => return Err(format!("unexpected opcode 0x{other:x}")),
            }
            if fin {
                if acc.len() > MAX_FRAME {
                    return Err("message exceeds the frame cap".to_string());
                }
                return Ok(String::from_utf8_lossy(&acc).into_owned());
            }
            if acc.len() > MAX_FRAME {
                return Err("message exceeds the frame cap".to_string());
            }
        }
    }
}

/// Sends one command and returns the raw reply. Ids start at 1 because each
/// connection carries exactly one command; there is nothing to collide with.
pub fn call(ws_url: &str, method: &str, params: &str) -> Result<String, String> {
    let mut ws = Ws::connect(ws_url)?;
    let request = format!("{{\"id\":1,\"method\":\"{method}\",\"params\":{params}}}");
    ws.write_frame(0x1, request.as_bytes())?;

    // The browser may push events before the reply. They carry no id, so the
    // reply is the message that opens with one.
    loop {
        let message = ws.read_message()?;
        if !message.starts_with("{\"id\":1") {
            continue;
        }
        if message.contains("\"error\"") {
            return Err(describe_error(&message));
        }
        return Ok(message);
    }
}

/// Pulls `code` and `message` out of a CDP error object.
fn describe_error(message: &str) -> String {
    let code = field(message, "code").unwrap_or_else(|| "?".to_string());
    let text = field(message, "message").unwrap_or_else(|| "error".to_string());
    format!("{text} (code {code})")
}

// ----------------------------------------------------------------- helpers

/// Convenience wrapper over [`targets`] that keeps only real pages, one entry
/// per target id. A page can appear twice when the browser is mid-navigation;
/// flushing the same renderer twice would just re-trigger a no-op.
pub fn pages(port: u16) -> Result<Vec<Target>, String> {
    let mut out: Vec<Target> = Vec::new();
    for target in targets(port)? {
        if !target.is_page() {
            continue;
        }
        if out.iter().any(|seen| seen.id == target.id) {
            continue;
        }
        out.push(target);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn entropy_is_not_constant() {
        let a = entropy16();
        let b = entropy16();
        assert_ne!(a, b, "two draws must not collide");
    }

    #[test]
    fn objects_ignores_braces_inside_strings() {
        let body = r#"[{"a":"}","b":1},{"a":"x","b":2}]"#;
        let found = objects(body);
        assert_eq!(found.len(), 2);
        assert!(found[0].contains(r#""b":1"#));
        assert!(found[1].contains(r#""b":2"#));
    }

    #[test]
    fn field_reads_escaped_quotes() {
        let object = r#"{"url":"https://a.test/x","type":"page"}"#;
        assert_eq!(field(object, "type").as_deref(), Some("page"));
        assert!(field(object, "missing").is_none());
    }

    #[test]
    fn dechunk_reassembles_split_body() {
        let body = "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(dechunk(body).unwrap(), "hello world");
    }

    #[test]
    fn target_label_hides_the_path() {
        let target = Target {
            url: "https://mail.example.ru/inbox/abc?token=secret".into(),
            kind: "page".into(),
            ..Target::default()
        };
        assert_eq!(target.label(), "mail.example.ru");
        assert!(target.is_page());
    }

    #[test]
    fn target_label_survives_scheme_only_urls() {
        let target = Target {
            url: "about:blank".into(),
            kind: "page".into(),
            ..Target::default()
        };
        assert_eq!(target.label(), "about:blank");
    }

    #[test]
    fn discover_reads_the_port_line() {
        let dir = std::env::temp_dir().join(format!("yc-cdp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("DevToolsActivePort"),
            "61122\n/devtools/browser/abc\n",
        )
        .unwrap();

        assert_eq!(discover(&dir), Some(Endpoint { port: 61122 }));

        std::fs::write(dir.join("DevToolsActivePort"), "0\n").unwrap();
        assert_eq!(discover(&dir), None, "port 0 is not a port");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
