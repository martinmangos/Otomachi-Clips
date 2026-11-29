//! Child processes in a job object (they die with the runner) and their
//! resource use.

use std::os::windows::io::AsRawHandle;
use std::process::Child;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetProcessHandleCount, GetProcessTimes, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};
use windows::core::PCWSTR;

/// Closing it kills every process assigned to it.
pub struct Job(HANDLE);

impl Job {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: unnamed job with default security.
        let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the structure and its size match the information class.
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }?;
        Ok(Self(job))
    }

    pub fn adopt(&self, child: &Child) -> windows::core::Result<()> {
        // SAFETY: both handles are live; the child handle belongs to `child`.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle())) }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle created in `new`, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Resource use of a process at one instant.
#[derive(Debug, Clone, Copy, Default)]
pub struct Usage {
    /// Kernel plus user time since the process started, in seconds.
    pub cpu_seconds: f64,
    pub working_set: u64,
    pub private_bytes: u64,
    pub handles: u32,
    pub threads: u32,
}

const fn ticks(time: FILETIME) -> u64 {
    ((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64
}

fn cpu_seconds(handle: HANDLE) -> windows::core::Result<f64> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: four valid out-pointers.
    unsafe { GetProcessTimes(handle, created, exited, kernel, user) }?;
    // FILETIME units are 100 ns.
    Ok((ticks(*kernel) + ticks(*user)) as f64 / 1e7)
}

fn memory(handle: HANDLE) -> Option<PROCESS_MEMORY_COUNTERS_EX> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: the EX structure begins with the base one and its size is passed.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            handle,
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        )
    };
    ok.as_bool().then_some(counters)
}

/// The first running process `wanted` accepts.
fn find(wanted: impl Fn(&PROCESSENTRY32W) -> bool) -> Option<PROCESSENTRY32W> {
    // SAFETY: a snapshot of all processes.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = None;
    // SAFETY: `entry` has its size set.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok();
    while more {
        if wanted(&entry) {
            found = Some(entry);
            break;
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) }.is_ok();
    }
    // SAFETY: the snapshot handle, closed once.
    let _ = unsafe { CloseHandle(snapshot) };
    found
}

fn threads(pid: u32) -> u32 {
    find(|entry| entry.th32ProcessID == pid).map_or(0, |entry| entry.cntThreads)
}

/// The id of a running program, by its file name, e.g. `dwm.exe`.
pub fn pid_of(program: &str) -> Option<u32> {
    find(|entry| {
        let length = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
        String::from_utf16_lossy(&entry.szExeFile[..length]).eq_ignore_ascii_case(program)
    })
    .map(|entry| entry.th32ProcessID)
}

/// The usage of a child that is still running.
pub fn usage(child: &Child) -> Option<Usage> {
    usage_of_handle(HANDLE(child.as_raw_handle()), child.id())
}

/// The usage of any running process of this user.
pub fn usage_of(pid: u32) -> Option<Usage> {
    let rights = PROCESS_QUERY_INFORMATION | PROCESS_VM_READ;
    // SAFETY: opens by id; the handle is closed below.
    let handle = unsafe { OpenProcess(rights, false, pid) }.ok()?;
    let usage = usage_of_handle(handle, pid);
    // SAFETY: the handle just opened, closed once.
    let _ = unsafe { CloseHandle(handle) };
    usage
}

fn usage_of_handle(handle: HANDLE, pid: u32) -> Option<Usage> {
    let cpu = cpu_seconds(handle).ok()?;
    let memory = memory(handle)?;
    let mut handles = 0;
    // SAFETY: valid out-pointer.
    let _ = unsafe { GetProcessHandleCount(handle, &mut handles) };
    Some(Usage {
        cpu_seconds: cpu,
        working_set: memory.WorkingSetSize as u64,
        private_bytes: memory.PrivateUsage as u64,
        handles,
        threads: threads(pid),
    })
}
