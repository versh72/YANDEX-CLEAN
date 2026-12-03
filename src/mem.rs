//! Memory pressure reading via `GlobalMemoryStatusEx`.

use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const MB: u64 = 1024 * 1024;

/// Snapshot of physical and commit memory.
#[derive(Debug, Clone, Copy)]
pub struct MemInfo {
    /// `dwMemoryLoad` — percentage of physical memory in use, 0..=100.
    pub load_pct: u32,
    pub total_mb: u64,
    pub avail_mb: u64,
    pub commit_mb: u64,
    pub commit_limit_mb: u64,
}

impl MemInfo {
    pub fn used_mb(&self) -> u64 {
        self.total_mb.saturating_sub(self.avail_mb)
    }

    pub fn commit_pct(&self) -> u32 {
        if self.commit_limit_mb == 0 {
            return 0;
        }
        let pct = (self.commit_mb as f64 / self.commit_limit_mb as f64) * 100.0;
        pct.clamp(0.0, 100.0) as u32
    }
}

/// Reads current memory state. Returns `None` only if the Win32 call fails,
/// which on a normally booted system does not happen.
pub fn read() -> Option<MemInfo> {
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;

    // SAFETY: dwLength is set to the exact struct size, which is the contract.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return None;
    }

    Some(MemInfo {
        load_pct: status.dwMemoryLoad,
        total_mb: status.ullTotalPhys / MB,
        avail_mb: status.ullAvailPhys / MB,
        commit_mb: status
            .ullTotalPageFile
            .saturating_sub(status.ullAvailPageFile)
            / MB,
        commit_limit_mb: status.ullTotalPageFile / MB,
    })
}
