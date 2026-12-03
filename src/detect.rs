//! Autodiscovery of the install, its version, and every profile on the box.
//!
//! Everything here is filesystem-only: no registry reads, no `where.exe`, no
//! assumption that Yandex sits in `C:\Program Files`.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Install {
    pub exe: Option<PathBuf>,
    pub root: Option<PathBuf>,
    /// Highest version directory under `Application\`, e.g. `26.11.1.1152`.
    pub version: Option<String>,
    /// Every `User Data` root found, newest profile first.
    pub user_data: Vec<PathBuf>,
    pub profiles: Vec<String>,
}

fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();

    let env = |k: &str| std::env::var(k).ok();

    if let Some(pf) = env("ProgramFiles") {
        out.push(PathBuf::from(pf).join(r"Yandex\YandexBrowser\Application\browser.exe"));
    }
    if let Some(pf86) = env("ProgramFiles(x86)") {
        out.push(PathBuf::from(pf86).join(r"Yandex\YandexBrowser\Application\browser.exe"));
    }
    if let Some(pf) = env("ProgramW6432") {
        out.push(PathBuf::from(pf).join(r"Yandex\YandexBrowser\Application\browser.exe"));
    }
    if let Some(local) = env("LOCALAPPDATA") {
        out.push(PathBuf::from(&local).join(r"Yandex\YandexBrowser\Application\browser.exe"));
        out.push(PathBuf::from(&local).join(r"Yandex\YandexBrowser\Application"));
    }
    // Portable / unpacked layouts people actually use.
    if let Some(home) = env("USERPROFILE") {
        out.push(PathBuf::from(&home).join(r"YandexBrowser\browser.exe"));
        out.push(PathBuf::from(&home).join(r"Desktop\YandexBrowser\browser.exe"));
    }

    out
}

/// Compares dotted numeric versions. Non-numeric parts sort last.
fn version_key(v: &str) -> Vec<u64> {
    v.split('.')
        .map(|p| p.parse::<u64>().unwrap_or(0))
        .collect()
}

fn looks_like_version(name: &str) -> bool {
    let mut parts = 0;
    for part in name.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        parts += 1;
    }
    parts >= 3
}

fn best_version_dir(app_dir: &Path) -> Option<String> {
    let mut best: Option<String> = None;
    let entries = std::fs::read_dir(app_dir).ok()?;
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !looks_like_version(&name) {
            continue;
        }
        // Yandex keeps the binary in `Application\` and the versioned payload
        // (Locales, resources, dictionaries) in `Application\<version>\`. Some
        // builds do ship the binary inside the version directory, so accept
        // either layout rather than assuming one.
        let dir = entry.path();
        let payload = dir.join("browser.exe").exists()
            || dir.join("Locales").exists()
            || dir.join("resources").exists();
        if !payload {
            continue;
        }
        match &best {
            Some(current) if version_key(&name) <= version_key(current) => {}
            _ => best = Some(name),
        }
    }
    best
}

fn profile_dirs(user_data: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(user_data) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.join("Preferences").exists() {
            out.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    // `Default` first, then alphabetical вЂ” that is how people think about it.
    out.sort_by_key(|n| (n != "Default", n.clone()));
    out
}

fn user_data_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join(r"Yandex\YandexBrowser\User Data");
        if p.exists() {
            out.push(p);
        }
    }
    if let Ok(roaming) = std::env::var("APPDATA") {
        let p = PathBuf::from(roaming).join(r"Yandex\YandexBrowser\User Data");
        if p.exists() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Scans the usual suspects and returns whatever it can prove exists.
pub fn detect() -> Install {
    let mut install = Install::default();

    for candidate in candidates() {
        let exe = if candidate.is_dir() {
            candidate.join("browser.exe")
        } else {
            candidate
        };
        if !exe.exists() {
            continue;
        }
        let root = exe.parent().map(Path::to_path_buf);
        // The exe usually sits in `Application\<version>\`; walk up one level
        // when the parent name looks like a version number.
        let app_dir = match exe.parent().and_then(Path::parent) {
            Some(p)
                if p.file_name()
                    .is_some_and(|n| looks_like_version(&n.to_string_lossy())) =>
            {
                p.to_path_buf()
            }
            _ => exe.parent().map(Path::to_path_buf).unwrap_or_default(),
        };

        install.version = best_version_dir(&app_dir);
        install.root = Some(root.unwrap_or_default());
        install.exe = Some(exe);
        break;
    }

    install.user_data = user_data_roots();
    if let Some(first) = install.user_data.first() {
        install.profiles = profile_dirs(first);
    }
    install
}

impl Install {
    pub fn exe_string(&self) -> String {
        self.exe
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    }

    pub fn user_data_string(&self) -> String {
        self.user_data
            .first()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    }
}
