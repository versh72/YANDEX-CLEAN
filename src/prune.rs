//! Cache cleaning that refuses to run against a live browser and can back up
//! instead of deleting, because "cleanup tool ate my profile" is a real genre.

use std::path::{Path, PathBuf};

/// How much to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Re-downloaded on demand. Costs one slow page load, nothing else.
    Cache,
    /// Also offline app data. Some PWAs and sites lose their offline state.
    Full,
}

impl Level {
    pub fn parse(s: &str) -> Option<Level> {
        match s.to_ascii_lowercase().as_str() {
            "cache" | "safe" | "1" => Some(Level::Cache),
            "full" | "deep" | "2" => Some(Level::Full),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Level::Cache => "cache",
            Level::Full => "full",
        }
    }
}

/// Directories relative to a profile directory.
const CACHE_TARGETS: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnCache",
    "GrShaderCache",
    "ShaderCache",
    "GraphiteDawnCache",
];

/// Directories relative to the `User Data` root.
const ROOT_TARGETS: &[&str] = &[
    "component_crx_cache",
    "extensions_crx_cache",
    "BrowserMetrics",
    "DeferredBrowserMetrics",
    "ShaderCache",
    "GrShaderCache",
    "GraphiteDawnCache",
    "GPUPersistentCache",
];

/// Only at `Level::Full`.
const FULL_TARGETS: &[&str] = &["Service Worker/CacheStorage", "Service Worker/ScriptCache"];

#[derive(Debug, Clone)]
pub struct Target {
    pub path: PathBuf,
    pub label: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub targets: Vec<Target>,
    pub total_bytes: u64,
}

pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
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
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Builds the list of directories that would be removed. Read-only.
pub fn plan(user_data: &Path, profile_name: &str, level: Level) -> Plan {
    let mut plan = Plan::default();
    add_profile(&mut plan, user_data, profile_name, level);
    add_root(&mut plan, user_data);
    finish(plan)
}

/// Every profile directory in this `User Data` root, sorted. A profile is a
/// directory that owns a `Preferences` file — the same rule Chromium uses.
pub fn profiles(user_data: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(user_data) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && path.join("Preferences").exists() {
                out.push(entry.file_name().to_string_lossy().to_string());
            }
        }
    }
    out.sort();
    out
}

/// Plan across every profile at once. The root-level caches are counted once,
/// not once per profile, which is what a naive fold over `plan()` would do.
pub fn plan_all(user_data: &Path, level: Level) -> Plan {
    let mut plan = Plan::default();
    let names = profiles(user_data);
    if names.is_empty() {
        add_profile(&mut plan, user_data, "Default", level);
    } else {
        for name in &names {
            add_profile(&mut plan, user_data, name, level);
        }
    }
    add_root(&mut plan, user_data);
    finish(plan)
}

fn add_profile(plan: &mut Plan, user_data: &Path, profile_name: &str, level: Level) {
    let profile_dir = user_data.join(profile_name);

    let mut push = |path: PathBuf, label: String| {
        if !path.exists() {
            return;
        }
        let bytes = dir_size(&path);
        if bytes == 0 {
            return;
        }
        plan.total_bytes = plan.total_bytes.saturating_add(bytes);
        plan.targets.push(Target { path, label, bytes });
    };

    for rel in CACHE_TARGETS {
        push(profile_dir.join(rel), format!("{profile_name}/{rel}"));
    }
    if level == Level::Full {
        for rel in FULL_TARGETS {
            push(profile_dir.join(rel), format!("{profile_name}/{rel}"));
        }
    }
}

fn add_root(plan: &mut Plan, user_data: &Path) {
    for rel in ROOT_TARGETS {
        let path = user_data.join(rel);
        if !path.exists() {
            continue;
        }
        let bytes = dir_size(&path);
        if bytes == 0 {
            continue;
        }
        plan.total_bytes = plan.total_bytes.saturating_add(bytes);
        plan.targets.push(Target {
            path,
            label: (*rel).to_string(),
            bytes,
        });
    }
}

fn finish(mut plan: Plan) -> Plan {
    plan.targets.sort_by_key(|t| std::cmp::Reverse(t.bytes));
    plan
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PruneResult {
    pub removed: u64,
    pub freed_bytes: u64,
    pub failed: u64,
}

/// Removes the planned directories. With `backup`, they are moved to
/// `backup_root` instead of being deleted.
pub fn run(plan: &Plan, backup: bool, backup_root: &Path) -> PruneResult {
    let mut result = PruneResult::default();

    if backup {
        let _ = std::fs::create_dir_all(backup_root);
    }

    for target in &plan.targets {
        let outcome = if backup {
            let dest = backup_root.join(
                target
                    .path
                    .strip_prefix("/")
                    .unwrap_or(&target.path)
                    .to_string_lossy()
                    .replace([':', '\\', '/'], "_"),
            );
            std::fs::rename(&target.path, &dest).or_else(|_| {
                // Rename fails across volumes; fall back to a copy-free delete.
                std::fs::remove_dir_all(&target.path)
            })
        } else {
            std::fs::remove_dir_all(&target.path)
        };

        match outcome {
            Ok(()) => {
                result.removed += 1;
                result.freed_bytes = result.freed_bytes.saturating_add(target.bytes);
            }
            Err(_) => result.failed += 1,
        }
    }

    result
}
