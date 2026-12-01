//! Runs the engine build the recording calls for, one at a time, and goes back
//! to the normal one when the other cannot record or closes by itself. It does
//! not capture, encode or listen on the pipe.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant};

use otomachi_encoder_win::{Adapter, gpu_pair, video_device};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::{HSTRING, PCWSTR};

use super::{
    EXIT_HIGH_PERFORMANCE_FAILED, EXIT_TO_HIGH_PERFORMANCE, EXIT_TO_POWER_SAVING,
    HIGH_PERFORMANCE_EXE, Role,
};

/// `CREATE_NO_WINDOW`.
const NO_WINDOW: u32 = 0x0800_0000;
/// More changes than this within [`CHANGE_WINDOW`] and it stops changing: each
/// one empties the replay memory.
const MAX_CHANGES: usize = 6;
const CHANGE_WINDOW: Duration = Duration::from_secs(600);

/// The high-performance build to supervise with, when there is a choice to make:
/// the PC has two adapters, this process is not on the high-performance one and
/// the other build is next to this one.
#[must_use]
pub fn available() -> Option<PathBuf> {
    let pair = gpu_pair().ok()??;
    let own = Adapter::of_device(&video_device(None).ok()?).ok()?;
    if own.luid == pair.high_performance.luid {
        return None;
    }
    let exe = std::env::current_exe()
        .ok()?
        .with_file_name(HIGH_PERFORMANCE_EXE);
    exe.is_file().then_some(exe)
}

/// What follows an engine that ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Next {
    /// `blocked` carries why the high-performance one is no longer used.
    Run {
        role: Role,
        blocked: Option<String>,
    },
    Quit(u8),
}

/// `code` is `None` for an engine ended from outside.
fn next(role: Role, code: Option<i32>, blocked: Option<String>) -> Next {
    let run = |role, blocked| Next::Run { role, blocked };
    let is = |expected: u8| code == Some(i32::from(expected));
    if code == Some(0) {
        return Next::Quit(0);
    }
    if is(EXIT_TO_HIGH_PERFORMANCE) {
        let role = if blocked.is_none() {
            Role::HighPerformance
        } else {
            Role::PowerSaving
        };
        return run(role, blocked);
    }
    if is(EXIT_TO_POWER_SAVING) {
        return run(Role::PowerSaving, blocked);
    }
    match role {
        Role::HighPerformance => {
            let why = if is(EXIT_HIGH_PERFORMANCE_FAILED) {
                "it could not record".to_string()
            } else {
                format!("it ended with {code:?}")
            };
            run(Role::PowerSaving, Some(why))
        }
        // As without a supervisor: the engine failed, and that is the end.
        Role::PowerSaving => Next::Quit(code.and_then(|c| u8::try_from(c).ok()).unwrap_or(1)),
    }
}

/// The recent changes of GPU.
#[derive(Default)]
struct Changes(VecDeque<Instant>);

impl Changes {
    /// Notes a change; false once there have been too many lately.
    fn allow(&mut self, now: Instant) -> bool {
        self.0.push_back(now);
        while self
            .0
            .front()
            .is_some_and(|first| now.duration_since(*first) > CHANGE_WINDOW)
        {
            self.0.pop_front();
        }
        self.0.len() <= MAX_CHANGES
    }
}

/// One supervisor per pipe: a second one would only fight over it. The handle
/// is never closed: it lasts as long as the process.
fn only_one(pipe: &str) -> bool {
    let name = HSTRING::from(format!("Local\\OtomachiEngine{}", pipe.replace('\\', "-")));
    // SAFETY: the name is NUL-terminated and outlives the call.
    let created = unsafe { CreateMutexW(None, false, &name) };
    // SAFETY: reads the code the call above left.
    created.is_ok() && unsafe { GetLastError() } != ERROR_ALREADY_EXISTS
}

/// A job that ends its processes when this one ends, however it ends.
fn job() -> windows::core::Result<HANDLE> {
    // SAFETY: no attributes and no name.
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the structure matches the class and outlives the call.
    unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }?;
    Ok(job)
}

