//! Windows Graphics Capture (WGC) implementation of the `Capture` trait.
//!
//! The whole crate is Windows-only; on other platforms it compiles empty.

// The WGC / Direct3D11 / Win32 APIs are COM-based and require `unsafe` calls.
// Every unsafe block carries a `// SAFETY:` comment.
#![allow(unsafe_code, reason = "WGC, Direct3D 11 and Win32 are COM based")]
#![cfg(windows)]

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use otomachi_capture::{Capture, CapturedFrame};
use otomachi_common::AdapterId;
use otomachi_common::{CaptureSource, FrameMeta, OtomachiError};
use tracing::{debug, info, warn};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess,
            GraphicsCaptureAccessKind, GraphicsCaptureDirtyRegionMode, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{CloseHandle, HMODULE, HWND, LPARAM, RECT, SetLastError, WIN32_ERROR},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN},
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG,
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
                D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice,
                ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
            },
            Dxgi::{
                CreateDXGIFactory1, DXGI_GPU_PREFERENCE_MINIMUM_POWER, IDXGIAdapter, IDXGIDevice,
                IDXGIFactory6,
            },
            Gdi::{
                DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW,
                GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFOEXW,
                MonitorFromWindow,
            },
        },
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RO_INIT_MULTITHREADED, RoInitialize,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
        },
    },
    core::{BOOL, IInspectable, Interface, PCWSTR, PWSTR, factory},
};

/// D3D11 types a GPU frame consumer needs, so callers need no `windows` dependency.
pub use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device as D3d11Device, ID3D11Texture2D as D3d11Texture,
};

mod ablation;
mod copy;
mod delivery;
pub mod displays;
pub mod gpu_load;
mod handover;
mod journal;
mod listing;
mod priority;
mod session;
mod sources;

pub use copy::CopyStats;
use delivery::{captured_before, instant_of};
pub use journal::Entry as JournalEntry;
use journal::Fate;
pub use listing::{ListedWindow, MonitorModel, listable_windows, monitor_models};
use sources::*;
pub use sources::{
    DisplayInfo, WindowInfo, enumerate_monitors, enumerate_windows, exe_name_of_pid,
    exe_path_of_pid, foreground_fullscreen_pid, pid_of_exe,
};

/// WGC frame pool depth: 2 loses grid slots at 120 fps (ADR-027).
/// Frames Windows can fill. Up to three are held here (the newest, the one
/// before and a small change waiting), so it always has three of its own.
const FRAME_POOL_SIZE: i32 = 6;
/// Maximum time `next_frame` waits for a new frame before failing.
const FRAME_TIMEOUT: Duration = Duration::from_secs(1);
/// Polling interval while waiting for a frame.
const POLL_INTERVAL: Duration = Duration::from_millis(2);

/// Refresh rate in Hz of the primary display mode, if Windows reports one.
#[must_use]
pub fn display_refresh_hz() -> Option<f64> {
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `mode` is a valid DEVMODEW with `dmSize` set.
    let ok = unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool();
    // 0 and 1 mean "hardware default".
    (ok && mode.dmDisplayFrequency > 1).then(|| f64::from(mode.dmDisplayFrequency))
}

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

fn cap_err(context: &str, e: impl std::fmt::Display) -> OtomachiError {
    OtomachiError::Capture(format!("{context}: {e}"))
}

// ---------------------------------------------------------------------------
// Enumeration
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Capture
// ---------------------------------------------------------------------------

struct Staging {
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
}

/// A captured frame kept on the GPU: Windows' own, held open so its texture
/// stays as it is until closed. Copying each one into a texture of our own cost
/// GPU time the game needed (ADR-038).
struct GpuSlot {
    frame: Direct3D11CaptureFrame,
    /// BGRA, the frame's surface.
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
}

impl Drop for GpuSlot {
    fn drop(&mut self) {
        // Gives the buffer back to Windows.
        let _ = self.frame.Close();
    }
}

