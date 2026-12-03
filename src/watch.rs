//! Live terminal monitor. Redraws in place, no dependencies, no cursor games
//! that could be left behind if the user hits Ctrl+C.

use std::time::Duration;

use crate::console::{sparkline, Out, Paint};
use crate::mem;
use crate::proc;

pub fn run(target: &str, interval: Duration) {
    let out = Out::new();
    let mut history: Vec<f64> = Vec::with_capacity(64);
    let mut ticks: u64 = 0;

    println!("{}", out.paint(Paint::Dim, "Ctrl+C to stop."));
    std::thread::sleep(Duration::from_millis(600));

    loop {
        let mem = mem::read();
        let procs = proc::find(target);
        let resident: f64 = procs.iter().map(|p| p.working_set_mb).sum();
        let commit: f64 = procs.iter().map(|p| p.private_mb).sum();

        history.push(resident);
        if history.len() > 56 {
            history.remove(0);
        }
        ticks += 1;

        out.clear();

        let title = format!("yc watch — {target} — tick {ticks}");
        println!("{}", out.paint(Paint::Bold, &title));
        println!("{}", out.paint(Paint::Dim, &"─".repeat(64)));

        if let Some(m) = &mem {
            let bar = crate::report::bar(m.used_mb() as f64, m.total_mb as f64, 22);
            let colour = if m.load_pct >= 85 {
                Paint::Red
            } else if m.load_pct >= 65 {
                Paint::Yellow
            } else {
                Paint::Green
            };
            println!(
                "{:<8} {}  {}%   {} free of {}",
                out.paint(Paint::Dim, "SYSTEM"),
                out.paint(colour, &bar),
                m.load_pct,
                crate::report::bytes(m.avail_mb * 1024 * 1024),
                crate::report::bytes(m.total_mb * 1024 * 1024),
            );
        }

        let bmax = history.iter().copied().fold(1.0_f64, f64::max);
        let bbar = crate::report::bar(resident, bmax.max(resident), 22);
        println!(
            "{:<8} {}  {}   {} procs",
            out.paint(Paint::Dim, "BROWSER"),
            out.paint(Paint::Cyan, &bbar),
            crate::report::mb(resident),
            procs.len(),
        );
        println!(
            "{:<8} {} committed   {} processes",
            out.paint(Paint::Dim, "COMMIT "),
            crate::report::mb(commit),
            procs.len(),
        );
        println!(
            "{:<8} {}",
            out.paint(Paint::Dim, "HISTORY"),
            out.paint(Paint::Magenta, &sparkline(&history))
        );

        println!("{}", out.paint(Paint::Dim, &"─".repeat(64)));
        println!("{:>7}  {:>10}  {:>10}", "PID", "RESIDENT", "PRIVATE");
        let max = procs
            .iter()
            .map(|p| p.working_set_mb)
            .fold(1.0_f64, f64::max);
        for p in procs.iter().take(10) {
            println!(
                "{:>7}  {:>10}  {:>10}  {}",
                p.pid,
                crate::report::mb(p.working_set_mb),
                crate::report::mb(p.private_mb),
                out.paint(Paint::Blue, &crate::report::bar(p.working_set_mb, max, 16)),
            );
        }

        out.flush();
        std::thread::sleep(interval);
    }
}
