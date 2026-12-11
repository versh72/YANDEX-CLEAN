//! Reading the browser's own binary instead of guessing about it.
//!
//! Yandex Browser ships `browser.dll` at roughly 310 MB. Everything the
//! browser does — HTML parsing, CSS, layout, the JavaScript engine, the
//! network stack — is compiled into that one image. This module opens it,
//! walks the PE structures, pulls the strings and source paths back out, and
//! can rewrite a byte range in place once the caller has looked at what is
//! there.
//!
//! Nothing here launches the browser, and nothing writes to an installed
//! `browser.dll` without an explicit `--apply` and a `.bak` beside it.

use crate::report;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const PE_SIGNATURE: &[u8; 4] = b"PE\0\0";

#[derive(Debug, Clone)]
pub struct Section {
    pub name: String,
    pub va: u64,
    pub vsize: u64,
    pub raw_ptr: u64,
    pub raw_size: u64,
    pub executable: bool,
}

#[derive(Debug, Clone)]
pub struct Export {
    pub name: String,
    pub rva: u64,
}

#[derive(Debug, Clone)]
pub struct ImageInfo {
    pub path: PathBuf,
    pub size: u64,
    pub machine: u16,
    pub is_64: bool,
    pub subsystem: u16,
    pub image_base: u64,
    pub sections: Vec<Section>,
    pub exports: Vec<Export>,
}

impl ImageInfo {
    pub fn code_bytes(&self) -> u64 {
        self.sections
            .iter()
            .filter(|s| s.executable)
            .map(|s| s.raw_size)
            .sum()
    }
}

