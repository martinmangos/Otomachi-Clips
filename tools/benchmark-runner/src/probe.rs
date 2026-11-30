//! A second Windows Graphics Capture consumer, independent of the engine: for
//! every delivery, its stamps and the workload frame number read from the
//! picture. It tells what Windows delivers, with or without the app running
//! (ADR-036).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otomachi_gpu_workload::frame_log::now_ticks;
use otomachi_gpu_workload::marker;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureDirtyRegionMode,
    GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetClientRect};
use windows::core::{HSTRING, IInspectable, Interface, PCWSTR, factory};

/// Same pool depth as the engine's capture.
const POOL_SIZE: i32 = 4;

#[derive(Debug, Clone)]
pub struct Options {
    pub title: String,
    pub seconds: u64,
    pub out: PathBuf,
    pub cursor: bool,
    /// `SetMinUpdateInterval` in 100 ns ticks; 0 leaves Windows' default.
    pub min_interval: i64,
    /// Capture the whole monitor; the window must be at its top left corner.
    pub monitor: bool,
    /// Every [`STALL_EVERY`], take no delivery for this long, as a busy
    /// consumer would: the pool fills up. Zero: never.
    pub stall: Duration,
}

/// How often [`Options::stall`] happens.
const STALL_EVERY: Duration = Duration::from_secs(2);

/// One delivery of Windows.
#[derive(Debug, Clone, Copy)]
pub struct Delivery {
    /// `SystemRelativeTime`: QPC, in 100 ns ticks.
    pub stamp: i64,
    /// When the probe received it, same clock.
    pub arrival: i64,
    /// The workload frame in the picture; `None` if unreadable.
    pub frame: Option<u32>,
    /// Changed rectangles and their pixels; `None` where Windows cannot tell.
    pub dirty: Option<(u32, u64)>,
}

/// What the frame handler reads with.
struct Reader {
    row: MarkerRow,
    deliveries: Vec<Delivery>,
}

pub fn text(context: &str, e: impl std::fmt::Display) -> String {
    format!("{context}: {e}")
}

pub fn find_window(title: &str) -> Result<(HWND, u32, u32), String> {
    let title = HSTRING::from(title);
    // SAFETY: a NUL-terminated title; no class filter.
    let hwnd =
        unsafe { FindWindowW(PCWSTR::null(), &title) }.map_err(|e| text("window not found", e))?;
    let mut area = RECT::default();
    // SAFETY: a window just found and a valid out-pointer.
    unsafe { GetClientRect(hwnd, &mut area) }.map_err(|e| text("window size", e))?;
    let size = (area.right.unsigned_abs(), area.bottom.unsigned_abs());
    Ok((hwnd, size.0, size.1))
}

pub fn create_item(hwnd: HWND, monitor: bool) -> Result<GraphicsCaptureItem, String> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| text("capture item factory", e))?;
    if monitor {
        // SAFETY: a live window.
        let handle = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY) };
        // SAFETY: the monitor just returned.
        unsafe { interop.CreateForMonitor(handle) }.map_err(|e| text("CreateForMonitor", e))
    } else {
        // SAFETY: a live window.
        unsafe { interop.CreateForWindow(hwnd) }.map_err(|e| text("CreateForWindow", e))
    }
}

pub fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice), String> {
    let (mut device, mut context) = (None, None);
    // SAFETY: default adapter and valid out-pointers.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(|e| text("D3D11CreateDevice", e))?;
    let (device, context) = device.zip(context).ok_or("no D3D11 device")?;
    // Windows copies into the pool on its own threads.
    let threads: ID3D11Multithread = context.cast().map_err(|e| text("multithread", e))?;
    // SAFETY: plain setting on a live context.
    let _ = unsafe { threads.SetMultithreadProtected(true) };
    let winrt = winrt_device(&device)?;
    Ok((device, context, winrt))
}

/// `device` as the capture's frame pool takes it.
pub fn winrt_device(device: &ID3D11Device) -> Result<IDirect3DDevice, String> {
    let dxgi: IDXGIDevice = device.cast().map_err(|e| text("IDXGIDevice", e))?;
    // SAFETY: a live DXGI device.
    unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
        .and_then(|i| i.cast())
        .map_err(|e| text("WinRT device", e))
}

fn row_texture(device: &ID3D11Device, width: u32) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: 1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: valid description and out-pointer.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .map_err(|e| text("staging row", e))?;
    texture.ok_or_else(|| "no staging row".into())
}

/// One row of the picture, through the middle of the marker strip, copied
/// where the CPU can read the frame number in it.
pub struct MarkerRow {
    context: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    width: u32,
    row_y: u32,
}

