//! Does Windows wait for queued GPU work before it reuses a captured frame
//! (ADR-046)? A read of a frame is queued behind a GPU fence, so it cannot run
//! yet; the frame is given back to Windows, the capture goes on, and only then
//! is the fence opened. The workload frame number the read finds says whether
//! it saw the picture that was handed over or a later one.

use std::time::{Duration, Instant};

use otomachi_encoder_win::Readback;
use otomachi_gpu_workload::marker;
use windows::Foundation::TimeSpan;
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_FENCE_FLAG_SHARED, ID3D11Device, ID3D11Device5, ID3D11DeviceContext,
    ID3D11DeviceContext4, ID3D11Fence,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::{Interface, PCWSTR};

use crate::probe::{self, MarkerRow, text};

/// How the held-back work reads the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// A copy of the marker row.
    Copy,
    /// The same copy, left in the driver's command buffer: not yet sent to
    /// the GPU when the frame goes back.
    Unsent,
    /// The app's own conversion to NV12 with the video processor.
    Convert,
}

/// A read queued on the GPU and finished later.
enum Late {
    Copy {
        row: MarkerRow,
        send: bool,
    },
    Convert {
        readback: Box<Readback>,
        width: u32,
        height: u32,
    },
}

impl Late {
    fn new(
        via: Via,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        (width, height): (u32, u32),
    ) -> Result<Self, String> {
        Ok(match via {
            Via::Copy | Via::Unsent => Self::Copy {
                row: MarkerRow::new(device, context, width, height)?,
                send: via == Via::Copy,
            },
            Via::Convert => {
                let (width, height) = (width & !1, height & !1);
                let readback = Readback::new(device, width, height).map_err(|e| e.to_string())?;
                Self::Convert {
                    readback: Box::new(readback),
                    width,
                    height,
                }
            }
        })
    }

    /// Queues the read of `frame` and sends it to the GPU.
    fn queue(&mut self, frame: &Direct3D11CaptureFrame) -> Result<(), String> {
        match self {
            Self::Copy { row, send } => {
                row.queue(frame)?;
                if *send {
                    row.flush();
                }
                Ok(())
            }
            Self::Convert {
                readback,
                width,
                height,
            } => {
                let texture =
                    probe::surface_texture(frame).map_err(|e| text("frame surface", e))?;
                readback
                    .push(&texture, (*width, *height), 0, Duration::ZERO)
                    .map_err(|e| e.to_string())
            }
        }
    }

    /// The frame number the read found.
    fn finish(&mut self) -> Result<Option<u32>, String> {
        match self {
            Self::Copy { row, .. } => row.read(),
            Self::Convert {
                readback,
                width,
                height,
            } => {
                let (width, height) = (*width as usize, *height as usize);
                let Some(frame) = readback.pop(0).map_err(|e| e.to_string())? else {
                    return Ok(None);
                };
                // The luma plane, through the middle of the marker strip.
                let row = (height as f64 * marker::HEIGHT_FRACTION / 2.0) as usize;
                let luma = std::array::from_fn(|cell| {
                    frame.nv12[row * width + marker::cell_centre(cell, width)]
                });
                Ok(marker::decode(&luma))
            }
        }
    }
}

/// The engine's pool depth.
pub const ENGINE_POOL_SIZE: i32 = 6;
/// How long the capture goes on while the read is held back.
const HELD_BACK: Duration = Duration::from_millis(150);
/// How long deliveries are still watched once it can run.
const AFTER: Duration = Duration::from_millis(100);

/// What one held-back read found.
#[derive(Debug, Clone, Copy)]
pub struct Reading {
    /// The frame number when Windows handed the frame over.
    pub handed_over: u32,
    /// The one the held-back read found.
    pub read: u32,
    pub deliveries: Deliveries,
}

/// A gate in a GPU queue: work queued after [`Gate::close`] waits until a
/// second device signals the fence.
struct Gate {
    waiting: ID3D11DeviceContext4,
    waiting_fence: ID3D11Fence,
    opening: ID3D11DeviceContext4,
    opening_fence: ID3D11Fence,
    value: u64,
}

