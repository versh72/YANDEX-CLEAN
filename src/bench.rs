//! Before/after measurement that refuses to lie.
//!
//! A trim moves pages out of the working set. It does not reduce commit, and it
//! does not survive the next click. The benchmark prints all of that, including
//! how much resident came back a few seconds later.

use std::time::{Duration, Instant};

use crate::mem::MemInfo;
use crate::proc;

#[derive(Debug, Clone, Copy)]
pub struct Snapshot {
    pub processes: usize,
    pub resident_mb: f64,
    pub commit_mb: f64,
    pub free_mb: u64,
}

pub fn snapshot(target: &str) -> Snapshot {
    let procs = proc::find(target);
    let mem: Option<MemInfo> = crate::mem::read();
    Snapshot {
        processes: procs.len(),
        resident_mb: procs.iter().map(|p| p.working_set_mb).sum(),
        commit_mb: procs.iter().map(|p| p.private_mb).sum(),
        free_mb: mem.map(|m| m.avail_mb).unwrap_or(0),
    }
}

#[derive(Debug, Clone)]
pub struct Bench {
    pub before: Snapshot,
    pub after: Snapshot,
    pub later: Snapshot,
    pub settled_ms: u128,
    pub duration: Duration,
    pub released_mb: f64,
}

/// Measures, trims, measures immediately, then measures again after `settle`.
pub fn run(target: &str, settle: Duration) -> Bench {
    let before = snapshot(target);
    let started = Instant::now();

    proc::trim(target, false);
    let duration = started.elapsed();

    let after = snapshot(target);

    std::thread::sleep(settle);
    let settled_ms = settle.as_millis();
    let later = snapshot(target);

    let released = (before.resident_mb - after.resident_mb).max(0.0);

    Bench {
        before,
        after,
        later,
        settled_ms,
        duration,
        released_mb: released,
    }
}
