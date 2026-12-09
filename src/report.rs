//! Terminal rendering. No colour codes: the tool must look identical in
//! conhost, Windows Terminal and a redirected pipe.

use crate::mem::MemInfo;
use crate::proc::Proc;
use crate::profile::ProfileInfo;

pub fn mb(v: f64) -> String {
    if v >= 1024.0 {
        format!("{:.2} GB", v / 1024.0)
    } else {
        format!("{:.0} MB", v)
    }
}

pub fn bytes(v: u64) -> String {
    let m = v as f64 / (1024.0 * 1024.0);
    if m >= 1024.0 {
        format!("{:.2} GB", m / 1024.0)
    } else if m >= 1.0 {
        format!("{:.0} MB", m)
    } else {
        format!("{:.0} KB", v as f64 / 1024.0)
    }
}

pub fn delta(v: f64) -> String {
    if v == 0.0 {
        "no change".to_string()
    } else if v < 0.0 {
        format!("-{}", mb(v.abs()))
    } else {
        format!("+{}", mb(v))
    }
}

/// Wall-clock stamp for a long-running command. Taken from the OS rather than
/// from a formatted `SystemTime`, because a monitor line has to match the clock
/// the user is looking at, not UTC.
pub fn clock() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    // SAFETY: SYSTEMTIME is plain-old-data, and GetLocalTime fills it on return.
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

pub fn bar(value: f64, max: f64, width: usize) -> String {
    if max <= 0.0 {
        return "░".repeat(width);
    }
    let filled = ((value / max) * width as f64).round() as usize;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

pub fn header(title: &str) {
    println!();
    println!("{title}");
    println!("{}", "─".repeat(title.chars().count().max(28)));
}

pub fn memory_line(mem: &MemInfo) {
    println!(
        "  RAM   {}  {}% of {} used, {} free",
        bar(mem.used_mb() as f64, mem.total_mb as f64, 24),
        mem.load_pct,
        bytes(mem.total_mb * 1024 * 1024),
        bytes(mem.avail_mb * 1024 * 1024),
    );
    if mem.commit_limit_mb > 0 {
        println!(
            "  Swap  {}  {}% commit, {} of {}",
            bar(mem.commit_mb as f64, mem.commit_limit_mb as f64, 24),
            mem.commit_pct(),
            bytes(mem.commit_mb * 1024 * 1024),
            bytes(mem.commit_limit_mb * 1024 * 1024),
        );
    }
}

pub fn process_table(procs: &[Proc], label: &str) {
    if procs.is_empty() {
        println!("  {label}: not running");
        return;
    }

    let total_ws: f64 = procs.iter().map(|p| p.working_set_mb).sum();
    let total_priv: f64 = procs.iter().map(|p| p.private_mb).sum();
    let max = procs.iter().map(|p| p.working_set_mb).fold(0.0, f64::max);

    println!(
        "  {label}: {} processes, {} resident, {} committed",
        procs.len(),
        mb(total_ws / 1.0),
        mb(total_priv / 1.0)
    );
    println!();
    println!(
        "  {:>7}  {:>10}  {:>10}  SHARE",
        "PID", "RESIDENT", "PRIVATE"
    );
    for p in procs.iter().take(16) {
        let tag = if p.is_root(procs) { " root" } else { "" };
        println!(
            "  {:>7}  {:>10}  {:>10}  {}{tag}",
            p.pid,
            mb(p.working_set_mb),
            mb(p.private_mb),
            bar(p.working_set_mb, max, 18)
        );
    }
    if procs.len() > 16 {
        println!("  … and {} more processes", procs.len() - 16);
    }
}

pub fn audit_report(info: &ProfileInfo) {
    println!("  profile root: {}", info.root.display());
    println!(
        "  measured: {} in {} directories, {} profiles",
        bytes(info.total_bytes),
        info.dirs.len(),
        info.profiles.len()
    );
    println!();

    let max = info.dirs.iter().map(|d| d.bytes).fold(1, u64::max) as f64;
    for d in &info.dirs {
        println!(
            "  {:>9}  {}  {}  ({} files)",
            bytes(d.bytes),
            bar(d.bytes as f64, max, 20),
            d.label,
            d.files
        );
    }
    if let Some(top) = info.dirs.first() {
        println!("\n  largest: {}", top.path.display());
    }

    header("Extensions");
    if info.extension_names.is_empty() {
        println!("  none installed in the Default profile");
    } else {
        println!(
            "  {} installed — each one is a process plus a content script on every page:",
            info.extension_count
        );
        for name in info.extension_names.iter().take(24) {
            println!("    • {name}");
        }
        if info.extension_count > 24 {
            println!("    … and {} more", info.extension_count - 24);
        }
    }

    header("Preferences");
    println!(
        "  Preferences file: {} — large values here mean a long-lived profile with lots of site state.",
        bytes(info.preferences_bytes)
    );
}