impl Gate {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        other: (&ID3D11Device, &ID3D11DeviceContext),
    ) -> Result<Self, String> {
        let fenced: ID3D11Device5 = device.cast().map_err(|e| text("ID3D11Device5", e))?;
        let mut fence: Option<ID3D11Fence> = None;
        // SAFETY: valid out-pointer.
        unsafe { fenced.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence) }
            .map_err(|e| text("CreateFence", e))?;
        let waiting_fence = fence.ok_or("no fence")?;
        // SAFETY: no security attributes and no name.
        let handle =
            unsafe { waiting_fence.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null()) }
                .map_err(|e| text("CreateSharedHandle", e))?;
        let second: ID3D11Device5 = other.0.cast().map_err(|e| text("ID3D11Device5", e))?;
        let mut shared: Option<ID3D11Fence> = None;
        // SAFETY: a fence handle just created, and a valid out-pointer.
        let opened = unsafe { second.OpenSharedFence(handle, &mut shared) };
        // SAFETY: the handle is ours and no longer needed once opened.
        let _ = unsafe { CloseHandle(handle) };
        opened.map_err(|e| text("OpenSharedFence", e))?;
        Ok(Self {
            waiting: context.cast().map_err(|e| text("context4", e))?,
            waiting_fence,
            opening: other.1.cast().map_err(|e| text("context4", e))?,
            opening_fence: shared.ok_or("no shared fence")?,
            value: 0,
        })
    }

    /// Holds back the work queued from now on.
    fn close(&mut self) -> Result<(), String> {
        self.value += 1;
        // SAFETY: a live fence of this context's device.
        unsafe { self.waiting.Wait(&self.waiting_fence, self.value) }
            .map_err(|e| text("fence wait", e))
    }

    /// Lets it run.
    fn open(&self) -> Result<(), String> {
        // SAFETY: a live fence of this context's device.
        unsafe { self.opening.Signal(&self.opening_fence, self.value) }
            .map_err(|e| text("fence signal", e))?;
        // SAFETY: flushing a live context has no preconditions.
        unsafe { self.opening.Flush() };
        Ok(())
    }
}

