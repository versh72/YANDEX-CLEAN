//! Disk waste that the cache cleaner cannot see.
//!
//! `prune` deletes directories whose whole contents are regenerable: caches,
//! shader blobs, service worker storage. There is a second category it cannot
//! touch because deleting the wrong member of it breaks the browser:
//!
//! * Chromium installs a new copy of an extension under
//!   `Extensions/<id>/<version>/` on every update and leaves the old copy on
//!   disk. Nothing references it, nothing deletes it, and a handful of popular
//!   extensions quietly hold a gigabyte.
//! * Extension folders for things that were uninstalled months ago stay behind.
//! * Crashpad keeps every dump it ever wrote, and the metrics spool keeps every
//!   `.pma` it ever rotated.
//!
//! The guard is reference-based, not name-based: a version directory is only
//! stale if its version string appears nowhere in the profile's `Preferences`.
//! The newest version of an extension is never proposed. Age is a second gate so
//! a browser update running right now is not caught mid-copy.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An older copy of an extension that is still installed.
    StaleVersion,
    /// An extension folder no profile mentions any more.
    Orphan,
    /// A crash dump older than the age gate.
    Dump,
    /// A rotated metrics spool file.
    Spool,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::StaleVersion => "stale version",
            Kind::Orphan => "orphan",
            Kind::Dump => "dump",
            Kind::Spool => "spool",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub label: String,
    pub kind: Kind,
    pub bytes: u64,
    pub files: u64,
    /// Directories and files this finding owns. Removing a finding removes all
    /// of them, nothing else.
    pub paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub findings: Vec<Finding>,
    pub total_bytes: u64,
    pub scanned_bytes: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Result {
    pub removed: usize,
    pub failed: usize,
    pub freed_bytes: u64,
}

/// Bytes, file count and the newest modification time under a directory.
fn walk(path: &Path) -> (u64, u64, Option<SystemTime>) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut newest: Option<SystemTime> = None;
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
                if let Ok(modified) = meta.modified() {
                    newest = Some(match newest {
                        Some(current) if current > modified => current,
                        _ => modified,
                    });
                }
            }
        }
    }
    (bytes, files, newest)
}

/// True when nothing under `newest` is younger than the gate. A directory with
/// no readable mtime is treated as too new: the safe direction. A zero gate
/// means "no age requirement", which is what the tests use to exercise the
/// reference logic on its own.
fn aged_out(newest: Option<SystemTime>, min_age: Duration) -> bool {
    if min_age.is_zero() {
        return true;
    }
    match newest {
        Some(time) => SystemTime::now()
            .duration_since(time)
            .map(|age| age >= min_age)
            .unwrap_or(false),
        None => false,
    }
}

/// The first eight characters of an extension id, which is all the terminal
/// needs and all a user can recognise. Char-based so a non-ASCII directory name
/// cannot panic the slice.
fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// Collects the aged files under `dir` into one finding. A profile can hold tens
/// of thousands of dump files, so they are summarised rather than listed.
fn collect_old_files(dir: &Path, label: &str, kind: Kind, min_age: Duration) -> Option<Finding> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut paths = Vec::new();
    let mut bytes = 0u64;

    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let old = SystemTime::now()
            .duration_since(modified)
            .map(|age| age >= min_age)
            .unwrap_or(false);
        if old {
            bytes = bytes.saturating_add(meta.len());
            paths.push(entry.path());
        }
    }

    if paths.is_empty() {
        return None;
    }
    Some(Finding {
        label: label.to_string(),
        kind,
        bytes,
        files: paths.len() as u64,
        paths,
    })
}

/// Reference-aware extension scan. `prefs` is the raw `Preferences` text of one
/// profile: an id or version string that appears in it anywhere is considered
/// live, because that is the only signal Chromium leaves behind and being wrong
/// in the "keep" direction costs a few hundred megabytes, while being wrong in
/// the other direction uninstalls something the user is using.
fn scan_extensions(ext_root: &Path, prefs: &str, min_age: Duration, plan: &mut Plan) {
    let Ok(entries) = std::fs::read_dir(ext_root) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        let (bytes, files, newest) = walk(&path);
        plan.scanned_bytes = plan.scanned_bytes.saturating_add(bytes);

        if !prefs.contains(&id) {
            if aged_out(newest, min_age) {
                plan.total_bytes = plan.total_bytes.saturating_add(bytes);
                plan.findings.push(Finding {
                    label: format!("{} — not in Preferences", short_id(&id)),
                    kind: Kind::Orphan,
                    bytes,
                    files,
                    paths: vec![path],
                });
            }
            continue;
        }

        // Installed: every version directory except the newest is a candidate,
        // and only if the profile does not name that version either.
        let mut versions: Vec<(PathBuf, Option<SystemTime>, u64)> = Vec::new();
        if let Ok(inner) = std::fs::read_dir(&path) {
            for version in inner.flatten() {
                let vpath = version.path();
                if !vpath.is_dir() {
                    continue;
                }
                let (vbytes, _, vnewest) = walk(&vpath);
                versions.push((vpath, vnewest, vbytes));
            }
        }
        if versions.len() < 2 {
            continue;
        }
        versions.sort_by_key(|v| std::cmp::Reverse(v.1));

        for (vpath, vnewest, vbytes) in versions.iter().skip(1) {
            let name = vpath
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if prefs.contains(&name) || !aged_out(*vnewest, min_age) {
                continue;
            }
            plan.total_bytes = plan.total_bytes.saturating_add(*vbytes);
            plan.findings.push(Finding {
                label: format!("{} — version {}", short_id(&id), name),
                kind: Kind::StaleVersion,
                bytes: *vbytes,
                files: 0,
                paths: vec![vpath.clone()],
            });
        }
    }
}

