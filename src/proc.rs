//! Process enumeration, working-set measurement and trimming.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, MAX_PATH};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{
    EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
};

const MB: f64 = 1024.0 * 1024.0;

/// One process we can see and, if asked, squeeze.
#[derive(Debug, Clone)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    /// Working set in megabytes — the part currently resident in RAM.
    pub working_set_mb: f64,
    /// Private commit in megabytes — the part the process has actually asked for.
    pub private_mb: f64,
}

impl Proc {
    /// Parent process id, useful for spotting the browser's main process:
    /// the one nobody else claims as a parent is the root.
    pub fn is_root(&self, all: &[Proc]) -> bool {
        !all.iter().any(|p| p.pid == self.ppid)
    }
}

fn snapshot_processes() -> Vec<(u32, u32, String)> {
    let mut out = Vec::with_capacity(256);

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
            .unwrap_or(MAX_PATH as usize);
        let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        out.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
        ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }

    // SAFETY: snapshot is a live handle returned by CreateToolhelp32Snapshot.
    unsafe { CloseHandle(snapshot) };
    out
}

/// Working set and private bytes for a live process, in megabytes.
/// Returns `None` when the process is gone or refuses access — a normal race.
fn memory_of(pid: u32) -> Option<(f64, f64)> {
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
            0,
            pid,
        )
    };
    if handle == 0 as HANDLE {
        return None;
    }

    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;

    // SAFETY: counters.cb is set to the exact struct size as the API requires.
    let ok = unsafe { K32GetProcessMemoryInfo(handle, &mut counters, counters.cb) };
    // SAFETY: handle came from OpenProcess and is not shared.
    unsafe { CloseHandle(handle) };

    if ok == 0 {
        return None;
    }

    Some((
        counters.WorkingSetSize as f64 / MB,
        counters.PagefileUsage as f64 / MB,
    ))
}

/// Every process whose executable name matches `target` (case-insensitive),
/// measured and sorted by working set, largest first.
pub fn find(target: &str) -> Vec<Proc> {
    let want = target.to_ascii_lowercase();
    let mut out = Vec::new();

    for (pid, ppid, name) in snapshot_processes() {
        if !name.to_ascii_lowercase().eq(&want) {
            continue;
        }
        let (ws, private) = memory_of(pid).unwrap_or((0.0, 0.0));
        out.push(Proc {
            pid,
            ppid,
            working_set_mb: ws,
            private_mb: private,
        });
    }

    out.sort_by(|a, b| {
        b.working_set_mb
            .partial_cmp(&a.working_set_mb)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Result of one trim pass.
#[derive(Debug, Clone, Copy, Default)]
pub struct TrimResult {
    pub seen: usize,
    pub trimmed: usize,
    /// Working set released by this pass, in megabytes. An estimate: measured
    /// before and after on the same pass, so it excludes pages faulted back in.
    pub released_mb: f64,
}

/// Drops the working set of every matching process. Pages go to the standby
/// list and the pagefile; the next touch of a page costs a fault.
pub fn trim(target: &str, dry_run: bool) -> TrimResult {
    let want = target.to_ascii_lowercase();
    let mut result = TrimResult::default();

    for (pid, _ppid, name) in snapshot_processes() {
        if !name.to_ascii_lowercase().eq(&want) {
            continue;
        }
        result.seen += 1;

        if dry_run {
            result.trimmed += 1;
            if let Some((ws, _)) = memory_of(pid) {
                result.released_mb += ws;
            }
            continue;
        }

        let handle = unsafe {
            OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if handle == 0 as HANDLE {
            continue;
        }

        let before = memory_of(pid).map(|(ws, _)| ws).unwrap_or(0.0);
        // SAFETY: handle is a live process handle carrying PROCESS_SET_QUOTA.
        let ok = unsafe { EmptyWorkingSet(handle) };
        // SAFETY: handle is owned here and closed exactly once.
        unsafe { CloseHandle(handle) };

        if ok != 0 {
            result.trimmed += 1;
            let after = memory_of(pid).map(|(ws, _)| ws).unwrap_or(0.0);
            result.released_mb += (before - after).max(0.0);
        }
    }

    result
}

/// Whether at least one matching process is alive.
pub fn is_running(target: &str) -> bool {
    let want = target.to_ascii_lowercase();
    snapshot_processes()
        .iter()
        .any(|(_, _, name)| name.to_ascii_lowercase() == want)
}

/// Trims an explicit set of pids, used by the idle-only path where the decision
/// was already made from a CPU sample.
pub fn trim_pids(pids: &[u32], dry_run: bool) -> TrimResult {
    let mut result = TrimResult::default();

    for &pid in pids {
        result.seen += 1;

        if dry_run {
            result.trimmed += 1;
            if let Some((ws, _)) = memory_of(pid) {
                result.released_mb += ws;
            }
            continue;
        }

        let handle = unsafe {
            OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if handle == 0 as HANDLE {
            continue;
        }

        let before = memory_of(pid).map(|(ws, _)| ws).unwrap_or(0.0);
        // SAFETY: handle carries PROCESS_SET_QUOTA and is owned here.
        let ok = unsafe { EmptyWorkingSet(handle) };
        // SAFETY: closed exactly once, handle not used afterwards.
        unsafe { CloseHandle(handle) };

        if ok != 0 {
            result.trimmed += 1;
            let after = memory_of(pid).map(|(ws, _)| ws).unwrap_or(0.0);
            result.released_mb += (before - after).max(0.0);
        }
    }

    result
}
