//! Reclaiming memory the browser is holding but not using.
//!
//! `trim` empties a working set, which is cosmetic: Windows refills it on the
//! next paint. Two things are not cosmetic, and both are done here:
//!
//! 1. **Memory priority.** A process at `MEMORY_PRIORITY_VERY_LOW` loses the
//!    fight for standby pages, so the kernel trims it before anything else on
//!    the box. That is a durable property of the process, not a one-shot sweep,
//!    and it applies only to renderers that were measured as idle.
//! 2. **Renderer memory pressure.** Chromium exposes
//!    `Memory.simulatePressureNotification` over the DevTools protocol. A
//!    `critical` notification makes Blink and V8 drop caches, compiled regexps,
//!    and dead objects *inside* the renderer. This is the same signal the
//!    browser sends itself when the machine runs out of RAM — sending it early
//!    is cheaper than letting the whole system hit the wall.
//!
//! Neither lever closes a tab, disables an extension, or changes a site's
//! behaviour. The second one costs a first-paint after the fact, which is why it
//! is opt-in per run and reported honestly.

use std::path::Path;
use std::time::Duration;

use crate::cdp;
use crate::proc::{self, MemoryPriority};
use crate::smart;

/// What one relief pass did, in numbers a user can check.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    /// Browser processes seen at all.
    pub seen: usize,
    /// Processes that measured as idle and were demoted.
    pub demoted: usize,
    /// Processes left alone because they were using CPU.
    pub busy: usize,
    /// Page targets that accepted a pressure notification.
    pub flushed: usize,
    /// Page targets that refused or timed out.
    pub failed: usize,
    /// Commit before the pass, megabytes.
    pub commit_before_mb: f64,
    /// Commit after the pass and a short settle, megabytes.
    pub commit_after_mb: f64,
    /// Resident before and after, megabytes.
    pub resident_before_mb: f64,
    pub resident_after_mb: f64,
    /// Host names of the pages that were flushed. Never full URLs.
    pub targets: Vec<String>,
    /// Resident memory held by the processes that measured as idle. In a dry
    /// run this is the number that would be released; in a real run it is what
    /// the pass was allowed to touch.
    pub idle_resident_mb: f64,
}

impl Outcome {
    pub fn commit_freed_mb(&self) -> f64 {
        (self.commit_before_mb - self.commit_after_mb).max(0.0)
    }

    pub fn resident_freed_mb(&self) -> f64 {
        (self.resident_before_mb - self.resident_after_mb).max(0.0)
    }
}

/// How long to watch CPU before calling a process idle. Long enough that a
/// renderer doing a layout pass is not mistaken for a sleeping one; short enough
/// that the command still feels like a command.
pub const IDLE_WINDOW: Duration = Duration::from_millis(800);
/// Percent of one core below which a process counts as asleep.
pub const IDLE_CPU_PCT: f64 = 2.0;
/// Do not bother demoting processes that hold almost nothing.
pub const IDLE_MIN_MB: f64 = 8.0;

/// Every pid belonging to any running browser instance.
pub fn browser_pids(target: &str) -> Vec<u32> {
    let all = proc::find(target);
    let mut roots: Vec<u32> = all
        .iter()
        .filter(|p| p.is_root(&all))
        .map(|p| p.pid)
        .collect();
    roots.sort_unstable();
    roots.dedup();

    let mut out: Vec<u32> = Vec::new();
    for root in roots {
        for pid in proc::descendants(root) {
            if !out.contains(&pid) {
                out.push(pid);
            }
        }
    }
    out
}

/// Whether the browser was started in a way that exposes the DevTools endpoint.
/// Chromium writes `DevToolsActivePort` only when remote debugging is on, so its
/// absence is the honest answer to "can I flush renderer caches right now".
pub fn endpoint_ready(user_data: &Path) -> bool {
    cdp::discover(user_data).is_some()
}

fn settle(window: Duration) {
    std::thread::sleep(window);
}