pub fn plan(user_data: &Path, profile: &str, min_age_days: u64) -> Plan {
    let min_age = Duration::from_secs(min_age_days.saturating_mul(86_400));
    let mut plan = Plan::default();

    let profile_dir = user_data.join(profile);
    let prefs = std::fs::read_to_string(profile_dir.join("Preferences")).unwrap_or_default();

    // Without a readable Preferences every extension looks unreferenced, and
    // "every extension looks unreferenced" is how a cleaner deletes a browser.
    // The reference check only runs when there is a reference to check against.
    let ext_root = profile_dir.join("Extensions");
    if !prefs.is_empty() {
        scan_extensions(&ext_root, &prefs, min_age, &mut plan);
    }

    let crashpad = user_data.join("Crashpad");
    for sub in ["reports", "completed", "pending", "new"] {
        if let Some(finding) = collect_old_files(
            &crashpad.join(sub),
            &format!("Crashpad/{sub}"),
            Kind::Dump,
            min_age,
        ) {
            plan.total_bytes = plan.total_bytes.saturating_add(finding.bytes);
            plan.findings.push(finding);
        }
    }

    if let Some(finding) = collect_old_files(
        &user_data.join("BrowserMetrics"),
        "BrowserMetrics — rotated .pma",
        Kind::Spool,
        min_age,
    ) {
        plan.total_bytes = plan.total_bytes.saturating_add(finding.bytes);
        plan.findings.push(finding);
    }

    plan.findings.sort_by_key(|f| std::cmp::Reverse(f.bytes));
    plan
}

pub fn run(plan: &Plan) -> Result {
    let mut result = Result::default();

    for finding in &plan.findings {
        let mut ok = true;
        for path in &finding.paths {
            let outcome = if path.is_dir() {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            };
            if outcome.is_err() {
                ok = false;
            }
        }
        if ok {
            result.removed += 1;
            result.freed_bytes = result.freed_bytes.saturating_add(finding.bytes);
        } else {
            result.failed += 1;
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("yc-stale-test-{tag}-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }

    /// Wait long enough that two files get distinguishable modification times.
    /// `plan` ranks versions by mtime, so a tie would make this test flaky on a
    /// filesystem with coarse timestamps.
    fn tick() {
        std::thread::sleep(Duration::from_millis(20));
    }

    #[test]
    fn older_version_is_stale_and_newest_is_kept() {
        let root = temp_dir("versions");
        write(
            &root.join("Default/Preferences"),
            r#"{"extensions":{"abcdef1234":{"manifest":{"version":"1.0.1"}}}}"#,
        );
        write(
            &root.join("Default/Extensions/abcdef1234/1.0.0/a.js"),
            "old payload",
        );
        tick();
        write(
            &root.join("Default/Extensions/abcdef1234/1.0.1/a.js"),
            "new payload",
        );

        let plan = plan(&root, "Default", 0);
        assert_eq!(plan.findings.len(), 1, "{:?}", plan.findings);
        assert_eq!(plan.findings[0].kind, Kind::StaleVersion);
        assert!(plan.findings[0].paths[0].ends_with("1.0.0"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn version_named_in_preferences_is_kept() {
        let root = temp_dir("referenced");
        // Chromium can keep more than one version referenced during a migration
        // or an unpacked install; both are live and neither may be proposed.
        write(
            &root.join("Default/Preferences"),
            r#"{"extensions":{"abcdef1234":{"manifest":{"version":"1.0.1"},"path":"1.0.0"}}}"#,
        );
        write(&root.join("Default/Extensions/abcdef1234/1.0.0/a.js"), "a");
        tick();
        write(&root.join("Default/Extensions/abcdef1234/1.0.1/a.js"), "b");

        let plan = plan(&root, "Default", 0);
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_needs_both_age_and_absence() {
        let root = temp_dir("orphan");
        write(&root.join("Default/Preferences"), r#"{"extensions":{}}"#);
        write(
            &root.join("Default/Extensions/deadbeef/1.0/a.js"),
            "payload",
        );

        // Fresh: the age gate holds it back even though nothing references it.
        let gated = plan(&root, "Default", 30);
        assert!(gated.findings.is_empty(), "{:?}", gated.findings);

        // No gate: the reference check on its own finds it.
        let open = plan(&root, "Default", 0);
        assert_eq!(open.findings.len(), 1);
        assert_eq!(open.findings[0].kind, Kind::Orphan);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn without_preferences_nothing_is_proposed() {
        let root = temp_dir("noprefs");
        write(&root.join("Default/Extensions/abcdef1234/1.0/a.js"), "a");

        let plan = plan(&root, "Default", 0);
        assert!(
            plan.findings.is_empty(),
            "a missing Preferences must disable the extension scan, got {:?}",
            plan.findings
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_removes_what_the_plan_lists() {
        let root = temp_dir("run");
        let victim = root.join("Crashpad/reports/abc.dmp");
        write(&victim, "dump");

        let plan = Plan {
            findings: vec![Finding {
                label: "Crashpad/reports".into(),
                kind: Kind::Dump,
                bytes: 4,
                files: 1,
                paths: vec![victim.clone()],
            }],
            total_bytes: 4,
            scanned_bytes: 4,
        };
        let result = run(&plan);
        assert_eq!(result.removed, 1);
        assert_eq!(result.freed_bytes, 4);
        assert!(!victim.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn aged_out_rejects_nothing_measurable() {
        assert!(!aged_out(None, Duration::from_secs(1)));
        assert!(!aged_out(
            Some(SystemTime::now()),
            Duration::from_secs(86_400)
        ));
    }
}
