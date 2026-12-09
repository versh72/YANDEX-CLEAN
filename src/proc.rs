//! Process enumeration, working-set measurement and trimming.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, MAX_PATH};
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

// --------------------------------------------------------- memory priority

/// `MEMORY_PRIORITY_INFORMATION` as the kernel expects it: a single ULONG.
/// The class index is `ProcessMemoryPriority` (0) and is passed as a bare
/// integer because windows-sys exposes no named constant for it.
#[repr(C)]
#[derive(Clone, Copy)]
struct MemoryPriorityInfo {
    priority: u32,
}

const PROCESS_MEMORY_PRIORITY_CLASS: i32 = 0;
const MEMORY_PRIORITY_VERY_LOW: u32 = 1;
const MEMORY_PRIORITY_NORMAL: u32 = 5;

/// How eagerly Windows may evict a process's pages. This is a kernel knob, not
/// a browser feature: nothing is disabled, no tab is closed, no API is
/// intercepted. A process at `VeryLow` simply loses the fight for standby pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPriority {
    VeryLow,
    Normal,
}

impl MemoryPriority {
    fn raw(self) -> u32 {
        match self {
            MemoryPriority::VeryLow => MEMORY_PRIORITY_VERY_LOW,
            MemoryPriority::Normal => MEMORY_PRIORITY_NORMAL,
        }
    }
}

fn with_process_for_write<T>(pid: u32, f: impl FnOnce(HANDLE) -> T) -> Option<T> {
    use windows_sys::Win32::System::Threading::PROCESS_SET_INFORMATION;

    let handle = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, pid) };
    if handle == 0 as HANDLE {
        return None;
    }
    let result = f(handle);
    // SAFETY: the handle was opened here and is closed exactly once.
    unsafe { CloseHandle(handle) };
    Some(result)
}

/// Applies a memory priority to every pid in the set. Returns how many accepted
/// it. A refusal is normal — protected processes and ones that just exited.
pub fn set_memory_priority(pids: &[u32], priority: MemoryPriority) -> usize {
    use windows_sys::Win32::System::Threading::SetProcessInformation;

    let info = MemoryPriorityInfo {
        priority: priority.raw(),
    };
    let mut applied = 0;

    for &pid in pids {
        let ok = with_process_for_write(pid, |handle| unsafe {
            // SAFETY: the class matches the struct, and the size is that struct.
            SetProcessInformation(
                handle,
                PROCESS_MEMORY_PRIORITY_CLASS,
                &info as *const MemoryPriorityInfo as *const _,
                std::mem::size_of::<MemoryPriorityInfo>() as u32,
            )
        });
        if ok == Some(1) {
            applied += 1;
        }
    }

    applied
}

// ------------------------------------------------------- process topology

/// Every process that descends from `root`, including `root` itself.
///
/// Chromium's process tree is a tree only in name — the browser process is the
/// parent of the GPU and utility processes, and renderers hang off the browser
/// process too. Walking children-to-the-bottom is enough to collect one
/// browser instance's worth of processes without reading command lines.
pub fn descendants(root: u32) -> Vec<u32> {
    let snapshot = snapshot_processes();
    let mut out = vec![root];
    let mut index = 0;
    while index < out.len() {
        let parent = out[index];
        for (pid, ppid, _) in &snapshot {
            if *ppid == parent && !out.contains(pid) {
                out.push(*pid);
            }
        }
        index += 1;
    }
    out
}

/// Sum of private commit and working set over an explicit pid set.
pub fn measure_pids(pids: &[u32]) -> (f64, f64, usize) {
    let mut commit = 0.0;
    let mut resident = 0.0;
    let mut alive = 0;
    for &pid in pids {
        if let Some((ws, private)) = memory_of(pid) {
            commit += private;
            resident += ws;
            alive += 1;
        }
    }
    (commit, resident, alive)
}

/// Terminates every pid in the set. Used to tear down a trial instance that was
/// started with its own throwaway profile.
pub fn kill_pids(pids: &[u32]) {
    use windows_sys::Win32::System::Threading::PROCESS_TERMINATE;
    for &pid in pids {
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        if handle == 0 as HANDLE {
            continue;
        }
        unsafe {
            windows_sys::Win32::System::Threading::TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

/// Asks the windows owned by the given pids to close, so a trial instance writes
/// its profile out cleanly instead of being killed.
///
/// Scoped to an explicit pid set on purpose: an earlier version matched every
/// `browser.exe` on the machine and closed the user's own browser along with the
/// throwaway one. Return value is how many windows were asked.
pub fn close_windows(pids: &[u32]) -> usize {
    use windows_sys::Win32::Foundation::{BOOL, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
    };

    struct Ctx<'a> {
        pids: &'a [u32],
        sent: usize,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if ctx.pids.contains(&pid) && IsWindowVisible(hwnd) != 0 {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            ctx.sent += 1;
        }
        1
    }

    let mut ctx = Ctx { pids, sent: 0 };
    unsafe {
        EnumWindows(Some(visit), &mut ctx as *mut Ctx as LPARAM);
    }
    ctx.sent
}
