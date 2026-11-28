//! Facts about the running Windows, for logs and diagnostic reports.

use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;

/// `major.minor.build`. Unlike `GetVersionEx`, `RtlGetVersion` is not limited
/// by the executable manifest.
#[must_use]
pub fn windows_build() -> String {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: u32::try_from(size_of::<OSVERSIONINFOW>()).unwrap_or_default(),
        ..Default::default()
    };
    // SAFETY: `info` is a valid out-structure with its size set.
    if unsafe { RtlGetVersion(&mut info) }.is_err() {
        return "unknown".to_string();
    }
    format!(
        "{}.{}.{}",
        info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
    )
}
