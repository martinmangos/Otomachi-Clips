//! Which adapter drives each screen (ADR-054).
//!
//! Windows' display configuration says it. DXGI does not: on a hybrid PC it
//! reports a screen on whichever adapter the asking program runs on, so it
//! cannot tell how the screen is wired.

use otomachi_common::AdapterId;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
    QueryDisplayConfig,
};

/// How a screen is connected, as far as Windows says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connector {
    /// The laptop's own panel.
    Internal,
    DisplayPort,
    Hdmi,
    Other,
}

/// An active screen and the adapter that drives it.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayLink {
    /// `\\.\DISPLAY1`: the name of [`crate::DisplayInfo`].
    pub gdi_name: String,
    pub adapter: AdapterId,
    pub connector: Connector,
    pub refresh_hz: f64,
}

/// `DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY`, by its documented values.
const fn connector_of(technology: i32) -> Connector {
    match technology {
        // INTERNAL, DISPLAYPORT_EMBEDDED, UDI_EMBEDDED.
        i32::MIN | 11 | 13 => Connector::Internal,
        // DISPLAYPORT_EXTERNAL, UDI_EXTERNAL.
        10 | 12 => Connector::DisplayPort,
        // HDMI.
        5 => Connector::Hdmi,
        _ => Connector::Other,
    }
}

/// The active screens. Empty when Windows cannot say.
#[must_use]
pub fn display_links() -> Vec<DisplayLink> {
    let (mut paths, mut modes) = (0u32, 0u32);
    // SAFETY: the out-pointers are valid locals.
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) }.0 != 0
    {
        return Vec::new();
    }
    let mut path_info = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
    let mut mode_info = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
    // SAFETY: both arrays have the sizes just reported.
    let queried = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            path_info.as_mut_ptr(),
            &mut modes,
            mode_info.as_mut_ptr(),
            None,
        )
    };
    if queried.0 != 0 {
        return Vec::new();
    }
    path_info.truncate(paths as usize);
    path_info
        .iter()
        .filter_map(|path| {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            name.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            };
            // SAFETY: the packet has its type, size and target set.
            if unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } != 0 {
                return None;
            }
            let end = name
                .viewGdiDeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(name.viewGdiDeviceName.len());
            let rate = path.targetInfo.refreshRate;
            Some(DisplayLink {
                gdi_name: String::from_utf16_lossy(&name.viewGdiDeviceName[..end]),
                adapter: AdapterId {
                    high: path.sourceInfo.adapterId.HighPart,
                    low: path.sourceInfo.adapterId.LowPart,
                },
                connector: connector_of(path.targetInfo.outputTechnology.0),
                refresh_hz: f64::from(rate.Numerator) / f64::from(rate.Denominator.max(1)),
            })
        })
        .collect()
}

/// The adapter that drives the screen `gdi_name`.
#[must_use]
pub fn adapter_driving(gdi_name: &str) -> Option<AdapterId> {
    display_links()
        .into_iter()
        .find(|link| link.gdi_name.eq_ignore_ascii_case(gdi_name))
        .map(|link| link.adapter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connectors_are_read_from_windows_values() {
        assert_eq!(connector_of(i32::MIN), Connector::Internal);
        assert_eq!(connector_of(11), Connector::Internal);
        assert_eq!(connector_of(10), Connector::DisplayPort);
        assert_eq!(connector_of(5), Connector::Hdmi);
        assert_eq!(connector_of(4), Connector::Other);
    }

    #[test]
    fn every_active_screen_names_an_adapter() {
        // A PC without a screen (a build server) has none to check.
        for link in display_links() {
            assert!(link.gdi_name.starts_with(r"\\.\DISPLAY"), "{link:?}");
            assert!(link.refresh_hz > 0.0, "{link:?}");
        }
    }
}
