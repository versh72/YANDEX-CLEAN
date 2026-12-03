//! A deliberately small JSON writer for Chromium preference files.
//!
//! Chromium's `Preferences` is a large nested document full of keys we do not
//! own. Re-serialising it would reorder everything and can break Chromium's own
//! expectations, so this module splices **one leaf key at a time** and leaves
//! every other byte untouched. Sibling keys inside the same object survive.
//!
//! It fails closed: if the document cannot be parsed confidently, the caller is
//! told and nothing is written.

struct Member {
    key: String,
    /// Byte range of the value within the object slice.
    start: usize,
    end: usize,
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

fn value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let first = *bytes.get(start)?;

    // Literal: ends at the next structural character.
    if !matches!(first, b'{' | b'[' | b'"') {
        let tail = bytes.get(start..)?;
        return tail
            .iter()
            .position(|&b| matches!(b, b',' | b'}' | b']'))
            .map(|offset| start + offset);
    }

    // Bare string: only an unescaped closing quote ends it.
    if first == b'"' {
        let mut escaped = false;
        for (offset, &b) in bytes.iter().enumerate().skip(start + 1) {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                return Some(offset + 1);
            }
        }
        return None;
    }

    // Container: track nesting, ignore braces inside strings.
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;

    for (offset, &b) in bytes.iter().enumerate().skip(start) {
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
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(offset + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_string(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if *bytes.get(start)? != b'"' {
        return None;
    }
    let mut out = String::new();
    let mut i = start + 1;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            out.push(b as char);
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
            out.push('\\');
        } else if b == b'"' {
            return Some((out, i + 1));
        } else {
            out.push(b as char);
        }
        i += 1;
    }
    None
}

/// Parses the members of an object slice. Returns `(members, close_brace_index)`.
fn members(bytes: &[u8]) -> Option<(Vec<Member>, usize)> {
    let mut i = skip_ws(bytes, 0);
    if *bytes.get(i)? != b'{' {
        return None;
    }
    i += 1;
    let mut out = Vec::new();

    loop {
        i = skip_ws(bytes, i);
        match *bytes.get(i)? {
            b'}' => return Some((out, i)),
            b',' => {
                i += 1;
                continue;
            }
            b'"' => {}
            _ => return None,
        }

        let (key, after_key) = parse_string(bytes, i)?;
        let mut j = skip_ws(bytes, after_key);
        if *bytes.get(j)? != b':' {
            return None;
        }
        j = skip_ws(bytes, j + 1);
        let end = value_end(bytes, j)?;
        out.push(Member { key, start: j, end });
        i = skip_ws(bytes, end);
    }
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn insert_member(src: &str, close: usize, key: &str, raw: &str, empty: bool) -> String {
    let mut out = String::with_capacity(src.len() + raw.len() + key.len() + 8);
    out.push_str(&src[..close]);
    if !empty {
        out.push(',');
    }
    out.push('"');
    out.push_str(&escape(key));
    out.push_str("\":");
    out.push_str(raw);
    out.push_str(&src[close..]);
    out
}

/// Wraps `raw` in the whole path: `["a","b"]` + `1` → `{"a":{"b":1}}`.
fn build_nested(path: &[&str], raw: &str) -> String {
    if path.is_empty() {
        return raw.to_string();
    }
    if path.len() == 1 {
        return format!("{{\"{}\":{}}}", escape(path[0]), raw);
    }
    format!(
        "{{\"{}\":{}}}",
        escape(path[0]),
        build_nested(&path[1..], raw)
    )
}

fn set_in(src: &str, path: &[&str], raw: &str) -> Option<String> {
    let (list, close) = members(src.as_bytes())?;
    let key = path[0];

    if path.len() == 1 {
        if let Some(m) = list.iter().find(|m| m.key == key) {
            return Some(format!("{}{}{}", &src[..m.start], raw, &src[m.end..]));
        }
        return Some(insert_member(src, close, key, raw, list.is_empty()));
    }

    if let Some(m) = list.iter().find(|m| m.key == key) {
        let inner = &src[m.start..m.end];
        if inner.starts_with('{') {
            let patched = set_in(inner, &path[1..], raw)?;
            return Some(format!("{}{}{}", &src[..m.start], patched, &src[m.end..]));
        }
        // Existing key is not an object: replace it with the nested chain.
        let nested = build_nested(&path[1..], raw);
        return Some(format!("{}{}{}", &src[..m.start], nested, &src[m.end..]));
    }

    let nested = build_nested(&path[1..], raw);
    Some(insert_member(src, close, key, &nested, list.is_empty()))
}

fn get_in(src: &str, path: &[&str]) -> Option<String> {
    let (list, _) = members(src.as_bytes())?;
    let m = list.iter().find(|m| m.key == path[0])?;
    let value = &src[m.start..m.end];
    if path.len() == 1 {
        return Some(value.to_string());
    }
    if !value.starts_with('{') {
        return None;
    }
    get_in(value, &path[1..])
}

/// Sets a nested key. `raw` must already be a valid JSON value.
pub fn set_path(source: &str, path: &[&str], raw: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    set_in(source, path, raw)
}

/// Reads a nested value back, used to verify a write landed.
pub fn get_path(source: &str, path: &[&str]) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    get_in(source, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_leaf() {
        let src = r#"{"a":1,"z":{"k":"v"},"tail":0}"#;
        let out = set_path(src, &["tail"], "1").unwrap();
        assert_eq!(out, r#"{"a":1,"z":{"k":"v"},"tail":1}"#);
    }

    #[test]
    fn keeps_siblings() {
        let src = r#"{"performance_tuning":{"old":true}}"#;
        let out = set_path(
            src,
            &["performance_tuning", "high_efficiency_mode", "state"],
            "\"enabled\"",
        )
        .unwrap();
        assert_eq!(
            out,
            r#"{"performance_tuning":{"old":true,"high_efficiency_mode":{"state":"enabled"}}}"#
        );
    }

    #[test]
    fn appends_when_missing() {
        let src = r#"{"a":1}"#;
        let out = set_path(src, &["z"], "true").unwrap();
        assert_eq!(out, r#"{"a":1,"z":true}"#);
    }

    #[test]
    fn survives_nested_braces_and_strings() {
        let src = r#"{"n":"a}b","m":{"k":[1,2,{"q":"}"}]},"tail":0}"#;
        let out = set_path(src, &["tail"], "1").unwrap();
        assert!(out.ends_with("\"tail\":1}"), "{out}");
    }

    #[test]
    fn reads_back() {
        let src = r#"{"a":{"b":[1]}}"#;
        assert_eq!(get_path(src, &["a", "b"]).unwrap(), "[1]");
    }

    #[test]
    fn rejects_garbage() {
        assert!(set_path("not json", &["a"], "1").is_none());
    }

    #[test]
    fn deep_chain_is_valid_json() {
        let out = set_path("{}", &["a", "b", "c"], "1").unwrap();
        assert_eq!(out, r#"{"a":{"b":{"c":1}}}"#);
    }
}
