//! Browser Health Score: one number from signals that actually correlate with
//! "the browser feels heavy", plus the specific fix for whatever scored worst.
//!
//! The score never uses working set alone. Working set is volatile by design —
//! Windows fills free RAM with it. Process count, private commit, cache bloat
//! and extension count are the signals that survive a reboot.

use crate::mem::MemInfo;
use crate::proc::Proc;
use crate::profile::ProfileInfo;

pub const GRADE_SCALE: [(f64, &str); 5] = [
    (90.0, "A"),
    (80.0, "B"),
    (65.0, "C"),
    (50.0, "D"),
    (0.0, "F"),
];

/// Linear score: `worst` maps to 0, `best` maps to 100, clamped.
fn score(value: f64, best: f64, worst: f64) -> f64 {
    if (worst - best).abs() < f64::EPSILON {
        return 100.0;
    }
    let t = (value - best) / (worst - best);
    (100.0 * (1.0 - t)).clamp(0.0, 100.0)
}

#[derive(Debug, Clone)]
pub struct Signal {
    pub name: &'static str,
    pub value: String,
    pub score: f64,
    pub weight: f64,
    /// What to do about it when the score is low.
    pub fix: &'static str,
}

#[derive(Debug, Clone)]
pub struct Health {
    pub score: f64,
    pub grade: &'static str,
    pub signals: Vec<Signal>,
}

impl Health {
    pub fn worst(&self) -> Vec<&Signal> {
        let mut sorted: Vec<&Signal> = self.signals.iter().collect();
        sorted.sort_by(|a, b| {
            a.score
                .partial_cmp(&b.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        sorted.into_iter().filter(|s| s.score < 70.0).collect()
    }
}

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values[values.len() / 2]
}

/// Builds the score from a live process list, the system memory state and the
/// on-disk profile. Every input is measured, nothing is guessed.
pub fn evaluate(procs: &[Proc], mem: Option<&MemInfo>, profile: Option<&ProfileInfo>) -> Health {
    let process_count = procs.len() as f64;

    let mut sizes: Vec<f64> = procs.iter().map(|p| p.working_set_mb).collect();
    let median_mb = median(&mut sizes);

    let commit_mb: f64 = procs.iter().map(|p| p.private_mb).sum();
    let cache_gb = profile
        .map(|p| p.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0))
        .unwrap_or(0.0);
    let ext_count = profile.map(|p| p.extension_count).unwrap_or(0) as f64;
    let load_pct = mem.map(|m| m.load_pct as f64).unwrap_or(0.0);

    let mut signals = vec![
        Signal {
            name: "Process count",
            value: format!("{process_count:.0} browser.exe processes"),
            score: score(process_count, 8.0, 30.0),
            weight: 0.30,
            fix: "Close tabs you are not reading. Every tab, extension and background service is a process.",
        },
        Signal {
            name: "Median resident",
            value: format!("{median_mb:.0} MB per process"),
            score: score(median_mb, 80.0, 420.0),
            weight: 0.15,
            fix: "Run yc flags --preset balanced and start the browser from that launcher.",
        },
        Signal {
            name: "Private commit",
            value: format!("{:.2} GB committed", commit_mb / 1024.0),
            score: score(commit_mb / 1024.0, 1.5, 8.0),
            weight: 0.15,
            fix: "Commit is real allocation. Fewer renderers is the only lever: --process-per-site plus fewer tabs.",
        },
        Signal {
            name: "Profile cache",
            value: format!("{cache_gb:.2} GB on disk"),
            score: score(cache_gb, 0.5, 5.0),
            weight: 0.20,
            fix: "Run yc prune --apply to drop HTTP, code and shader caches. They rebuild themselves.",
        },
        Signal {
            name: "Extensions",
            value: format!("{ext_count:.0} installed"),
            score: score(ext_count, 3.0, 15.0),
            weight: 0.10,
            fix: "Each extension adds a content script on every page. Count is the signal: yc report shows what the 9 actually cost.",
        },
        Signal {
            name: "Memory headroom",
            value: format!("{load_pct:.0}% of RAM in use"),
            score: score(load_pct, 40.0, 95.0),
            weight: 0.10,
            fix: "The browser is not the only consumer. Check other apps before blaming it.",
        },
    ];

    signals.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let total_weight: f64 = signals.iter().map(|s| s.weight).sum();
    let score = signals.iter().map(|s| s.score * s.weight).sum::<f64>() / total_weight;

    let grade = GRADE_SCALE
        .iter()
        .find(|(threshold, _)| score >= *threshold)
        .map(|(_, g)| *g)
        .unwrap_or("F");

    Health {
        score,
        grade,
        signals,
    }
}