/// The full pass.
///
/// `flush` sends the pressure notification to every page target. `dry_run` makes
/// every decision and measures the result without changing anything — useful to
/// answer "what would this free right now" without paying for it.
pub fn run(user_data: &Path, target: &str, dry_run: bool, flush: bool) -> Result<Outcome, String> {
    let root_pids = {
        let all = proc::find(target);
        let mut roots: Vec<u32> = all
            .iter()
            .filter(|p| p.is_root(&all))
            .map(|p| p.pid)
            .collect();
        roots.sort_unstable();
        roots.dedup();
        roots
    };

    if root_pids.is_empty() {
        return Err(format!("{target} is not running"));
    }

    let mut pids: Vec<u32> = Vec::new();
    for root in &root_pids {
        for pid in proc::descendants(*root) {
            if !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }

    let (commit_before, resident_before, _) = proc::measure_pids(&pids);

    // Idle detection runs on the whole executable, not on the pid set, because
    // smart::measure takes its own snapshot and this keeps one code path.
    let loads = smart::measure(target, IDLE_WINDOW);
    let idle: Vec<u32> = loads
        .iter()
        .filter(|p| p.is_idle(IDLE_CPU_PCT, IDLE_MIN_MB))
        .map(|p| p.pid)
        .collect();

    let mut outcome = Outcome {
        seen: loads.len(),
        busy: loads.len().saturating_sub(idle.len()),
        commit_before_mb: commit_before,
        resident_before_mb: resident_before,
        idle_resident_mb: loads
            .iter()
            .filter(|p| p.is_idle(IDLE_CPU_PCT, IDLE_MIN_MB))
            .map(|p| p.working_set_mb)
            .sum(),
        ..Outcome::default()
    };

    if !dry_run {
        outcome.demoted = proc::set_memory_priority(&idle, MemoryPriority::VeryLow);
        // Demotion alone pays off only when the system is actually under
        // pressure. Emptying the set right after makes the pages leave now, and
        // the low priority is what stops the process pulling them back while it
        // is still asleep. The two together are the durable version of `trim`.
        proc::trim_pids(&idle, false);
    } else {
        outcome.demoted = idle.len();
    }

    if flush {
        let endpoint = cdp::discover(user_data).ok_or_else(|| {
            "the browser has no DevTools endpoint — it was not started with \
             --remote-debugging-port, so renderer caches cannot be flushed \
             this run"
                .to_string()
        })?;

        let pages = cdp::pages(endpoint.port)?;
        for page in pages {
            if dry_run {
                outcome.flushed += 1;
                outcome.targets.push(page.label());
                continue;
            }
            match cdp::call(
                &page.ws,
                "Memory.simulatePressureNotification",
                "{\"level\":\"critical\"}",
            ) {
                Ok(_) => {
                    outcome.flushed += 1;
                    outcome.targets.push(page.label());
                }
                Err(_) => outcome.failed += 1,
            }
        }
    }

    // Give the kernel a moment to actually act on what was asked. Without this
    // the "after" figure is measured before anything has been trimmed and the
    // whole report looks like a no-op.
    //
    // A dry run does not measure again at all. The browser keeps allocating and
    // freeing pages on its own between the two readings, so a second sample
    // would report a delta the tool did not cause — which is exactly the kind of
    // fake saving this project exists to avoid.
    if dry_run {
        outcome.commit_after_mb = outcome.commit_before_mb;
        outcome.resident_after_mb = outcome.resident_before_mb;
    } else {
        settle(Duration::from_millis(700));
        let (commit_after, resident_after, _) = proc::measure_pids(&pids);
        outcome.commit_after_mb = commit_after;
        outcome.resident_after_mb = resident_after;
    }

    outcome.targets.sort();
    outcome.targets.dedup();

    Ok(outcome)
}

/// Puts every browser process back to normal memory priority. The counterpart to
/// `run`: demoting is a decision, and a decision without a way back is a bug.
pub fn restore(target: &str) -> Result<usize, String> {
    let pids = browser_pids(target);
    if pids.is_empty() {
        return Err(format!("{target} is not running"));
    }
    Ok(proc::set_memory_priority(&pids, MemoryPriority::Normal))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_threshold_accepts_a_sleeping_renderer() {
        let load = smart::ProcLoad {
            pid: 1,
            working_set_mb: 120.0,
            cpu_pct: 0.1,
        };
        assert!(load.is_idle(IDLE_CPU_PCT, IDLE_MIN_MB));
    }

    #[test]
    fn idle_threshold_rejects_a_playing_tab() {
        let load = smart::ProcLoad {
            pid: 2,
            working_set_mb: 400.0,
            cpu_pct: 14.0,
        };
        assert!(!load.is_idle(IDLE_CPU_PCT, IDLE_MIN_MB));
    }

    #[test]
    fn idle_threshold_rejects_a_process_that_holds_nothing() {
        let load = smart::ProcLoad {
            pid: 3,
            working_set_mb: 1.5,
            cpu_pct: 0.0,
        };
        assert!(!load.is_idle(IDLE_CPU_PCT, IDLE_MIN_MB));
    }

    #[test]
    fn freed_is_never_negative() {
        let outcome = Outcome {
            commit_before_mb: 900.0,
            commit_after_mb: 940.0,
            resident_before_mb: 500.0,
            resident_after_mb: 480.0,
            ..Outcome::default()
        };
        assert_eq!(outcome.commit_freed_mb(), 0.0);
        assert_eq!(outcome.resident_freed_mb(), 20.0);
    }
}
