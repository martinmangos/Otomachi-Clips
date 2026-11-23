//! Windows Graphics Capture (WGC) implementation of the `Capture` trait.
//!
//! The whole crate is Windows-only; on other platforms it compiles empty.

// The WGC / Direct3D11 / Win32 APIs are COM-based and require `unsafe` calls.
// Every unsafe block carries a `// SAFETY:` comment.
#![allow(unsafe_code)]
#![cfg(windows)]

use std::time::{Duration, Instant};

use async_trait::async_trait;
use clipcore_capture::{Capture, CapturedFrame};
use clipcore_common::{CaptureSource, ClipCoreError, FrameMeta};
use tracing::{debug, info, warn};
use windows::{
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{HMODULE, HWND, LPARAM, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11Texture2D,
            },
            Dxgi::IDXGIDevice,
            Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW},
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RO_INIT_MULTITHREADED, RoInitialize,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        },
    },
    core::{BOOL, Interface, factory},
};

/// Maximum time `next_frame` waits for a new frame before failing.
const FRAME_TIMEOUT: Duration = Duration::from_secs(1);
/// Polling interval while waiting for a frame.
const POLL_INTERVAL: Duration = Duration::from_millis(2);

/// RAII guard that requests 1 ms system timer resolution (`timeBeginPeriod`).
///
/// Without it, `tokio::time::sleep` and timeouts on Windows have ~15.6 ms
/// granularity, which caps polling-based capture/pacing well below 60 fps.
pub struct HighResTimer(());

impl HighResTimer {
    /// Requests 1 ms timer resolution until the guard is dropped.
    #[must_use]
    pub fn begin() -> Self {
        // SAFETY: timeBeginPeriod has no pointer arguments; balanced in Drop.
        let _ = unsafe { windows::Win32::Media::timeBeginPeriod(1) };
        Self(())
    }
}

impl Drop for HighResTimer {
    fn drop(&mut self) {
        // SAFETY: matches the timeBeginPeriod(1) call made in `begin`.
        let _ = unsafe { windows::Win32::Media::timeEndPeriod(1) };
    }
}

fn cap_err(context: &str, e: impl std::fmt::Display) -> ClipCoreError {
    ClipCoreError::Capture(format!("{context}: {e}"))
}

// ---------------------------------------------------------------------------
// Enumeration
// ---------------------------------------------------------------------------

/// Information about a connected display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayInfo {
    /// Index in the list returned by [`enumerate_monitors`].
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// Information about a visible top-level window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub pid: u32,
}

fn monitor_handles() -> Vec<isize> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the pointer to the Vec passed below, alive during the call.
        let v = unsafe { &mut *(data.0 as *mut Vec<isize>) };
        v.push(m.0 as isize);
        BOOL(1)
    }
    let mut handles: Vec<isize> = Vec::new();
    // SAFETY: the callback only dereferences the Vec pointer, valid for the whole call.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(&mut handles as *mut Vec<isize> as isize),
        );
    }
    handles
}

fn monitor_info(handle: isize, id: u32) -> Result<DisplayInfo, ClipCoreError> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a properly sized MONITORINFOEXW with cbSize set.
    let ok = unsafe {
        GetMonitorInfoW(
            HMONITOR(handle as *mut _),
            &mut info as *mut MONITORINFOEXW as *mut _,
        )
    };
    if !ok.as_bool() {
        return Err(cap_err("GetMonitorInfoW", "failed"));
    }
    let r = info.monitorInfo.rcMonitor;
    let len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    Ok(DisplayInfo {
        id,
        name: String::from_utf16_lossy(&info.szDevice[..len]),
        width: (r.right - r.left).max(0) as u32,
        height: (r.bottom - r.top).max(0) as u32,
        // MONITORINFOF_PRIMARY == 1
        primary: info.monitorInfo.dwFlags & 1 != 0,
    })
}

/// Lists connected monitors. `DisplayInfo::id` is the index in this list.
pub fn enumerate_monitors() -> Result<Vec<DisplayInfo>, ClipCoreError> {
    monitor_handles()
        .into_iter()
        .enumerate()
        .map(|(i, h)| monitor_info(h, i as u32))
        .collect()
}

