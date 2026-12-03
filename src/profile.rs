//! Profile inspection: what the on-disk data directory actually holds.

use std::path::{Path, PathBuf};

/// Directories under `User Data` worth measuring, with a human label and a
/// verdict. Sizes are cheap to compute: one walk, no file reads.
const CACHE_DIRS: &[(&str, &str)] = &[
    ("ShaderCache", "GPU shader cache"),
    ("GrShaderCache", "GPU shader cache (graphite)"),
    ("GraphiteDawnCache", "Dawn / WebGPU cache"),
    ("component_crx_cache", "Downloaded component extensions"),
    ("extensions_crx_cache", "Downloaded extension payloads"),
    ("BrowserMetrics", "Usage metrics spool"),
    ("Crashpad", "Crash dumps"),
    ("Safe Browsing", "Safe Browsing database"),
    ("CertificateRevocation", "Revocation lists"),
    ("Default/Service Worker", "Service worker caches"),
    ("Default/Cache", "HTTP cache"),
    ("Default/Code Cache", "Compiled JS cache"),
    ("Default/GPUCache", "GPU cache"),
    ("Default/Extensions", "Installed extensions"),
    ("YandexStore", "Built-in store payload"),
    ("YandexDictionaries", "Hunspell dictionaries"),
];

#[derive(Debug, Clone)]
pub struct DirSize {
    pub label: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug, Clone)]
pub struct ProfileInfo {
    pub root: PathBuf,
    pub total_bytes: u64,
    pub dirs: Vec<DirSize>,
    pub profiles: Vec<String>,
    pub extension_count: usize,
    pub extension_names: Vec<String>,
    pub preferences_bytes: u64,
}

fn dir_size(path: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;

    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
                files += 1;
            }
        }
    }
    (bytes, files)
}

/// Reads the `name` field out of an extension manifest. Falls back to the id.
fn extension_name(dir: &Path, id: &str) -> String {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return id.to_string();
    };
    for entry in entries.flatten() {
        let manifest = entry.path().join("manifest.json");
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        if text.contains("\"name\"") {
            if let Some(start) = text.find("\"name\"") {
                let after = &text[start + 6..];
                if let Some(colon) = after.find(':') {
                    let rest = after[colon + 1..].trim_start();
                    if let Some(rest) = rest.strip_prefix('"') {
                        if let Some(end) = rest.find('"') {
                            let name = &rest[..end];
                            if !name.starts_with("__MSG_") && !name.is_empty() {
                                return name.to_string();
                            }
                        }
                    }
                }
            }
        }
    }
    id.to_string()
}

pub fn inspect(user_data: &Path) -> ProfileInfo {
    let mut dirs = Vec::new();
    let mut total = 0u64;

    for (rel, label) in CACHE_DIRS {
        let path = user_data.join(rel);
        if !path.exists() {
            continue;
        }
        let (bytes, files) = dir_size(&path);
        total = total.saturating_add(bytes);
        dirs.push(DirSize {
            label: (*label).to_string(),
            path,
            bytes,
            files,
        });
    }

    dirs.sort_by_key(|d| std::cmp::Reverse(d.bytes));

    let mut profiles = Vec::new();
    if let Ok(entries) = std::fs::read_dir(user_data) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if entry.path().join("Preferences").exists() {
                profiles.push(name);
            }
        }
    }
    profiles.sort();

    let ext_root = user_data.join("Default").join("Extensions");
    let mut extension_names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&ext_root) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().to_string();
            extension_names.push(extension_name(&entry.path(), &id));
        }
    }
    extension_names.sort();

    let preferences_bytes = std::fs::metadata(user_data.join("Default").join("Preferences"))
        .map(|m| m.len())
        .unwrap_or(0);

    ProfileInfo {
        root: user_data.to_path_buf(),
        total_bytes: total,
        dirs,
        extension_count: extension_names.len(),
        extension_names,
        profiles,
        preferences_bytes,
    }
}
