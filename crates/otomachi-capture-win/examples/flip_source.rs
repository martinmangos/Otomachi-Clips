//! Perf tool (ADR-027): a topmost fullscreen D3D11 flip-discard window that
//! changes colour on every vblank (Present with sync interval 1). A reliable
//! source to verify capture at 60/120 fps.
//!
//! Run: `cargo run --release -p otomachi-capture-win --example flip_source -- [seconds] [clears] [irregular]`
//! (default 600 s and 100 extra full-screen clears per frame as GPU load; kill
//! the process to stop earlier).
//!
//! The default mode **strobes the whole screen**: do not use it near anyone with
//! photosensitivity. `irregular` is the calm mode: the screen stays an almost
//! constant dark grey and frames are presented every 1, 1 and 2 vblanks (about
//! 3/4 of the refresh rate), like a game that cannot hold the refresh rate.

#[cfg(windows)]
#[allow(unsafe_code)]
unsafe extern "system" fn wndproc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    // SAFETY: forwards the window procedure arguments unchanged.
    unsafe { windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn main() -> windows::core::Result<()> {
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
        ID3D11DeviceContext, ID3D11RenderTargetView, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
        DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory2,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetSystemMetrics, PM_REMOVE, PeekMessageW,
        RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, TranslateMessage, WNDCLASSEXW, WS_EX_TOPMOST,
        WS_POPUP, WS_VISIBLE,
    };
    use windows::core::w;

    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    let load: u32 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let irregular = std::env::args().nth(3).is_some_and(|s| s == "irregular");
    // SAFETY: plain Win32/D3D11 calls with valid, locally owned arguments.
    unsafe {
        let class = w!("OtomachiClipsFlipSource");
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            lpszClassName: class,
            ..Default::default()
        });
        let (width, height) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            class,
            w!("OtomachiClips flip source"),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            width,
            height,
            None,
            None,
            None,
            None,
        )?;
        let (mut device, mut ctx): (Option<ID3D11Device>, Option<ID3D11DeviceContext>) =
            (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
        let (device, ctx) = (device.unwrap(), ctx.unwrap());
        let factory: IDXGIFactory2 = CreateDXGIFactory1()?;
        let swap = factory.CreateSwapChainForHwnd(
            &device,
            hwnd,
            &DXGI_SWAP_CHAIN_DESC1 {
                Width: width as u32,
                Height: height as u32,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            },
            None,
            None,
        )?;

        let (start, mut n, mut msg) = (Instant::now(), 0u32, Default::default());
        let (mut tick, mut last_n) = (Instant::now(), 0u32);
        while start.elapsed() < Duration::from_secs(secs) {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // Flip model: buffer 0 is always the current back buffer.
            let back: ID3D11Texture2D = swap.GetBuffer(0)?;
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            device.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            n = n.wrapping_add(1);
            let c = |k: u32| f32::from(((n.wrapping_mul(k)) % 256) as u8) / 255.0;
            // Extra full-screen clears keep the GPU busy like a game would; an idle
            // GPU downclocks and slows encoding, which skews the measurement.
            for i in 0..load {
                let g = f32::from((i % 256) as u8) / 255.0;
                ctx.ClearRenderTargetView(rtv.as_ref().unwrap(), &[g, 0.0, g, 1.0]);
            }
            // Calm mode: two dark greys one step apart, so DWM sees a change
            // that the eye does not.
            let color = if irregular {
                let g = (20 + n % 2) as f32 / 255.0;
                [g, g, g, 1.0]
            } else {
                [c(37), c(91), c(151), 1.0]
            };
            ctx.ClearRenderTargetView(rtv.as_ref().unwrap(), &color);
            if tick.elapsed() >= Duration::from_secs(5) {
                println!("presents/s: {}", (n - last_n) / 5);
                (tick, last_n) = (Instant::now(), n);
            }
            let vblanks = if irregular && n % 3 == 0 { 2 } else { 1 };
            swap.Present(vblanks, windows::Win32::Graphics::Dxgi::DXGI_PRESENT(0))
                .ok()?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