/// The next frame Windows delivers, polled as the engine does.
fn next(pool: &Direct3D11CaptureFramePool) -> Result<Direct3D11CaptureFrame, String> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Ok(frame) = pool.TryGetNextFrame() {
            return Ok(frame);
        }
        if Instant::now() >= deadline {
            return Err("Windows delivered no frame for 2 s (is the window drawing?)".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What Windows delivered around one held-back read.
#[derive(Debug, Clone, Copy, Default)]
pub struct Deliveries {
    /// While the read was held back, and when the last of those came, in ms.
    pub held: u32,
    pub last_held_ms: u128,
    /// Whether the buffer being read came back while it was held back.
    pub reused_while_held: bool,
    /// Deliveries stamped older than one already delivered.
    pub out_of_order: u32,
    /// Whether the buffer being read was one of those.
    pub reused_out_of_order: bool,
    /// The newest `SystemRelativeTime` seen.
    newest: i64,
}

impl Deliveries {
    /// Takes and gives back every delivery for `window`, without touching
    /// their pictures. `watched` is the buffer being read.
    fn drain(
        &mut self,
        pool: &Direct3D11CaptureFramePool,
        watched: usize,
        window: Duration,
        held_back: bool,
    ) {
        let started = Instant::now();
        while started.elapsed() < window {
            let Ok(frame) = pool.TryGetNextFrame() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            let stamp = frame.SystemRelativeTime().map_or(0, |t| t.Duration);
            let is_watched = buffer_of(&frame) == watched;
            let older = stamp < self.newest;
            self.newest = self.newest.max(stamp);
            self.out_of_order += u32::from(older);
            self.reused_out_of_order |= older && is_watched;
            if held_back {
                self.held += 1;
                self.last_held_ms = started.elapsed().as_millis();
                self.reused_while_held |= is_watched;
            }
            let _ = frame.Close();
        }
    }
}

/// The identity of the pool buffer behind `frame`; 0 when it cannot be told.
fn buffer_of(frame: &Direct3D11CaptureFrame) -> usize {
    probe::surface_texture(frame).map_or(0, |t| t.as_raw() as usize)
}

struct Session {
    pool: Direct3D11CaptureFramePool,
    reference: MarkerRow,
    late: Late,
    gate: Gate,
}

impl Session {
    /// One reading. With `give_back` the frame returns to Windows before the
    /// held-back read runs; without it, after.
    fn reading(&mut self, give_back: bool) -> Result<Option<Reading>, String> {
        // The newest delivery, so older queued ones do not skew the count.
        while let Ok(old) = self.pool.TryGetNextFrame() {
            let _ = old.Close();
        }
        let frame = next(&self.pool)?;
        self.reference.queue(&frame)?;
        let Some(handed_over) = self.reference.read()? else {
            let _ = frame.Close();
            return Ok(None);
        };
        let watched = buffer_of(&frame);
        self.gate.close()?;
        let queued = self.late.queue(&frame);
        let mut held = Some(frame);
        if give_back && let Some(frame) = held.take() {
            let _ = frame.Close();
        }
        let mut deliveries = Deliveries::default();
        deliveries.drain(&self.pool, watched, HELD_BACK, true);
        // Always opened, whatever failed: nothing may stay waiting on it.
        self.gate.open()?;
        queued?;
        // A delivery that waited for the read comes now.
        deliveries.drain(&self.pool, watched, AFTER, false);
        let read = self.late.finish()?;
        if let Some(frame) = held {
            let _ = frame.Close();
        }
        Ok(read.map(|read| Reading {
            handed_over,
            read,
            deliveries,
        }))
    }
}

/// `trials` readings of the window `title`, with `pool_size` buffers, alternating between giving the
/// frame back early (`true`) and holding it until the read ran (`false`).
///
/// # Errors
/// When the window cannot be captured or the GPU has no fences.
pub fn run(
    title: &str,
    trials: u32,
    pool_size: i32,
    via: Via,
) -> Result<Vec<(bool, Reading)>, String> {
    // SAFETY: first WinRT use of this thread; a mode mismatch is harmless.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    let (hwnd, width, height) = probe::find_window(title)?;
    let item = probe::create_item(hwnd, false)?;
    // Configured as the engine's capture device, video processor included.
    let device = otomachi_encoder_win::video_device(None).map_err(|e| e.to_string())?;
    // SAFETY: plain query of the immediate context of a live device.
    let context = unsafe { device.GetImmediateContext() }.map_err(|e| text("context", e))?;
    let winrt = probe::winrt_device(&device)?;
    let (other, other_context, _) = probe::create_device()?;
    let size = item.Size().map_err(|e| text("item size", e))?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        pool_size,
        size,
    )
    .map_err(|e| text("frame pool", e))?;
    let capture = pool
        .CreateCaptureSession(&item)
        .map_err(|e| text("capture session", e))?;
    let _ = capture.SetIsBorderRequired(false);
    // Every composition, so buffers come round as soon as they can.
    capture
        .SetMinUpdateInterval(TimeSpan { Duration: 10_000 })
        .map_err(|e| text("minimum update interval", e))?;
    let mut session = Session {
        gate: Gate::new(&device, &context, (&other, &other_context))?,
        reference: MarkerRow::new(&device, &context, width, height)?,
        late: Late::new(via, &device, &context, (width, height))?,
        pool,
    };
    capture
        .StartCapture()
        .map_err(|e| text("StartCapture", e))?;
    let mut readings = Vec::new();
    for trial in 0..trials {
        let give_back = trial % 2 == 0;
        if let Some(reading) = session.reading(give_back)? {
            readings.push((give_back, reading));
        }
    }
    let _ = capture.Close();
    let _ = session.pool.Close();
    Ok(readings)
}