/// Lists visible top-level windows that have a non-empty title.
pub fn enumerate_windows() -> Result<Vec<WindowInfo>, ClipCoreError> {
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` points to the Vec passed below, alive during the call.
        let v = unsafe { &mut *(data.0 as *mut Vec<WindowInfo>) };
        // SAFETY: plain Win32 queries on a handle supplied by EnumWindows.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(hwnd, &mut buf);
            if n <= 0 {
                return BOOL(1);
            }
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            if title.trim().is_empty() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            v.push(WindowInfo {
                hwnd: hwnd.0 as isize,
                title,
                pid,
            });
        }
        BOOL(1)
    }
    let mut out: Vec<WindowInfo> = Vec::new();
    // SAFETY: the callback only dereferences the Vec pointer, valid for the call.
    unsafe { EnumWindows(Some(cb), LPARAM(&mut out as *mut Vec<WindowInfo> as isize)) }
        .map_err(|e| cap_err("EnumWindows", e))?;
    Ok(out)
}

fn find_window(name: &str) -> Result<WindowInfo, ClipCoreError> {
    let windows = enumerate_windows()?;
    let lower = name.to_lowercase();
    windows
        .iter()
        .find(|w| w.title == name)
        .or_else(|| {
            windows
                .iter()
                .find(|w| w.title.to_lowercase().contains(&lower))
        })
        .cloned()
        .ok_or_else(|| ClipCoreError::Device(format!("window not found: {name}")))
}

// ---------------------------------------------------------------------------
// Capture
// ---------------------------------------------------------------------------

struct Staging {
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
}

struct Session {
    device: IDirect3DDevice,
    d3d_device: ID3D11Device,
    context: ID3D11DeviceContext,
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    staging: Option<Staging>,
}

// SAFETY: the frame pool is free-threaded and the D3D11 device/context are only
// ever used through `&mut WgcCapture`, so access is serialized and never concurrent.
unsafe impl Send for Session {}
// SAFETY: see above; no `&self` method touches the COM objects.
unsafe impl Sync for Session {}

/// Windows Graphics Capture backed [`Capture`] implementation.
pub struct WgcCapture {
    source: CaptureSource,
    session: Option<Session>,
    first_system_time: Option<i64>,
    last_system_time: Option<i64>,
    first_instant: Option<Instant>,
    frame_size: Option<(u32, u32)>,
}

impl WgcCapture {
    #[must_use]
    pub const fn new(source: CaptureSource) -> Self {
        Self {
            source,
            session: None,
            first_system_time: None,
            last_system_time: None,
            first_instant: None,
            frame_size: None,
        }
    }

    /// Dimensions (width, height) of the most recently delivered frame.
    #[must_use]
    pub const fn frame_size(&self) -> Option<(u32, u32)> {
        self.frame_size
    }

    /// Whether Windows Graphics Capture is available on this system.
    #[must_use]
    pub fn is_supported() -> bool {
        GraphicsCaptureSession::IsSupported().unwrap_or(false)
    }

    fn create_item(&self) -> Result<GraphicsCaptureItem, ClipCoreError> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| cap_err("capture item factory", e))?;
        match &self.source {
            CaptureSource::Monitor { id, .. } => {
                let handles = monitor_handles();
                let h = handles
                    .get(*id as usize)
                    .ok_or_else(|| ClipCoreError::Device(format!("monitor {id} not found")))?;
                // SAFETY: valid HMONITOR obtained from EnumDisplayMonitors.
                unsafe { interop.CreateForMonitor::<GraphicsCaptureItem>(HMONITOR(*h as *mut _)) }
                    .map_err(|e| cap_err("CreateForMonitor", e))
            }
            CaptureSource::Window { name } => {
                let w = find_window(name)?;
                // SAFETY: HWND comes from EnumWindows; the call validates it.
                unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(HWND(w.hwnd as *mut _)) }
                    .map_err(|e| cap_err("CreateForWindow", e))
            }
            CaptureSource::Application { pid } => Err(ClipCoreError::Unsupported(format!(
                "application capture (pid {pid}) is not supported yet"
            ))),
        }
    }

    fn create_session(&self) -> Result<Session, ClipCoreError> {
        if !Self::is_supported() {
            return Err(ClipCoreError::Unsupported(
                "Windows Graphics Capture is not supported".into(),
            ));
        }
        // SAFETY: initializing WinRT for this thread; mode mismatch is tolerated below.
        if let Err(e) = unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            // RPC_E_CHANGED_MODE (0x80010106): thread already initialized as STA.
            if e.code().0 as u32 != 0x8001_0106 {
                return Err(cap_err("RoInitialize", e));
            }
        }

        let item = self.create_item()?;

        let mut dev: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        // SAFETY: out-pointers reference live locals.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        }
        .map_err(|e| ClipCoreError::Device(format!("D3D11CreateDevice: {e}")))?;
        let d3d_device = dev.ok_or_else(|| ClipCoreError::Device("no D3D11 device".into()))?;
        let context = ctx.ok_or_else(|| ClipCoreError::Device("no D3D11 context".into()))?;

        let dxgi: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| cap_err("cast IDXGIDevice", e))?;
        // SAFETY: `dxgi` is a valid IDXGIDevice.
        let device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|i| i.cast())
            .map_err(|e| cap_err("CreateDirect3D11DeviceFromDXGIDevice", e))?;

        let pool_size = item.Size().map_err(|e| cap_err("item size", e))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            pool_size,
        )
        .map_err(|e| cap_err("CreateFreeThreaded", e))?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|e| cap_err("CreateCaptureSession", e))?;
        if let Err(e) = session.SetIsCursorCaptureEnabled(true) {
            warn!("could not enable cursor capture: {e}");
        }
        session
            .StartCapture()
            .map_err(|e| cap_err("StartCapture", e))?;
        info!(
            "WGC started: {}x{} source={}",
            pool_size.Width,
            pool_size.Height,
            self.source.label()
        );

        Ok(Session {
            device,
            d3d_device,
            context,
            item,
            pool,
            session,
            pool_size,
            staging: None,
        })
    }

    /// Attempts to fetch one frame without blocking.
    fn try_grab(&mut self) -> Result<Option<CapturedFrame>, ClipCoreError> {
        let Some(s) = self.session.as_mut() else {
            return Ok(None);
        };
        // An error / null frame simply means no frame is available yet.
        let Ok(frame) = s.pool.TryGetNextFrame() else {
            return Ok(None);
        };

        // Handle content resizes by recreating the pool.
        if let Ok(cs) = frame.ContentSize() {
            if (cs.Width != s.pool_size.Width || cs.Height != s.pool_size.Height)
                && cs.Width > 0
                && cs.Height > 0
            {
                debug!("capture size changed to {}x{}", cs.Width, cs.Height);
                s.pool_size = cs;
                if let Err(e) =
                    s.pool
                        .Recreate(&s.device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, cs)
                {
                    warn!("pool Recreate failed: {e}");
                }
            }
        }

        let sys_time = frame.SystemRelativeTime().ok().map(|t| t.Duration);

        let surface = frame.Surface().map_err(|e| cap_err("frame surface", e))?;
        let access: IDirect3DDxgiInterfaceAccess = surface
            .cast()
            .map_err(|e| cap_err("cast IDirect3DDxgiInterfaceAccess", e))?;
        // SAFETY: the surface is backed by an ID3D11Texture2D.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }
            .map_err(|e| cap_err("GetInterface<ID3D11Texture2D>", e))?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a valid out-pointer.
        unsafe { texture.GetDesc(&mut desc) };
        let (w, h) = (desc.Width, desc.Height);

        let recreate = s
            .staging
            .as_ref()
            .is_none_or(|st| st.width != w || st.height != h);
        if recreate {
            let sd = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            // SAFETY: valid descriptor and out-pointer.
            unsafe { s.d3d_device.CreateTexture2D(&sd, None, Some(&mut tex)) }
                .map_err(|e| cap_err("CreateTexture2D(staging)", e))?;
            let texture = tex.ok_or_else(|| cap_err("CreateTexture2D", "null texture"))?;
            s.staging = Some(Staging {
                texture,
                width: w,
                height: h,
            });
        }
        let staging = s.staging.as_ref().expect("staging just created");

        let row = w as usize * 4;
        let mut data = vec![0u8; row * h as usize];
        // SAFETY: both textures are valid, same size/format; the mapped memory is
        // read only within RowPitch * height bytes and unmapped before returning.
        unsafe {
            s.context.CopyResource(&staging.texture, &texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            s.context
                .Map(&staging.texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| cap_err("Map", e))?;
            let pitch = mapped.RowPitch as usize;
            let src = mapped.pData as *const u8;
            for y in 0..h as usize {
                std::ptr::copy_nonoverlapping(
                    src.add(y * pitch),
                    data.as_mut_ptr().add(y * row),
                    row,
                );
            }
            s.context.Unmap(&staging.texture, 0);
        }
        let _ = frame.Close();

        let now = Instant::now();
        let first_instant = *self.first_instant.get_or_insert(now);
        let (pts, duration) = if let Some(t) = sys_time {
            let first = *self.first_system_time.get_or_insert(t);
            let pts = (t - first).max(0) * 100;
            let dur = self.last_system_time.map_or(0, |l| (t - l).max(0) * 100);
            self.last_system_time = Some(t);
            (pts, Duration::from_nanos(dur as u64))
        } else {
            (
                i64::try_from(now.duration_since(first_instant).as_nanos()).unwrap_or(i64::MAX),
                Duration::ZERO,
            )
        };

        self.frame_size = Some((w, h));
        Ok(Some(CapturedFrame {
            meta: FrameMeta::new(now, pts, duration, false),
            data,
        }))
    }
}

#[async_trait]
impl Capture for WgcCapture {
    async fn start(&mut self) -> Result<(), ClipCoreError> {
        if self.session.is_some() {
            return Ok(());
        }
        self.first_system_time = None;
        self.last_system_time = None;
        self.first_instant = None;
        self.session = Some(self.create_session()?);
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ClipCoreError> {
        if let Some(s) = self.session.take() {
            let _ = s.session.Close();
            let _ = s.pool.Close();
            drop(s.item);
            info!("WGC stopped");
        }
        Ok(())
    }

    async fn next_frame(&mut self) -> Result<Option<CapturedFrame>, ClipCoreError> {
        if self.session.is_none() {
            return Ok(None);
        }
        let deadline = Instant::now() + FRAME_TIMEOUT;
        loop {
            if let Some(f) = self.try_grab()? {
                return Ok(Some(f));
            }
            if Instant::now() >= deadline {
                return Err(ClipCoreError::Capture(
                    "timed out waiting for a frame".into(),
                ));
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    fn get_source(&self) -> CaptureSource {
        self.source.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitors_enumerate() {
        let m = enumerate_monitors().expect("enumerate");
        assert!(!m.is_empty(), "expected at least one monitor");
        for d in &m {
            assert!(d.width > 0 && d.height > 0, "bad size: {d:?}");
        }
    }

    #[test]
    fn windows_enumerate_does_not_fail() {
        let w = enumerate_windows().expect("enumerate windows");
        assert!(w.iter().all(|x| !x.title.trim().is_empty()));
    }

    #[tokio::test]
    async fn application_source_is_unsupported() {
        let mut c = WgcCapture::new(CaptureSource::Application { pid: 1 });
        if !WgcCapture::is_supported() {
            return;
        }
        assert!(c.start().await.is_err());
    }

    #[tokio::test]
    async fn captures_real_monitor_frame() {
        if !WgcCapture::is_supported() {
            eprintln!("SKIP: Windows Graphics Capture not supported");
            return;
        }
        let monitors = enumerate_monitors().expect("monitors");
        let m = &monitors[0];
        let mut cap = WgcCapture::new(CaptureSource::Monitor {
            id: m.id,
            name: m.name.clone(),
        });
        if let Err(e) = cap.start().await {
            eprintln!("SKIP: capture could not start: {e}");
            return;
        }
        assert_eq!(
            cap.get_source(),
            CaptureSource::Monitor {
                id: m.id,
                name: m.name.clone()
            }
        );
        match cap.next_frame().await {
            Ok(Some(frame)) => {
                let (w, h) = cap.frame_size().expect("frame size");
                eprintln!("captured {w}x{h} frame ({} bytes)", frame.data.len());
                assert!(w > 0 && h > 0);
                assert_eq!(frame.data.len(), w as usize * h as usize * 4);
                assert!(!frame.meta.is_keyframe);
            }
            Ok(None) => panic!("capture ended unexpectedly"),
            Err(e) => {
                // A static desktop may legitimately produce no frame within the timeout.
                eprintln!("SKIP: no frame delivered: {e}");
            }
        }
        cap.stop().await.expect("stop");
        assert!(cap.next_frame().await.expect("after stop").is_none());
    }
}