fn rd_u16(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rd_u64(b: &[u8], off: usize) -> Option<u64> {
    b.get(off..off + 8)
        .map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn cstr(b: &[u8], off: usize, limit: usize) -> Option<String> {
    let end = b
        .get(off..(off + limit).min(b.len()))?
        .iter()
        .position(|&x| x == 0)?;
    Some(String::from_utf8_lossy(&b[off..off + end]).into_owned())
}

/// Parse headers, sections and exports. Returns `Err` with a reason instead of
/// a half-filled struct: a caller that cannot tell "no exports" from
/// "misparsed directory" will misreport both.
pub fn parse(path: &Path) -> Result<ImageInfo, String> {
    let data = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let size = data.len() as u64;

    let pe = data
        .windows(4)
        .position(|w| w == PE_SIGNATURE)
        .ok_or_else(|| "no PE signature".to_string())?;

    let machine = rd_u16(&data, pe + 4).ok_or("truncated FileHeader")?;
    let nsections = rd_u16(&data, pe + 6).ok_or("truncated FileHeader")?;
    let opt_size = rd_u16(&data, pe + 20).ok_or("truncated FileHeader")? as usize;
    let opt = pe + 24;

    let magic = rd_u16(&data, opt).ok_or("truncated OptionalHeader")?;
    let is_64 = magic == 0x20b;
    let (image_base, dd_off) = if is_64 {
        (
            rd_u64(&data, opt + 24).ok_or("truncated ImageBase")?,
            opt + 112,
        )
    } else {
        (
            rd_u32(&data, opt + 28).ok_or("truncated ImageBase")? as u64,
            opt + 96,
        )
    };
    let subsystem = rd_u16(&data, opt + 68).ok_or("truncated Subsystem")?;

    let sec_off = opt + opt_size;
    let mut sections = Vec::with_capacity(nsections as usize);
    for i in 0..nsections as usize {
        let off = sec_off + i * 40;
        let name_bytes = data.get(off..off + 8).ok_or("truncated section table")?;
        let name = String::from_utf8_lossy(name_bytes)
            .trim_end_matches('\0')
            .to_string();
        let vsize = rd_u32(&data, off + 8).ok_or("truncated section")? as u64;
        let va = rd_u32(&data, off + 12).ok_or("truncated section")? as u64;
        let raw_size = rd_u32(&data, off + 16).ok_or("truncated section")? as u64;
        let raw_ptr = rd_u32(&data, off + 20).ok_or("truncated section")? as u64;
        let flags = rd_u32(&data, off + 36).ok_or("truncated section")?;
        sections.push(Section {
            name,
            va,
            vsize,
            raw_ptr,
            raw_size,
            executable: flags & 0x2000_0000 != 0,
        });
    }

    // Export directory: RVA, size, then three parallel tables.
    let export_rva = rd_u32(&data, dd_off).unwrap_or(0) as u64;
    let mut exports = Vec::new();
    if export_rva != 0 {
        if let Some(sec) = sections
            .iter()
            .find(|s| export_rva >= s.va && export_rva < s.va + s.vsize)
        {
            let dir = (sec.raw_ptr + (export_rva - sec.va)) as usize;
            if let (Some(nnames), Some(funcs_rva), Some(names_rva), Some(ord_rva)) = (
                rd_u32(&data, dir + 24),
                rd_u32(&data, dir + 28),
                rd_u32(&data, dir + 32),
                rd_u32(&data, dir + 36),
            ) {
                let names_off = names_rva as u64;
                if let Some(nsec) = sections
                    .iter()
                    .find(|s| names_off >= s.va && names_off < s.va + s.vsize)
                {
                    let base = (nsec.raw_ptr + (names_off - nsec.va)) as usize;
                    let ords = ord_rva as u64;
                    let fsec = sections.iter().find(|s| {
                        (funcs_rva as u64) >= s.va && (funcs_rva as u64) < s.va + s.vsize
                    });
                    let osec = sections
                        .iter()
                        .find(|s| ords >= s.va && ords < s.va + s.vsize);
                    for i in 0..nnames.min(20_000) as usize {
                        let Some(name_rva) = rd_u32(&data, base + i * 4) else {
                            break;
                        };
                        let Some(tsec) = sections.iter().find(|s| {
                            (name_rva as u64) >= s.va && (name_rva as u64) < s.va + s.vsize
                        }) else {
                            continue;
                        };
                        let name_off = (tsec.raw_ptr + (name_rva as u64 - tsec.va)) as usize;
                        let Some(name) = cstr(&data, name_off, 512) else {
                            continue;
                        };
                        // The name table stores an index into the address
                        // table; the RVA lives at that index, not at the
                        // name index. Skipping this hop reports every export
                        // at zero.
                        let ordinal = osec
                            .and_then(|s| {
                                let off = (s.raw_ptr as usize) + (ords - s.va) as usize + i * 2;
                                rd_u16(&data, off)
                            })
                            .map(|x| x as usize)
                            .unwrap_or(0);
                        let rva = fsec
                            .and_then(|s| {
                                let off = (s.raw_ptr as usize)
                                    + (funcs_rva as u64 - s.va) as usize
                                    + ordinal * 4;
                                rd_u32(&data, off)
                            })
                            .map(|x| x as u64)
                            .unwrap_or(0);
                        exports.push(Export { name, rva });
                    }
                }
            }
        }
    }

    Ok(ImageInfo {
        path: path.to_path_buf(),
        size,
        machine,
        is_64,
        subsystem,
        image_base,
        sections,
        exports,
    })
}

/// Printable ASCII runs. Used to get C++ names, source paths and error strings
/// out of a stripped image, where they are the only readable structure left.
pub fn strings(data: &[u8], min_len: usize) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, &b) in data.iter().enumerate() {
        let printable = (0x20..=0x7e).contains(&b);
        match (printable, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s >= min_len {
                    out.push((s, String::from_utf8_lossy(&data[s..i]).into_owned()));
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Chromium version as the binary reports it to servers, e.g. `154.0.8037.1267`.
pub fn chromium_version(data: &[u8]) -> Option<String> {
    let needle = b"Chrome/";
    let mut idx = 0;
    while let Some(pos) = data[idx..].windows(needle.len()).position(|w| w == needle) {
        let at = idx + pos + needle.len();
        let end = (at + 24).min(data.len());
        let tail = &data[at..end];
        let mut v = String::new();
        for &b in tail {
            if b.is_ascii_digit() || b == b'.' {
                v.push(b as char);
            } else {
                break;
            }
        }
        if v.matches('.').count() >= 2 {
            return Some(v);
        }
        idx = at;
    }
    None
}

/// Bucket source-path strings by subsystem, so the report says what is
/// compiled in rather than what a hardcoded list assumed.
pub fn module_census(lines: &[String]) -> BTreeMap<String, usize> {
    let mut map: BTreeMap<String, usize> = BTreeMap::new();
    for line in lines {
        let lower = line.to_ascii_lowercase();
        let key = if lower.contains("third_party\\blink\\renderer") {
            "blink/renderer"
        } else if lower.contains("third_party\\blink\\") {
            "blink"
        } else if lower.contains("v8\\src\\") || lower.contains("third_party\\v8") {
            "v8"
        } else if lower.contains("content\\browser") {
            "content/browser"
        } else if lower.contains("content\\renderer") {
            "content/renderer"
        } else if lower.contains("\\net\\") || lower.contains("services\\network") {
            "network"
        } else if lower.contains("skia") {
            "skia"
        } else if lower.contains("third_party\\angle") || lower.contains("\\gpu\\") {
            "gpu/angle"
        } else if lower.contains("\\media\\") {
            "media"
        } else if lower.contains("components\\") {
            "components"
        } else if lower.contains("\\base\\") {
            "base"
        } else {
            continue;
        };
        *map.entry(key.to_string()).or_insert(0) += 1;
    }
    map
}

fn hex(n: u64) -> String {
    format!("0x{n:x}")
}

fn default_binary() -> PathBuf {
    let candidates = [
        r"C:\Program Files\Yandex\YandexBrowser\Application",
        r"C:\Program Files (x86)\Yandex\YandexBrowser\Application",
    ];
    for root in candidates {
        let root = Path::new(root);
        if !root.exists() {
            continue;
        }
        // Versioned subdirectory, newest last after sort, then the flat dir.
        let mut versions: Vec<PathBuf> = fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter(|p| p.join("browser.dll").exists())
            .collect();
        versions.sort();
        if let Some(last) = versions.pop() {
            return last.join("browser.dll");
        }
        let flat = root.join("browser.dll");
        if flat.exists() {
            return flat;
        }
    }
    PathBuf::from(r"C:\Program Files\Yandex\YandexBrowser\Application\browser.dll")
}

fn resolve(target: Option<&str>) -> PathBuf {
    target.map(PathBuf::from).unwrap_or_else(default_binary)
}

fn read_all(path: &Path) -> Option<Vec<u8>> {
    match fs::read(path) {
        Ok(d) => Some(d),
        Err(e) => {
            eprintln!("cannot read {}: {e}", path.display());
            None
        }
    }
}

/// `yc code info` — what the binary is, without launching it.
pub fn cmd_info(target: Option<&str>, json: bool) {
    let path = resolve(target);
    let info = match parse(&path) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("{e}");
            return;
        }
    };
    let Some(data) = read_all(&path) else { return };
    let version = chromium_version(&data).unwrap_or_else(|| "unknown".to_string());

    if json {
        println!(
            "{{\"path\":\"{}\",\"size\":{},\"code\":{},\"chromium\":\"{}\",\"arch\":\"{}\",\"sections\":{},\"exports\":{}}}",
            path.display().to_string().replace('\\', "\\\\"),
            info.size,
            info.code_bytes(),
            version,
            if info.is_64 { "x64" } else { "x86" },
            info.sections.len(),
            info.exports.len()
        );
        return;
    }

    report::header("Binary");
    println!("  {:<12} {}", "path", info.path.display());
    println!("  {:<12} {}", "size", report::bytes(info.size));
    println!("  {:<12} {}", "code", report::bytes(info.code_bytes()));
    println!(
        "  {:<12} {} ({})",
        "arch",
        if info.is_64 { "x86-64" } else { "x86" },
        hex(info.machine as u64)
    );
    let subsystem = match info.subsystem {
        2 => "windows GUI".to_string(),
        3 => "console".to_string(),
        other => other.to_string(),
    };
    println!("  {:<12} {subsystem}", "subsystem");
    println!("  {:<12} {}", "image base", hex(info.image_base));
    println!("  {:<12} Chrome/{version}", "engine");
    println!("  {:<12} {}", "exports", info.exports.len());
    if !info.exports.is_empty() && !json {
        // An ordinal outside the address table yields a bogus RVA; anything
        // past the end of the image is a parse artefact, not an export.
        for export in info
            .exports
            .iter()
            .filter(|e| e.rva > 0 && e.rva < info.size)
            .take(12)
        {
            println!("  {:<12} {} @ rva {}", "", export.name, hex(export.rva));
        }
    }

    report::header("Sections");
    println!("  {:<10} {:>12} {:>12}  KIND", "NAME", "RVA", "RAWSIZE");
    for s in &info.sections {
        println!(
            "  {:<10} {:>12} {:>12}  {}",
            s.name,
            hex(s.va),
            s.raw_size,
            if s.executable { "code" } else { "data" }
        );
    }
}

/// `yc code modules` — what subsystems are actually compiled in.
pub fn cmd_modules(target: Option<&str>, json: bool) {
    let path = resolve(target);
    let Some(data) = read_all(&path) else { return };
    let text: Vec<String> = strings(&data, 12)
        .into_iter()
        .map(|(_, s)| s)
        .filter(|s| s.contains('\\') && s.ends_with(".cc"))
        .collect();
    let mut rows: Vec<(String, usize)> = module_census(&text).into_iter().collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.1));

    if json {
        let body: Vec<String> = rows.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect();
        println!("{{{}}}", body.join(","));
        return;
    }

    report::header("Compiled in (translation units found in the image)");
    for (name, count) in &rows {
        println!("  {:<18} {:>7} sources", name, count);
    }
    let total: usize = rows.iter().map(|r| r.1).sum();
    println!("  {:<18} {:>7} sources", "total", total);
}

