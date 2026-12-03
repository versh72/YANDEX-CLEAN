//! CPU-time sampling, so a trim only touches the processes that are asleep.
//!
//! Working set alone is a bad signal: a tab reading a video file has a huge
//! working set and is very much in use. CPU time over a window is the honest
//! measure of "nobody is looking at this".

use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::K32GetProcessMemoryInfo;
use windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS;
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

const MB: f64 = 1024.0 * 1024.0;

/// One process with both its memory and its recent CPU activity.
#[derive(Debug, Clone)]
pub struct ProcLoad {
    pub pid: u32,
    /// Resident megabytes.
    pub working_set_mb: f64,
    /// CPU usage over the sampling window, in percent of one core.
    pub cpu_pct: f64,
}

impl ProcLoad {
    /// A process is idle when it used almost no CPU for the whole window.
    pub fn is_idle(&self, cpu_threshold: f64, min_working_set_mb: f64) -> bool {
        self.cpu_pct <= cpu_threshold && self.working_set_mb >= min_working_set_mb
    }
}

fn filetime_units(ft: &FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// `(cpu_100ns, working_set_mb, private_mb)` for one pid, or `None` when the
/// process died or refuses access — both are normal.
fn sample_one(pid: u32) -> Option<(u64, f64, f64)> {
    let handle: HANDLE = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle == 0 as HANDLE {
        return None;
    }

    let mut created: FILETIME = unsafe { std::mem::zeroed() };
    let mut exited: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };

    let times_ok =
        unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) } != 0;

    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mem_ok = unsafe { K32GetProcessMemoryInfo(handle, &mut counters, counters.cb) } != 0;

    // SAFETY: handle came from OpenProcess above and is owned here.
    unsafe { CloseHandle(handle) };

    if !times_ok {
        return None;
    }

    let cpu = filetime_units(&kernel) + filetime_units(&user);
    let ws = if mem_ok {
        counters.WorkingSetSize as f64 / MB
    } else {
        0.0
    };
    let private = if mem_ok {
        counters.PagefileUsage as f64 / MB
    } else {
        0.0
    };

    Some((cpu, ws, private))
}

fn names(target: &str) -> Vec<(u32, u32)> {
    let want = target.to_ascii_lowercase();
    let mut out = Vec::new();

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot as isize == -1 {
        return out;
    }

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while ok {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        if name.to_ascii_lowercase() == want {
            out.push((entry.th32ProcessID, entry.th32ParentProcessID));
        }
        ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }

    // SAFETY: snapshot is a live handle from CreateToolhelp32Snapshot.
    unsafe { CloseHandle(snapshot) };
    out
}

/// Samples every matching process twice, `window` apart, and returns them with
/// a CPU percentage relative to one core. Sorted by resident memory, largest
/// first. Costs exactly `window` of wall time.
pub fn measure(target: &str, window: Duration) -> Vec<ProcLoad> {
    let first: Vec<(u32, u64, f64)> = names(target)
        .into_iter()
        .filter_map(|(pid, _ppid)| sample_one(pid).map(|(cpu, ws, _)| (pid, cpu, ws)))
        .collect();

    std::thread::sleep(window);

    let window_units = window.as_millis().max(1) as f64 * 10_000.0;
    let mut out: Vec<ProcLoad> = first
        .into_iter()
        .filter_map(|(pid, cpu_before, _)| {
            let (cpu_after, ws, _) = sample_one(pid)?;
            let delta = cpu_after.saturating_sub(cpu_before) as f64;
            let cpu_pct = (delta / window_units) * 100.0;
            Some(ProcLoad {
                pid,
                working_set_mb: ws,
                cpu_pct: cpu_pct.max(0.0),
            })
        })
        .collect();

    out.sort_by(|a, b| {
        b.working_set_mb
            .partial_cmp(&a.working_set_mb)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}
