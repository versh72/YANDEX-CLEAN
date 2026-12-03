//! A controlled experiment: start the browser with a throwaway profile, load a
//! fixed set of pages, measure the private commit of *that* process tree, then
//! tear it down and repeat with a different flag set.
//!
//! Why this exists: a trim moves pages around and changes nothing real. Only
//! process topology and per-renderer heap limits change private commit, and the
//! only way to prove which flag does what is to run both configurations on the
//! same machine, same pages, same window of time.
//!
//! The trial never touches the user's own profile: it gets its own
//! `--user-data-dir` in `%TEMP%`, which is deleted afterwards.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use crate::flags::Preset;
use crate::proc;
use crate::report;

/// Pages used by every arm of the experiment.
///
/// Twelve tabs over six sites, two each. The duplication is deliberate: it is
/// the only shape where `--process-per-site` and `--renderer-process-limit`
/// have anything to merge. With one tab per site the renderer count is identical
/// on both arms and the comparison measures noise instead of flags.
pub const DEFAULT_URLS: [&str; 12] = [
    "https://ru.wikipedia.org/wiki/Chromium",
    "https://ru.wikipedia.org/wiki/V8_(%D0%B4%D0%B2%D0%B8%D0%B6%D0%BE%D0%BA)",
    "https://www.youtube.com/",
    "https://www.youtube.com/feed/subscriptions",
    "https://yandex.ru/maps/",
    "https://yandex.ru/maps/213/moscow/",
    "https://market.yandex.ru/",
    "https://market.yandex.ru/catalog/electronics",
    "https://mail.yandex.ru/",
    "https://mail.yandex.ru/inbox",
    "https://habr.com/ru/",
    "https://habr.com/ru/hubs/",
];

#[derive(Debug, Clone)]
pub struct Arm {
    pub label: String,
    pub preset: Option<Preset>,
}

#[derive(Debug, Clone, Default)]
pub struct Result {
    pub label: String,
    pub processes: usize,
    pub resident_mb: f64,
    pub commit_mb: f64,
    /// Highest commit seen while the pages were still loading. The settled
    /// figure is the one that matters at the end, but the peak is what the user
    /// actually experiences during the first minute after opening a session, and
    /// a preset that merges renderers early shows up here rather than at rest.
    pub peak_commit_mb: f64,
    pub spawn_ms: u128,
}

fn temp_profile(tag: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("yc-trial-{tag}-{stamp}"))
}

fn spawn(exe: &str, profile: &Path, preset: Option<Preset>, urls: &[&str]) -> Option<Child> {
    let mut command = Command::new(exe);
    command
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--new-window");
    if let Some(preset) = preset {
        for flag in preset.flags() {
            command.arg(flag);
        }
    }
    for url in urls {
        command.arg(url);
    }
    command.spawn().ok()
}

/// Runs one arm: spawn, settle, measure the whole descendant tree, tear down.
pub fn run_arm(exe: &str, arm: &Arm, urls: &[&str], settle: Duration) -> Result {
    let started = Instant::now();
    let profile = temp_profile(&arm.label.replace([' ', '/'], "-"));

    let Some(mut child) = spawn(exe, &profile, arm.preset, urls) else {
        return Result {
            label: arm.label.clone(),
            ..Default::default()
        };
    };
    let root = child.id();
    let spawn_ms = started.elapsed().as_millis();

    // Give the pages time to actually load: a trial measured during the first
    // paint would flatter whichever preset starts fastest. Sample on the way, so
    // the peak is reported next to the settled figure instead of being lost.
    let mut peak: f64 = 0.0;
    let samples = 12u32;
    let step = settle / samples;
    for _ in 0..samples {
        std::thread::sleep(step);
        let (commit, _, _) = proc::measure_pids(&proc::descendants(root));
        if commit > peak {
            peak = commit;
        }
    }
    // `Duration / samples` truncates; sleep the remainder so every arm gets the
    // same window to the millisecond.
    let sampled = step * samples;
    if sampled < settle {
        std::thread::sleep(settle - sampled);
    }

    let pids = proc::descendants(root);
    let (commit, resident, alive) = proc::measure_pids(&pids);

    // The process tree is measured before teardown so no arm inherits the
    // other's leftovers. Measurement is already taken, so a graceful close
    // costs nothing statistically and avoids leaving profile locks behind.
    proc::close_windows(&pids);
    for _ in 0..15 {
        std::thread::sleep(Duration::from_millis(100));
        if proc::descendants(root).len() <= 1 {
            break;
        }
    }
    proc::kill_pids(&pids);
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&profile);

    Result {
        label: arm.label.clone(),
        processes: alive,
        resident_mb: resident,
        commit_mb: commit,
        peak_commit_mb: peak.max(commit),
        spawn_ms,
    }
}

/// Runs every arm and returns the results in the same order.
pub fn compare(
    exe: &str,
    arms: &[Arm],
    urls: &[&str],
    settle: Duration,
    progress: &mut dyn FnMut(&str, usize, usize),
) -> Vec<Result> {
    let mut out = Vec::with_capacity(arms.len());
    for (index, arm) in arms.iter().enumerate() {
        progress(&arm.label, index + 1, arms.len());
        out.push(run_arm(exe, arm, urls, settle));
    }
    out
}

/// Prints the comparison table plus the honest verdict line.
pub fn print(results: &[Result], settle: Duration, urls: usize) {
    println!();
    println!(
        "  {} pages, {} s settle window, throwaway profile per arm.",
        urls,
        settle.as_secs()
    );
    println!();
    println!(
        "  {:<24} {:>10} {:>12} {:>12} {:>12} {:>10}",
        "", "PROCESSES", "PEAK", "RESIDENT", "COMMIT", "START"
    );
    for r in results {
        println!(
            "  {:<24} {:>10} {:>12} {:>12} {:>12} {:>9} ms",
            r.label,
            r.processes,
            report::mb(r.peak_commit_mb),
            report::mb(r.resident_mb),
            report::mb(r.commit_mb),
            r.spawn_ms
        );
    }

    if results.len() >= 2 {
        let base = &results[0];
        println!();
        for candidate in results.iter().skip(1) {
            let commit_delta = candidate.commit_mb - base.commit_mb;
            let commit_pct = if base.commit_mb > 0.0 {
                100.0 * commit_delta / base.commit_mb
            } else {
                0.0
            };
            let resident_delta = candidate.resident_mb - base.resident_mb;
            println!(
                "  {} vs {}: commit {:+.0} MB ({:+.0}%), peak {:+.0} MB, resident {:+.0} MB, processes {:+.0}",
                candidate.label,
                base.label,
                commit_delta,
                commit_pct,
                candidate.peak_commit_mb - base.peak_commit_mb,
                resident_delta,
                candidate.processes as f64 - base.processes as f64
            );
        }
    }

    println!();
    println!("  This is the number a trim cannot produce: commit, same pages, same machine.");
}
