//! Low-frequency process diagnostics in the existing local rotating log.
#![allow(unsafe_code, reason = "Win32 current-process accounting")]

use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

pub(crate) fn log_process() {
    let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
    let mut handles = 0;
    // SAFETY: this is the pseudo-handle of the current process; do not close it.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: EX has the base layout; its full size is supplied.
    let measured = unsafe {
        K32GetProcessMemoryInfo(
            process,
            (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>(),
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    };
    if !measured.as_bool() {
        return;
    }
    // SAFETY: handles is a live output value.
    let handles = unsafe { GetProcessHandleCount(process, &mut handles) }
        .ok()
        .map(|()| handles);
    tracing::info!(
        pid = std::process::id(),
        private_bytes = memory.PrivateUsage,
        working_set = memory.WorkingSetSize,
        peak_working_set = memory.PeakWorkingSetSize,
        ?handles,
        "process resources"
    );
}