/// `yc code strings <pattern>` — grep the binary without dumping 300 MB.
pub fn cmd_strings(target: Option<&str>, pattern: &str, limit: usize, json: bool) {
    let path = resolve(target);
    let Some(data) = read_all(&path) else { return };
    let needle = pattern.to_ascii_lowercase();
    let mut hits = Vec::new();
    for (off, s) in strings(&data, 4) {
        if s.to_ascii_lowercase().contains(&needle) {
            hits.push((off, s));
            if hits.len() >= limit {
                break;
            }
        }
    }

    if json {
        let body: Vec<String> = hits
            .iter()
            .map(|(o, s)| {
                format!(
                    "{{\"offset\":{o},\"text\":\"{}\"}}",
                    s.replace('\\', "\\\\").replace('"', "\\\"")
                )
            })
            .collect();
        println!("[{}]", body.join(","));
        return;
    }

    if hits.is_empty() {
        println!("\n  no string matched '{pattern}'");
        return;
    }
    report::header(&format!("{} match(es) for '{pattern}'", hits.len()));
    for (off, s) in &hits {
        let cut: String = s.chars().take(160).collect();
        println!("  {off:>10}  {cut}");
    }
}

/// `yc code patch` — rewrite a byte range, on a copy unless `--apply` is given.
///
/// The replacement must be the same length as the needle. A shorter
/// replacement padded with NULs would truncate whatever string follows, and
/// that is exactly the kind of quiet corruption this tool must not do.
pub fn cmd_patch(target: Option<&str>, from: &str, to: &str, apply: bool) {
    let path = resolve(target);
    let Some(mut data) = read_all(&path) else {
        return;
    };

    if from.len() != to.len() {
        eprintln!(
            "replacement is {} bytes, needle is {} — same length required",
            to.len(),
            from.len()
        );
        return;
    }
    if from.is_empty() {
        eprintln!("empty needle");
        return;
    }

    let needle = from.as_bytes();
    let mut hits = Vec::new();
    let mut idx = 0;
    while let Some(pos) = data[idx..].windows(needle.len()).position(|w| w == needle) {
        hits.push(idx + pos);
        idx += pos + needle.len();
        if hits.len() >= 64 {
            break;
        }
    }

    if hits.is_empty() {
        println!("\n  '{from}' does not appear in {}", path.display());
        return;
    }

    report::header(&format!("{} occurrence(s) of '{from}'", hits.len()));
    for off in hits.iter().take(10) {
        let start = off.saturating_sub(24);
        let end = (off + from.len() + 24).min(data.len());
        let ctx = String::from_utf8_lossy(&data[start..end]).replace('\0', ".");
        println!("  {off:>10}  ...{ctx}...");
    }

    if !apply {
        println!("\n  dry run: no bytes written. Re-run with --apply to write.");
        return;
    }

    let backup = PathBuf::from(format!("{}.bak", path.display()));
    if !backup.exists() {
        if let Err(e) = fs::copy(&path, &backup) {
            eprintln!("cannot write backup {}: {e}", backup.display());
            return;
        }
    }

    for off in &hits {
        data[*off..*off + needle.len()].copy_from_slice(to.as_bytes());
    }

    let mut file = match fs::File::create(&path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("cannot open {} for writing: {e}", path.display());
            return;
        }
    };
    if let Err(e) = file.write_all(&data).and_then(|_| file.flush()) {
        eprintln!("write failed: {e}");
        return;
    }

    println!(
        "\n  {} byte range(s) rewritten in {}",
        hits.len(),
        path.display()
    );
    println!("  backup: {}", backup.display());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_own_binary() {
        let exe = std::env::current_exe().expect("current_exe");
        let info = parse(&exe).expect("parse self");
        assert!(info.size > 0);
        assert!(!info.sections.is_empty());
        assert!(info.sections.iter().any(|s| s.executable));
        assert!(info.is_64);
    }

    #[test]
    fn rejects_non_pe() {
        let dir = std::env::temp_dir().join("yc-code-not-pe.bin");
        fs::write(&dir, b"hello, this is not a portable executable").unwrap();
        assert!(parse(&dir).is_err());
        let _ = fs::remove_file(&dir);
    }

    #[test]
    fn finds_strings_with_min_length() {
        let buf = b"\x01ab\x02abcdefgh\x03abcdef";
        let found = strings(buf, 6);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, "abcdefgh");
    }

    #[test]
    fn census_buckets_source_paths() {
        let lines = vec![
            r"..\..\third_party\blink\renderer\core\dom\document.cc".to_string(),
            r"..\..\v8\src\api\api.cc".to_string(),
            r"..\..\content\browser\browser_main_loop.cc".to_string(),
            "not a path".to_string(),
        ];
        let census = module_census(&lines);
        assert_eq!(census.get("blink/renderer"), Some(&1));
        assert_eq!(census.get("v8"), Some(&1));
        assert_eq!(census.get("content/browser"), Some(&1));
        assert_eq!(census.values().sum::<usize>(), 3);
    }

    #[test]
    fn chromium_version_parses() {
        let buf = b"....Mozilla/5.0 Chrome/154.0.8037.1267 Safari/537.36";
        assert_eq!(chromium_version(buf).as_deref(), Some("154.0.8037.1267"));
    }
}
