//! Opening a Windows Graphics Capture session on a D3D11 device.

use super::*;

impl WgcCapture {
    pub(super) fn create_item(
        &self,
    ) -> Result<(GraphicsCaptureItem, Option<isize>), OtomachiError> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| cap_err("capture item factory", e))?;
        match &self.source {
            CaptureSource::Monitor { id, .. } => {
                let handles = monitor_handles();
                let h = handles
                    .get(*id as usize)
                    .ok_or_else(|| OtomachiError::Device(format!("monitor {id} not found")))?;
                // SAFETY: valid HMONITOR obtained from EnumDisplayMonitors.
                unsafe { interop.CreateForMonitor::<GraphicsCaptureItem>(HMONITOR(*h as *mut _)) }
                    .map(|item| (item, None))
                    .map_err(|e| cap_err("CreateForMonitor", e))
            }
            CaptureSource::Window { name } => {
                let w = find_window(name)?;
                // SAFETY: HWND comes from EnumWindows; the call validates it.
                unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(HWND(w.hwnd as *mut _)) }
                    .map(|item| (item, Some(w.hwnd)))
                    .map_err(|e| cap_err("CreateForWindow", e))
            }
            CaptureSource::Application { pid } => {
                let w = main_window_of_pid(*pid)?;
                debug!("application pid {pid}: capturing window {:?}", w.title);
                // SAFETY: the HWND comes from EnumWindows and was visible/non-minimized
                // when selected; CreateForWindow validates it again.
                unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(HWND(w.hwnd as *mut _)) }
                    .map(|item| (item, Some(w.hwnd)))
                    .map_err(|e| cap_err("CreateForWindow (application)", e))
            }
        }
    }

    pub(super) fn create_session(&self) -> Result<Session, OtomachiError> {
        if !Self::is_supported() {
            return Err(OtomachiError::Unsupported(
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

        let (item, hwnd) = self.create_item()?;

        let (d3d_device, context) = create_device(self.chosen_adapter()?.as_ref())?;
        crate::priority::raise(&d3d_device);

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
            FRAME_POOL_SIZE,
            pool_size,
        )
        .map_err(|e| cap_err("CreateFreeThreaded", e))?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|e| cap_err("CreateCaptureSession", e))?;
        self.configure_session(&session);
        let closed = watch_closed(&item);
        session
            .StartCapture()
            .map_err(|e| cap_err("StartCapture", e))?;
        debug!(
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
            gpu_slot: None,
            gpu_prev: None,
            closed,
            hwnd,
            small_change: None,
        })
    }

    /// Optional session features; capture works without each of them.
    fn configure_session(&self, session: &GraphicsCaptureSession) {
        if let Err(e) = session.SetIsCursorCaptureEnabled(true) {
            warn!("could not enable cursor capture: {e}");
        }
        // Win11 / 20348+: remove the yellow capture border. Errors on older
        // Windows are ignored.
        let borderless =
            GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
                .and_then(|op| op.get())
                .and_then(|_| session.SetIsBorderRequired(false));
        if let Err(e) = borderless {
            debug!("could not disable capture border: {e}");
        }
        set_update_interval(session, self.delivery.interval());
        // Windows 11 24H2+: each delivery says which areas changed. Older
        // Windows cannot, and every delivery counts as a new picture.
        if let Err(e) = session.SetDirtyRegionMode(GraphicsCaptureDirtyRegionMode::ReportOnly) {
            debug!("changed areas are not reported: {e}");
        }
    }
}

/// Win11 22H2+: how far apart Windows delivers frames, in 100 ns ticks.
/// Without it, it may deliver only ~60 a second (ADR-027).
pub(crate) fn set_update_interval(session: &GraphicsCaptureSession, ticks: i64) {
    if let Err(e) = session.SetMinUpdateInterval(TimeSpan { Duration: ticks }) {
        debug!("could not set the minimum update interval: {e}");
    }
}

/// A flag set when the captured window or monitor goes away.
fn watch_closed(item: &GraphicsCaptureItem) -> Arc<AtomicBool> {
    let closed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&closed);
    let handler = TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    });
    if let Err(e) = item.Closed(&handler) {
        warn!("could not watch the capture item for closing: {e}");
    }
    closed
}

/// The capture's D3D11 device on `adapter` (the default one when `None`),
/// multithread protected because the hardware MFT uses it from its own threads.
fn create_device(
    adapter: Option<&IDXGIAdapter>,
) -> Result<(ID3D11Device, ID3D11DeviceContext), OtomachiError> {
    // Video support lets the encoder run the video processor on this device;
    // old drivers without it still capture.
    let (device, context) = create_with(
        adapter,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    )
    .or_else(|_| create_with(adapter, D3D11_CREATE_DEVICE_BGRA_SUPPORT))
    .map_err(|e| OtomachiError::Device(format!("D3D11CreateDevice: {e}")))?;
    let device = device.ok_or_else(|| OtomachiError::Device("no D3D11 device".into()))?;
    let context = context.ok_or_else(|| OtomachiError::Device("no D3D11 context".into()))?;
    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
        // SAFETY: plain flag set on a valid device.
        let _ = unsafe { mt.SetMultithreadProtected(true) };
    }
    Ok((device, context))
}

type DeviceAndContext = (Option<ID3D11Device>, Option<ID3D11DeviceContext>);

fn create_with(
    adapter: Option<&IDXGIAdapter>,
    flags: D3D11_CREATE_DEVICE_FLAG,
) -> windows::core::Result<DeviceAndContext> {
    // An explicit adapter requires the "unknown" driver type.
    let driver = if adapter.is_some() {
        D3D_DRIVER_TYPE_UNKNOWN
    } else {
        D3D_DRIVER_TYPE_HARDWARE
    };
    let mut device = None;
    let mut context = None;
    // SAFETY: out-pointers reference live locals.
    unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
            HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }?;
    Ok((device, context))
}
