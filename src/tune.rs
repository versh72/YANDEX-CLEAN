//! Preferences tuning: the switches that live *inside* the profile rather than
//! on the command line.
//!
//! Chromium exposes Memory Saver through `performance_tuning`. Yandex ships it
//! too, it is just buried in the settings UI. Turning it on makes the browser
//! discard idle tabs — the only mechanism that reduces commit without asking
//! the user to close anything.
//!
//! Every write is backed up first and reverted by `--revert`. Only leaf keys are
//! touched: sibling settings inside the same object survive.

use std::path::Path;

use crate::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Memory Saver, no spellcheck model, no network prediction, clean shutdown.
    Balanced,
    /// Also discard idle tabs after 10 minutes.
    Aggressive,
}

#[derive(Debug, Clone)]
pub struct Change {
    pub path: Vec<&'static str>,
    pub raw: &'static str,
    pub before: Option<String>,
    pub applied: bool,
    pub note: &'static str,
}

const PREFS: &str = "Preferences";

/// `(path, raw json value, note)` — every entry is a leaf, never a whole object.
fn patches(mode: Mode) -> Vec<(Vec<&'static str>, &'static str, &'static str)> {
    let mut out: Vec<(Vec<&'static str>, &'static str, &'static str)> = vec![
        (
            vec!["performance_tuning", "high_efficiency_mode", "state"],
            "\"enabled\"",
            "Memory Saver: discard idle tabs instead of holding them in RAM",
        ),
        (
            vec!["browser", "enable_spellchecking"],
            "false",
            "No spellcheck model loaded and kept warm",
        ),
        (
            vec!["browser", "enable_autofill"],
            "false",
            "No autofill prediction service on every form field",
        ),
        (
            vec!["net", "network_prediction_options"],
            "2",
            "Network prediction off: no DNS/connection pre-resolve while typing",
        ),
        (
            vec!["profile", "exit_type"],
            "\"Normal\"",
            "Clean shutdown marker, no session restore prompt on next start",
        ),
        (
            vec!["profile", "exited_cleanly"],
            "true",
            "Same, as the boolean Chromium actually reads",
        ),
    ];

    if mode == Mode::Aggressive {
        out.push((
            vec!["performance_tuning", "tab_discarding", "enabled"],
            "true",
            "Aggressive: allow discarding of idle tabs",
        ));
        out.push((
            vec!["performance_tuning", "tab_discarding", "timeout_seconds"],
            "600",
            "Aggressive: discard after 10 minutes idle",
        ));
    }

    out
}

fn backup_path(path: &Path) -> std::path::PathBuf {
    let mut p = path.to_path_buf();
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    p.set_file_name(format!("{name}.yc-backup"));
    p
}

fn backup(user_data: &Path, profile: &str) -> std::io::Result<()> {
    let prefs = user_data.join(profile).join(PREFS);
    if prefs.exists() {
        std::fs::copy(&prefs, backup_path(&prefs))?;
    }
    Ok(())
}

pub fn revert(user_data: &Path, profile: &str) -> bool {
    let prefs = user_data.join(profile).join(PREFS);
    let bak = backup_path(&prefs);
    if !bak.exists() {
        return false;
    }
    std::fs::copy(&bak, &prefs).is_ok()
}

/// Applies the patch set. `dry_run` reports what would change without writing.
pub fn apply(user_data: &Path, profile: &str, mode: Mode, dry_run: bool) -> Vec<Change> {
    let prefs_path = user_data.join(profile).join(PREFS);
    let mut out = Vec::new();

    let Ok(mut current) = std::fs::read_to_string(&prefs_path) else {
        return out;
    };
    let original = current.clone();

    for (path, raw, note) in patches(mode) {
        let before = json::get_path(&current, &path);
        let mut change = Change {
            path,
            raw,
            before,
            applied: false,
            note,
        };

        if let Some(patched) = json::set_path(&current, &change.path, change.raw) {
            if !dry_run {
                current = patched;
            }
            change.applied = true;
        }

        out.push(change);
    }

    if !dry_run && current != original && backup(user_data, profile).is_ok() {
        let _ = std::fs::write(&prefs_path, current);
    }

    out
}