impl MarkerRow {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        Ok(Self {
            context: context.clone(),
            staging: row_texture(device, width)?,
            width,
            row_y: (f64::from(height) * marker::HEIGHT_FRACTION / 2.0) as u32,
        })
    }

    /// Queues the copy of `frame`'s marker row on the GPU.
    pub fn queue(&self, frame: &Direct3D11CaptureFrame) -> Result<(), String> {
        let source = surface_texture(frame).map_err(|e| text("frame surface", e))?;
        let area = D3D11_BOX {
            left: 0,
            top: self.row_y,
            front: 0,
            right: self.width,
            bottom: self.row_y + 1,
            back: 1,
        };
        // SAFETY: the box is inside both textures, of the same format.
        unsafe {
            self.context
                .CopySubresourceRegion(&self.staging, 0, 0, 0, 0, &source, 0, Some(&area));
        }
        Ok(())
    }

    /// Sends the queued work to the GPU.
    pub fn flush(&self) {
        // SAFETY: flushing a live context has no preconditions.
        unsafe { self.context.Flush() };
    }

    /// The frame number in the copied row, waiting for the GPU to copy it.
    pub fn read(&self) -> Result<Option<u32>, String> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: a staging texture with CPU read access.
        unsafe {
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(|e| text("map marker row", e))?;
        let luma = std::array::from_fn(|cell| {
            let x = marker::cell_centre(cell, self.width as usize);
            // SAFETY: `x` is inside the mapped row of `width` BGRA pixels.
            let pixel = unsafe { mapped.pData.cast::<[u8; 4]>().add(x) };
            // SAFETY: as above; four readable bytes.
            let [b, g, r, _] = unsafe { pixel.read_unaligned() };
            ((u32::from(r) * 54 + u32::from(g) * 183 + u32::from(b) * 19) >> 8) as u8
        });
        // SAFETY: mapped above.
        unsafe { self.context.Unmap(&self.staging, 0) };
        Ok(marker::decode(&luma))
    }
}

pub fn surface_texture(frame: &Direct3D11CaptureFrame) -> windows::core::Result<ID3D11Texture2D> {
    let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
    // SAFETY: a capture surface is a 2D texture.
    unsafe { access.GetInterface() }
}

impl Reader {
    /// Copies the marker row of `frame` and reads the frame number in it.
    fn read_marker(&self, frame: &Direct3D11CaptureFrame) -> Option<u32> {
        self.row.queue(frame).ok()?;
        self.row.read().ok().flatten()
    }

    fn take(&mut self, frame: &Direct3D11CaptureFrame) {
        let arrival = now_ticks();
        let stamp = frame.SystemRelativeTime().map_or(0, |t| t.Duration);
        let number = self.read_marker(frame);
        self.deliveries.push(Delivery {
            stamp,
            arrival,
            frame: number,
            dirty: dirty_area(frame),
        });
    }
}

fn dirty_area(frame: &Direct3D11CaptureFrame) -> Option<(u32, u64)> {
    let regions = frame.DirtyRegions().ok()?;
    let count = regions.Size().ok()?;
    let pixels = (0..count)
        .filter_map(|i| regions.GetAt(i).ok())
        .map(|r| u64::from(r.Width.unsigned_abs()) * u64::from(r.Height.unsigned_abs()))
        .sum();
    Some((count, pixels))
}

fn configure(session: &GraphicsCaptureSession, options: &Options) -> Result<(), String> {
    session
        .SetIsCursorCaptureEnabled(options.cursor)
        .map_err(|e| text("cursor capture", e))?;
    // Both only exist on recent Windows; the probe works without them.
    let _ = session.SetIsBorderRequired(false);
    let _ = session.SetDirtyRegionMode(GraphicsCaptureDirtyRegionMode::ReportOnly);
    if options.min_interval > 0 {
        let interval = TimeSpan {
            Duration: options.min_interval,
        };
        session
            .SetMinUpdateInterval(interval)
            .map_err(|e| text("minimum update interval", e))?;
    }
    Ok(())
}

/// Pixels of what `options` captures: the window, or its monitor.
pub fn picture_pixels(options: &Options) -> Result<u64, String> {
    let (hwnd, width, height) = find_window(&options.title)?;
    if !options.monitor {
        return Ok(u64::from(width) * u64::from(height));
    }
    let size = create_item(hwnd, true)?
        .Size()
        .map_err(|e| text("item size", e))?;
    Ok(u64::from(size.Width.unsigned_abs()) * u64::from(size.Height.unsigned_abs()))
}

/// Captures for `options.seconds` and returns every delivery, in order.
pub fn capture(options: &Options) -> Result<Vec<Delivery>, String> {
    // SAFETY: first WinRT use of this thread; a mode mismatch is harmless.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    let (hwnd, width, height) = find_window(&options.title)?;
    let item = create_item(hwnd, options.monitor)?;
    let (device, context, winrt) = create_device()?;
    let size = item.Size().map_err(|e| text("item size", e))?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        POOL_SIZE,
        size,
    )
    .map_err(|e| text("frame pool", e))?;
    let session = pool
        .CreateCaptureSession(&item)
        .map_err(|e| text("capture session", e))?;
    configure(&session, options)?;
    let reader = Arc::new(Mutex::new(Reader {
        row: MarkerRow::new(&device, &context, width, height)?,
        deliveries: Vec::with_capacity(1 << 16),
    }));
    let shared = Arc::clone(&reader);
    let (stall, next_stall) = (options.stall, Mutex::new(Instant::now() + STALL_EVERY));
    let handler =
        TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |pool, _| {
            let Some(pool) = pool.as_ref() else {
                return Ok(());
            };
            let Ok(mut reader) = shared.lock() else {
                return Ok(());
            };
            if !stall.is_zero()
                && let Ok(mut due) = next_stall.lock()
                && Instant::now() >= *due
            {
                std::thread::sleep(stall);
                *due = Instant::now() + STALL_EVERY;
            }
            while let Ok(frame) = pool.TryGetNextFrame() {
                reader.take(&frame);
                let _ = frame.Close();
            }
            Ok(())
        });
    pool.FrameArrived(&handler)
        .map_err(|e| text("FrameArrived", e))?;
    session
        .StartCapture()
        .map_err(|e| text("StartCapture", e))?;
    std::thread::sleep(Duration::from_secs(options.seconds));
    let _ = session.Close();
    let _ = pool.Close();
    let deliveries = reader
        .lock()
        .map_err(|_| "the frame handler failed".to_string())?
        .deliveries
        .clone();
    Ok(deliveries)
}
