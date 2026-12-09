//! How much memory this process holds right now, for `fuli status` and the idle budget.

use fuli_ipc::MemorySnapshot;

const UNKNOWN: MemorySnapshot = MemorySnapshot {
    working_set_bytes: 0,
    private_bytes: 0,
};

#[cfg(windows)]
pub fn current_process_memory() -> MemorySnapshot {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: the struct is plain data sized by `cb`, and the handle is this process's own
    // pseudo-handle, which is always valid.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = zeroed();
        counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            counters.cb,
        );
        if ok == 0 {
            return UNKNOWN;
        }
        MemorySnapshot {
            working_set_bytes: counters.WorkingSetSize as u64,
            private_bytes: counters.PrivateUsage as u64,
        }
    }
}

#[cfg(target_os = "macos")]
pub fn current_process_memory() -> MemorySnapshot {
    // Resident size also counts shared system-framework pages, so the footprint (what
    // Activity Monitor calls "Memory") is the honest private number.
    // SAFETY: the struct is plain data and the call only fills it for this process.
    unsafe {
        let mut info: libc::rusage_info_v2 = std::mem::zeroed();
        let ptr = (&mut info as *mut libc::rusage_info_v2).cast::<libc::rusage_info_t>();
        if libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, ptr) != 0 {
            return UNKNOWN;
        }
        MemorySnapshot {
            working_set_bytes: info.ri_resident_size,
            private_bytes: info.ri_phys_footprint,
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn current_process_memory() -> MemorySnapshot {
    let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else {
        return UNKNOWN;
    };
    let Some(resident_pages) = statm
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse::<u64>().ok())
    else {
        return UNKNOWN;
    };
    // SAFETY: sysconf only reads a system constant.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE).max(4096) as u64 };
    MemorySnapshot {
        working_set_bytes: resident_pages * page_size,
        private_bytes: resident_pages * page_size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_holds_some_memory() {
        assert!(current_process_memory().working_set_bytes > 0);
    }
}