fn start(
    exe: &Path,
    args: &[OsString],
    role: Role,
    blocked: Option<&str>,
    job: Option<HANDLE>,
) -> std::io::Result<Child> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .args(["--gpu-role", role.as_arg()])
        .creation_flags(NO_WINDOW);
    if let Some(why) = blocked {
        command.args(["--gpu-blocked", why]);
    }
    let child = command.spawn()?;
    if let Some(job) = job {
        // SAFETY: both handles are open.
        let assigned = unsafe { AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())) };
        if let Err(error) = assigned {
            eprintln!("the engine is not tied to its supervisor: {error}");
        }
    }
    Ok(child)
}

/// Runs engines with `args` until one is told to shut down.
pub fn run(pipe: &str, high_performance: &Path, args: &[OsString]) -> ExitCode {
    if !only_one(pipe) {
        eprintln!("an engine is already running for {pipe}");
        return ExitCode::SUCCESS;
    }
    let Ok(own) = std::env::current_exe() else {
        return ExitCode::FAILURE;
    };
    let job = job()
        .map_err(|error| eprintln!("no job object: {error}"))
        .ok();
    let mut changes = Changes::default();
    let mut role = Role::PowerSaving;
    let mut blocked: Option<String> = None;
    loop {
        let exe = match role {
            Role::PowerSaving => own.as_path(),
            Role::HighPerformance => high_performance,
        };
        let ended = start(exe, args, role, blocked.as_deref(), job).and_then(|mut c| c.wait());
        let code = match ended {
            Ok(status) => status.code(),
            Err(error) => {
                eprintln!("cannot run {}: {error}", exe.display());
                None
            }
        };
        match next(role, code, blocked.take()) {
            Next::Quit(code) => return ExitCode::from(code),
            Next::Run {
                role: following,
                blocked: why,
            } => {
                blocked = why;
                role = following;
                if !changes.allow(Instant::now()) && blocked.is_none() {
                    blocked = Some("it changed too often".to_string());
                    role = Role::PowerSaving;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_as(role: Role, blocked: Option<&str>) -> Next {
        Next::Run {
            role,
            blocked: blocked.map(str::to_string),
        }
    }

    #[test]
    fn each_ending_says_what_follows() {
        use Role::{HighPerformance as High, PowerSaving as Low};
        let code = |c: u8| Some(i32::from(c));
        assert_eq!(next(Low, Some(0), None), Next::Quit(0));
        assert_eq!(next(High, Some(0), None), Next::Quit(0));
        assert_eq!(
            next(Low, code(EXIT_TO_HIGH_PERFORMANCE), None),
            run_as(High, None)
        );
        assert_eq!(
            next(High, code(EXIT_TO_POWER_SAVING), None),
            run_as(Low, None)
        );
        assert_eq!(
            next(High, code(EXIT_HIGH_PERFORMANCE_FAILED), None),
            run_as(Low, Some("it could not record"))
        );
        // A crash of the high-performance one brings the other back.
        assert_eq!(
            next(High, Some(-1_073_741_819), None),
            run_as(Low, Some("it ended with Some(-1073741819)"))
        );
        // Once blocked it is not tried again.
        assert_eq!(
            next(Low, code(EXIT_TO_HIGH_PERFORMANCE), Some("why".into())),
            run_as(Low, Some("why"))
        );
        // The normal one failing is the end, as it was without a supervisor.
        assert_eq!(next(Low, Some(1), None), Next::Quit(1));
        assert_eq!(next(Low, None, None), Next::Quit(1));
    }

    #[test]
    fn too_many_changes_in_a_while_stop_them() {
        let start = Instant::now();
        let mut changes = Changes::default();
        for minute in 0..6 {
            assert!(changes.allow(start + Duration::from_secs(minute * 60)));
        }
        assert!(!changes.allow(start + Duration::from_secs(360)));
        // Old ones are forgotten.
        assert!(changes.allow(start + Duration::from_secs(2000)));
    }
}