/// The latest frame of a capture in GPU mode; see [`WgcCapture::gpu_frame`].
#[derive(Clone)]
pub struct GpuFrame {
    pub texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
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
    gpu_slot: Option<GpuSlot>,
    /// The GPU-mode frame before `gpu_slot`.
    gpu_prev: Option<GpuSlot>,
    /// Set by `GraphicsCaptureItem.Closed` (the captured window went away).
    closed: Arc<AtomicBool>,
    /// Captured window, when the source is one: `Closed` does not always fire
    /// (e.g. killed process), so its existence is polled too.
    hwnd: Option<isize>,
    /// The newest delivery that changed almost nothing, not copied yet; see
    /// [`WgcCapture::take_small_change`].
    small_change: Option<Direct3D11CaptureFrame>,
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
    /// Pixel buffer returned through [`WgcCapture::recycle_buffer`], reused by
    /// the next frame so its allocation (and page faults) are not repeated.
    spare: Option<Vec<u8>>,
    copy_stats: CopyStats,
    /// Frames captured before this instant are not wanted.
    not_before: Option<Instant>,
    /// How often Windows is asked for frames.
    delivery: delivery::Delivery,
    /// Benchmark-only, see [`WgcCapture::keep_journal`].
    journal: journal::Journal,
    /// GPU mode: frames stay in VRAM (see [`WgcCapture::gpu_frame`]) and
    /// `CapturedFrame::data` is empty.
    gpu_frames: bool,
    /// Benchmark-only, see [`WgcCapture::use_power_saving_gpu`].
    power_saving_gpu: bool,
    /// The adapter the capture's device is created on (ADR-054); `None`: the
    /// process's default one.
    adapter: Option<AdapterId>,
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
            spare: None,
            copy_stats: CopyStats {
                frames: 0,
                total: Duration::ZERO,
            },
            not_before: None,
            delivery: delivery::Delivery::UNPACED,
            journal: journal::Journal::OFF,
            gpu_frames: false,
            power_saving_gpu: false,
            adapter: None,
        }
    }

    /// Switches GPU mode (ADR-026 step 5). On, `next_frame` keeps each frame on
    /// the GPU, its texture read through [`Self::gpu_frame`], and returns
    /// an empty `data`; off (the default) it returns BGRA pixels in `data`.
    /// May be changed while running.
    pub const fn set_gpu_frames(&mut self, on: bool) {
        self.gpu_frames = on;
    }

    /// Whether GPU mode is on.
    #[must_use]
    pub const fn gpu_frames(&self) -> bool {
        self.gpu_frames
    }

    /// The capture's D3D11 device (video support, multithread protected) for a
    /// consumer that reads [`Self::gpu_frame`]. `None` before `start`.
    #[must_use]
    pub fn d3d_device(&self) -> Option<D3d11Device> {
        self.session.as_ref().map(|s| s.d3d_device.clone())
    }

    /// The newest frame delivered in GPU mode. Valid until the next `next_frame`.
    #[must_use]
    pub fn gpu_frame(&self) -> Option<GpuFrame> {
        let slot = self.session.as_ref()?.gpu_slot.as_ref()?;
        Some(GpuFrame {
            texture: slot.texture.clone(),
            width: slot.width,
            height: slot.height,
        })
    }

    /// The frame delivered before [`Self::gpu_frame`], for filling the slot
    /// between the two. `None` until two frames arrived. Valid until the next
    /// `next_frame`.
    #[must_use]
    pub fn previous_gpu_frame(&self) -> Option<GpuFrame> {
        let slot = self.session.as_ref()?.gpu_prev.as_ref()?;
        Some(GpuFrame {
            texture: slot.texture.clone(),
            width: slot.width,
            height: slot.height,
        })
    }

    /// Reads the newest GPU-mode frame back to CPU as tightly packed BGRA, for
    /// when the consumer cannot use [`Self::gpu_frame`] after all.
    ///
    /// # Errors
    /// When there is no GPU frame or the copy fails.
    pub fn read_gpu_frame(&mut self) -> Result<(Vec<u8>, u32, u32), OtomachiError> {
        let s = self
            .session
            .as_mut()
            .ok_or_else(|| cap_err("read_gpu_frame", "capture not started"))?;
        let texture = s
            .gpu_slot
            .as_ref()
            .map(|g| g.texture.clone())
            .ok_or_else(|| cap_err("read_gpu_frame", "no GPU frame yet"))?;
        let (w, h, data, _) = Self::copy_texture(s, &texture, None)?;
        Ok((data, w, h))
    }

    /// The rate frames are used at. With a much faster source, Windows is
    /// asked for fewer of them. Set it before `start`.
    pub fn set_target_fps(&mut self, fps: u32) {
        self.delivery = delivery::Delivery::for_fps(fps);
    }

    /// Frames captured before `instant` are discarded before any copy: the
    /// caller would drop them. `None` (the default) delivers everything.
    ///
    /// A fixed minimum spacing between frames instead also discarded frames
    /// the caller needed, 5.6 ms apart on a 180 Hz screen (ADR-035).
    pub const fn set_not_before(&mut self, instant: Option<Instant>) {
        self.not_before = instant;
    }

    /// Dimensions (width, height) of the most recently delivered frame.
    ///
    /// These are the exact dimensions of the returned `CapturedFrame::data`
    /// (`w * h * 4` bytes, BGRA). They may be odd; callers that need even
    /// dimensions (the encoder) must crop.
    #[must_use]
    pub const fn frame_size(&self) -> Option<(u32, u32)> {
        self.frame_size
    }

    /// Counters for the copy path since creation.
    #[must_use]
    pub const fn copy_stats(&self) -> CopyStats {
        self.copy_stats
    }

    /// Hands back the pixel buffer of a frame that is no longer needed so the
    /// next `next_frame` can reuse its allocation. Optional: without it every
    /// frame allocates a new buffer.
    pub fn recycle_buffer(&mut self, buf: Vec<u8>) {
        self.spare = Some(buf);
    }

    /// Whether Windows Graphics Capture is available on this system.
    #[must_use]
    pub fn is_supported() -> bool {
        GraphicsCaptureSession::IsSupported().unwrap_or(false)
    }

    /// Attempts to fetch one frame without blocking.
    fn try_grab(&mut self) -> Result<Option<CapturedFrame>, OtomachiError> {
        let Some(s) = self.session.as_mut() else {
            return Ok(None);
        };
        // SAFETY: IsWindow accepts any handle value, stale ones included.
        let gone = s
            .hwnd
            .is_some_and(|h| !unsafe { IsWindow(Some(HWND(h as *mut _))) }.as_bool());
        if gone || s.closed.load(Ordering::SeqCst) {
            return Err(OtomachiError::Device("capture item closed".into()));
        }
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
                if let Some(held) = s.small_change.take() {
                    self.journal.let_go(&held);
                }
                if let Err(e) = s.pool.Recreate(
                    &s.device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    FRAME_POOL_SIZE,
                    cs,
                ) {
                    warn!("pool Recreate failed: {e}");
                }
            }
        }

        let sys_time = frame.SystemRelativeTime().ok().map(|t| t.Duration);
        // The cursor, or something small elsewhere on the desktop: the picture
        // is the one before it. It must not take the slot of the next one.
        let small = self.first_system_time.is_some() && delivery::changes_almost_nothing(&frame);
        // Surplus of a fast source, which the caller would drop.
        let anchor = self.first_instant.zip(self.first_system_time);
        let surplus = sys_time.is_some_and(|t| captured_before(anchor, t, self.not_before));
        // Small changes count as surplus: while the cursor floods the
        // deliveries, asking for fewer spares the GPU what the picture does not
        // need (measured, ADR-036).
        let used = !small && !surplus;
        if let Some(interval) = sys_time.and_then(|t| self.delivery.observe(t, used)) {
            session::set_update_interval(&s.session, interval);
        }
        self.journal.note(Fate::of(small, surplus), sys_time);
        if small {
            if let Some(older) = s.small_change.replace(frame) {
                self.journal.let_go(&older);
                let _ = older.Close();
            }
            return Ok(None);
        }
        // Not wanted: drop it before the copy.
        if surplus {
            let _ = frame.Close();
            return Ok(None);
        }
        // This picture is newer than any small change still waiting.
        if let Some(older) = s.small_change.take() {
            self.journal.let_go(&older);
            let _ = older.Close();
        }

        self.deliver(frame, sys_time).map(Some)
    }
}

#[async_trait]
impl Capture for WgcCapture {
    async fn start(&mut self) -> Result<(), OtomachiError> {
        if self.session.is_some() {
            return Ok(());
        }
        self.first_system_time = None;
        self.last_system_time = None;
        self.first_instant = None;
        self.delivery.restart();
        self.session = Some(self.create_session()?);
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), OtomachiError> {
        if let Some(s) = self.session.take() {
            let _ = s.session.Close();
            let _ = s.pool.Close();
            drop(s.item);
            info!("WGC stopped");
        }
        Ok(())
    }

    async fn next_frame(&mut self) -> Result<Option<CapturedFrame>, OtomachiError> {
        if self.session.is_none() {
            return Ok(None);
        }
        let deadline = Instant::now() + FRAME_TIMEOUT;
        loop {
            if let Some(f) = self.try_grab()? {
                return Ok(Some(f));
            }
            if Instant::now() >= deadline {
                return Err(OtomachiError::Capture(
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
mod tests;
