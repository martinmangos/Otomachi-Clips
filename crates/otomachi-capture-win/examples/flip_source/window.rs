//! The fullscreen window and its swap chain.
#![allow(unsafe_code, reason = "a Win32 window and a D3D11 swap chain")]

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory2, IDXGISwapChain1,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetSystemMetrics, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, TranslateMessage, WNDCLASSEXW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows::core::{Error, w};

/// What to show.
pub struct Options {
    pub seconds: u64,
    /// Full-screen clears per frame on top of the visible one: they keep the
    /// GPU busy like a game would (an idle GPU downclocks and slows encoding,
    /// which skews measurements).
    pub extra_clears: u32,
    pub irregular: bool,
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: forwards the window procedure arguments unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_window(width: i32, height: i32) -> windows::core::Result<HWND> {
    let class = w!("OtomachiClipsFlipSource");
    let description = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        lpszClassName: class,
        ..Default::default()
    };
    // SAFETY: a fully initialised class description.
    unsafe { RegisterClassExW(&description) };
    // SAFETY: the class was just registered; no parent, menu or parameter.
    unsafe {
        CreateWindowExW(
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
        )
    }
}

fn create_device() -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    // SAFETY: out-pointers reference live locals.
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
    }?;
    device.zip(context).ok_or_else(Error::empty)
}

fn create_swap_chain(
    device: &ID3D11Device,
    hwnd: HWND,
    width: i32,
    height: i32,
) -> windows::core::Result<IDXGISwapChain1> {
    let description = DXGI_SWAP_CHAIN_DESC1 {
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
    };
    // SAFETY: creating a factory has no preconditions.
    let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory1() }?;
    // SAFETY: valid device, window and description.
    unsafe { factory.CreateSwapChainForHwnd(device, hwnd, &description, None, None) }
}

fn pump_messages() {
    let mut msg = MSG::default();
    // SAFETY: valid out-pointer; this thread's messages.
    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
        // SAFETY: a message just received.
        let _ = unsafe { TranslateMessage(&msg) };
        // SAFETY: as above.
        unsafe { DispatchMessageW(&msg) };
    }
}

/// The colour of frame `n`. Calm mode uses two dark greys one step apart, so
/// DWM sees a change that the eye does not.
fn color(n: u32, irregular: bool) -> [f32; 4] {
    if irregular {
        let grey = (20 + n % 2) as f32 / 255.0;
        return [grey, grey, grey, 1.0];
    }
    let channel = |k: u32| f32::from(((n.wrapping_mul(k)) % 256) as u8) / 255.0;
    [channel(37), channel(91), channel(151), 1.0]
}

pub struct FlipWindow {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap: IDXGISwapChain1,
}

impl FlipWindow {
    pub fn open() -> windows::core::Result<Self> {
        // SAFETY: plain metric queries.
        let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        // SAFETY: as above.
        let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let hwnd = create_window(width, height)?;
        let (device, context) = create_device()?;
        let swap = create_swap_chain(&device, hwnd, width, height)?;
        Ok(Self {
            device,
            context,
            swap,
        })
    }

    pub fn run(&self, options: &Options) -> windows::core::Result<()> {
        let start = Instant::now();
        let (mut n, mut tick, mut last_n) = (0u32, Instant::now(), 0u32);
        while start.elapsed() < Duration::from_secs(options.seconds) {
            pump_messages();
            n = n.wrapping_add(1);
            self.draw(n, options)?;
            if tick.elapsed() >= Duration::from_secs(5) {
                println!("presents/s: {}", (n - last_n) / 5);
                (tick, last_n) = (Instant::now(), n);
            }
        }
        Ok(())
    }

    fn draw(&self, n: u32, options: &Options) -> windows::core::Result<()> {
        // Flip model: buffer 0 is always the current back buffer.
        // SAFETY: the swap chain has a buffer 0 of this type.
        let back: ID3D11Texture2D = unsafe { self.swap.GetBuffer(0) }?;
        let mut view: Option<ID3D11RenderTargetView> = None;
        // SAFETY: a render target of this device.
        unsafe {
            self.device
                .CreateRenderTargetView(&back, None, Some(&mut view))
        }?;
        let view = view.ok_or_else(Error::empty)?;
        for i in 0..options.extra_clears {
            let g = f32::from((i % 256) as u8) / 255.0;
            self.clear(&view, &[g, 0.0, g, 1.0]);
        }
        self.clear(&view, &color(n, options.irregular));
        let vblanks = if options.irregular && n % 3 == 0 {
            2
        } else {
            1
        };
        // SAFETY: presenting a valid swap chain.
        unsafe { self.swap.Present(vblanks, DXGI_PRESENT(0)) }.ok()
    }

    fn clear(&self, view: &ID3D11RenderTargetView, rgba: &[f32; 4]) {
        // SAFETY: a valid view of this context's device.
        unsafe { self.context.ClearRenderTargetView(view, rgba) };
    }
}
