//! Synthetic heavy-game load (perf tool, ADR-027): a topmost borderless D3D11
//! flip-discard fullscreen triangle with a runtime-compiled pixel shader that
//! raymarches fractal noise. Unlike `flip_source`, it keeps the GPU busy with
//! fine detail that moves every frame, so the encoder sees game-like content.
//!
//! Run: `cargo run --release -p otomachi-capture-win --example game_load --
//!      --load 256 --seconds 120 [--fps-cap 144] [--vram 8192] [--calibrate]`
//! Present is uncapped by default (`Present(0, 0)`); `--fps-cap` can limit it,
//! at most to 240 fps (Fortnite's ceiling). `--calibrate` finds the load that drops the generator below 150 presents/s
//! and prints `CALIBRATED_LOAD=<n>`. Escape closes the window early.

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
const SHADER: &str = r#"
cbuffer Params : register(b0) {
    float2 g_res;
    float g_time;
    int g_load;
    int g_frame;
    int3 g_pad;
};

float hash(float2 p) {
    p = frac(p * float2(0.1031, 0.1030));
    p += dot(p, p.yx + 33.33);
    return frac(p.x * p.y);
}

float noise(float2 p) {
    float2 i = floor(p);
    float2 f = frac(p);
    f = f * f * (3.0 - 2.0 * f);
    return lerp(lerp(hash(i), hash(i + float2(1, 0)), f.x),
                lerp(hash(i + float2(0, 1)), hash(i + float2(1, 1)), f.x), f.y);
}

float2 turn(float2 p, float a) {
    float c = cos(a), s = sin(a);
    return float2(c * p.x - s * p.y, s * p.x + c * p.y);
}

float4 main(float4 pos : SV_Position) : SV_Target {
    float2 uv = (pos.xy - 0.5 * g_res) / g_res.y;
    // Moving camera: translation plus rotation of the noise domain every frame.
    float2 p = turn(uv * 4.5, g_time * 0.13) + float2(g_time * 0.31, sin(g_time * 0.27));
    float acc = 0.0;
    float amp = 0.5;
    int steps = min(g_load, 4096);
    [loop] for (int i = 0; i < steps; ++i) {
        p = turn(p, 0.21 + 0.003 * (i & 7)) * 1.031 + float2(0.17, -0.11);
        acc += amp * noise(p * (1.0 + 0.37 * (i & 7)));
        amp *= 0.997;
    }
    float v = frac(acc * 0.11 + g_time * 0.17);
    float3 col = float3(v, frac(v * 3.17 + 0.29), frac(v * 7.71 + 0.61));
    // Fine detail everywhere, not just a flat clear colour.
    col *= 0.55 + 0.45 * noise(pos.xy * 0.37 + g_time * 5.0);
    col += 0.12 * noise(pos.xy * 1.7 - g_time * 9.0);

    // HUD-like corner: a changing decimal frame counter and a moving colour bar.
    float2 hud = pos.xy - float2(26.0, 22.0);
    if (hud.x > 0.0 && hud.x < 420.0 && hud.y > 0.0 && hud.y < 130.0) {
        col = lerp(col, float3(0.02, 0.03, 0.06), 0.78);
        int masks[10] = {0x3F, 0x06, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 0x07, 0x7F, 0x6F};
        int shown = g_frame;
        for (int d = 0; d < 5; ++d) {
            float2 q = float2(hud.x - 8.0 - d * 54.0, hud.y - 8.0) / float2(40.0, 72.0);
            if (q.x >= 0.0 && q.x <= 1.0 && q.y >= 0.0 && q.y <= 1.0) {
                int m = masks[shown % 10];
                shown /= 10;
                float lit = 0.0;
                lit += (m & 1) != 0 ? step(abs(q.y - 0.06), 0.06) * step(0.14, q.x) * step(q.x, 0.86) : 0.0;
                lit += (m & 2) != 0 ? step(abs(q.x - 0.86), 0.06) * step(0.10, q.y) * step(q.y, 0.47) : 0.0;
                lit += (m & 4) != 0 ? step(abs(q.x - 0.86), 0.06) * step(0.53, q.y) * step(q.y, 0.90) : 0.0;
                lit += (m & 8) != 0 ? step(abs(q.y - 0.94), 0.06) * step(0.14, q.x) * step(q.x, 0.86) : 0.0;
                lit += (m & 16) != 0 ? step(abs(q.x - 0.14), 0.06) * step(0.53, q.y) * step(q.y, 0.90) : 0.0;
                lit += (m & 32) != 0 ? step(abs(q.x - 0.14), 0.06) * step(0.10, q.y) * step(q.y, 0.47) : 0.0;
                lit += (m & 64) != 0 ? step(abs(q.y - 0.50), 0.06) * step(0.14, q.x) * step(q.x, 0.86) : 0.0;
                col = lerp(col, float3(0.3, 1.0, 0.6), saturate(lit));
            }
        }
        float bar = hud.x / 420.0;
        if (hud.y > 92.0 && hud.y < 106.0) {
            col = bar < frac(g_time * 0.35) ? float3(1.0, 0.75, 0.2) : float3(0.08, 0.08, 0.1);
        }
    }
    return float4(saturate(col), 1.0);
}
"#;

#[cfg(windows)]
const VERTEX_SHADER: &str = r#"
float4 main(uint id : SV_VertexID) : SV_Position {
    float2 p = float2(float((id << 1) & 2), float(id & 2));
    return float4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

#[cfg(windows)]
#[repr(C)]
struct Params {
    res: [f32; 2],
    time: f32,
    load: u32,
    frame: u32,
    pad: [u32; 3],
}

#[cfg(windows)]
struct Options {
    seconds: u64,
    load: u32,
    fps_cap: u32,
    vram_mb: u32,
    calibrate: bool,
}

#[cfg(windows)]
fn parse_args() -> Options {
    let mut options = Options {
        seconds: 120,
        load: 64,
        fps_cap: 0,
        vram_mb: 8192,
        calibrate: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--calibrate" => options.calibrate = true,
            "--seconds" | "--load" | "--fps-cap" | "--vram" => {
                if let Some(value) = args.next().and_then(|v| v.parse::<u64>().ok()) {
                    match arg.as_str() {
                        "--seconds" => options.seconds = value.max(1),
                        "--load" => options.load = (value.min(4096) as u32).max(1),
                        "--vram" => options.vram_mb = (value.min(4096) as u32).max(64),
                        _ => options.fps_cap = value.min(240) as u32,
                    }
                }
            }
            _ => {}
        }
    }
    options
}

#[cfg(windows)]
#[allow(unsafe_code)]
unsafe fn compile(
    src: &str,
    entry: windows::core::PCSTR,
    target: windows::core::PCSTR,
) -> windows::core::Result<Vec<u8>> {
    use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::core::s;

    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: all pointers come from live locals and D3DCompile keeps no borrows.
    let result = unsafe {
        D3DCompile(
            src.as_ptr().cast(),
            src.len(),
            s!("game_load"),
            None,
            None::<&windows::Win32::Graphics::Direct3D::ID3DInclude>,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(error) = result {
        if let Some(errors) = errors {
            let ptr = unsafe { errors.GetBufferPointer() }.cast::<u8>();
            let len = unsafe { errors.GetBufferSize() };
            let text = unsafe { std::slice::from_raw_parts(ptr, len) };
            eprintln!("shader: {}", String::from_utf8_lossy(text));
        }
        return Err(error);
    }
    let code = code
        .ok_or_else(|| windows::core::Error::from(windows::core::HRESULT(0x80004005u32 as i32)))?;
    let ptr = unsafe { code.GetBufferPointer() }.cast::<u8>();
    let len = unsafe { code.GetBufferSize() };
    // SAFETY: D3DCompile's blob is valid for `len` bytes.
    Ok(unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec())
}

/// Presents `options.seconds` frames and returns the average presents/s.
#[cfg(windows)]
#[allow(unsafe_code, clippy::too_many_arguments)]
unsafe fn run(
    options: &Options,
    load: u32,
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    ctx: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    swap: &windows::Win32::Graphics::Dxgi::IDXGISwapChain1,
    cbuf: &windows::Win32::Graphics::Direct3D11::ID3D11Buffer,
    vs: &windows::Win32::Graphics::Direct3D11::ID3D11VertexShader,
    ps: &windows::Win32::Graphics::Direct3D11::ID3D11PixelShader,
    rs: &windows::Win32::Graphics::Direct3D11::ID3D11RasterizerState,
    vram: &[windows::Win32::Graphics::Direct3D11::ID3D11RenderTargetView],
    width: f32,
    height: f32,
) -> windows::core::Result<f64> {
    use std::time::{Duration, Instant};
    use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_VIEWPORT, ID3D11DepthStencilView, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::DXGI_PRESENT;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PM_REMOVE, PeekMessageW, TranslateMessage, WM_KEYDOWN,
    };

    let buffers = [Some(cbuf.clone())];
    let viewport = D3D11_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: width,
        Height: height,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    };

    // SAFETY: all D3D11 objects are alive and no two threads touch the context.
    unsafe {
        ctx.IASetInputLayout(None::<&windows::Win32::Graphics::Direct3D11::ID3D11InputLayout>);
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.VSSetShader(vs, None);
        ctx.PSSetShader(ps, None);
        ctx.VSSetConstantBuffers(0, Some(&buffers));
        ctx.PSSetConstantBuffers(0, Some(&buffers));
        ctx.RSSetViewports(Some(&[viewport]));
        ctx.RSSetState(rs);
    }

    let interval = if options.fps_cap > 0 {
        Some(Duration::from_secs_f64(1.0 / f64::from(options.fps_cap)))
    } else {
        None
    };
    let start = Instant::now();
    let limit = Duration::from_secs(options.seconds);
    let (mut n, mut tick, mut last_n) = (0u64, Instant::now(), 0u64);
    let mut msg = Default::default();
    while start.elapsed() < limit {
        // SAFETY: standard Win32 message pump arguments.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_KEYDOWN && msg.wParam.0 as u32 == 0x1B {
                // VK_ESCAPE
                return Ok(f64::from((n - last_n) as u32) / tick.elapsed().as_secs_f64().max(1e-9));
            }
            // SAFETY: the message comes from PeekMessageW.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // Flip-discard invalidates the back buffer on Present: get it every frame.
        // SAFETY: the swapchain is alive and this thread owns the immediate context.
        let back: ID3D11Texture2D = unsafe { swap.GetBuffer(0) }?;
        let mut rtv = None;
        unsafe { device.CreateRenderTargetView(&back, None, Some(&mut rtv)) }?;
        let targets = [Some(rtv.unwrap())];
        unsafe { ctx.OMSetRenderTargets(Some(&targets), None::<&ID3D11DepthStencilView>) };
        // Rotate a few writes through the resident VRAM tiles (GPU memory traffic).
        if !vram.is_empty() {
            let v = (n as f32 * 0.017).sin().abs();
            for j in 0..4 {
                let tile = &vram[(n as usize + j) % vram.len()];
                unsafe { ctx.ClearRenderTargetView(tile, &[v, 1.0 - v, 0.5, 1.0]) };
            }
        }

        let frame_start = Instant::now();
        let params = Params {
            res: [width, height],
            time: start.elapsed().as_secs_f32(),
            load,
            frame: n as u32,
            pad: [0, 0, 0],
        };
        // SAFETY: `params` lives until UpdateSubresource has copied it.
        unsafe {
            ctx.UpdateSubresource(
                cbuf,
                0,
                None,
                &params as *const Params as *const core::ffi::c_void,
                0,
                0,
            );
            ctx.Draw(3, 0);
        }

        if let Some(interval) = interval {
            let deadline = frame_start + interval;
            if let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                if remaining > Duration::from_millis(1) {
                    std::thread::sleep(remaining - Duration::from_millis(1));
                }
                while Instant::now() < deadline {
                    std::hint::spin_loop();
                }
            }
        }

        // SAFETY: the swapchain and its back buffer are alive.
        unsafe { swap.Present(0, DXGI_PRESENT(0)) }.ok()?;
        n += 1;
        if tick.elapsed() >= Duration::from_secs(5) {
            let fps = f64::from((n - last_n) as u32) / tick.elapsed().as_secs_f64();
            println!("presents/s: {fps:.1}");
            (tick, last_n) = (Instant::now(), n);
        }
    }
    Ok(f64::from((n - last_n) as u32) / tick.elapsed().as_secs_f64().max(1e-9))
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn main() -> windows::core::Result<()> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BUFFER_DESC,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_RASTERIZER_DESC,
        D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice,
        ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
        DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory2,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, GetSystemMetrics, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, WNDCLASSEXW,
        WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::{s, w};

    let mut options = parse_args();
    // SAFETY: plain Win32/D3D11 calls with locally owned, valid arguments.
    unsafe {
        let class = w!("OtomachiClipsGameLoad");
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
            w!("OtomachiClips game load"),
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

        let vs_code = compile(VERTEX_SHADER, s!("main"), s!("vs_5_0"))?;
        let ps_code = compile(SHADER, s!("main"), s!("ps_5_0"))?;
        let (mut vs, mut ps) = (None, None);
        device.CreateVertexShader(&vs_code, None, Some(&mut vs))?;
        device.CreatePixelShader(&ps_code, None, Some(&mut ps))?;
        let (vs, ps) = (vs.unwrap(), ps.unwrap());

        let desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<Params>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: Default::default(),
            MiscFlags: Default::default(),
            StructureByteStride: 0,
        };
        let mut cbuf = None;
        device.CreateBuffer(&desc, None, Some(&mut cbuf))?;
        let cbuf: ID3D11Buffer = cbuf.unwrap();

        let mut rs = None;
        device.CreateRasterizerState(
            &D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            Some(&mut rs),
        )?;
        let rs = rs.unwrap();

        // Keep a real block of VRAM resident and write to it every frame: a game
        // uses both the 3D engine and dedicated video memory. 4096x4096 BGRA8 = 64 MiB.
        const VRAM_TILE_MB: u32 = 64;
        let mut vram = Vec::new();
        for _ in 0..(options.vram_mb / VRAM_TILE_MB) {
            let mut texture = None;
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: 4096,
                    Height: 4096,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                },
                None,
                Some(&mut texture),
            )?;
            let texture: ID3D11Texture2D = texture.unwrap();
            let mut view = None;
            device.CreateRenderTargetView(&texture, None, Some(&mut view))?;
            vram.push(view.unwrap()); // the view keeps the texture alive
        }

        if options.calibrate {
            // Find the highest load whose uncapped present rate stays above the
            // target: the game must be faster than the fps being recorded.
            const TARGET_FPS: f64 = 155.0;
            let mut load = options.load.clamp(1, 8);
            let mut chosen = load;
            options.fps_cap = 0;
            options.seconds = 2;
            loop {
                let fps = run(
                    &options,
                    load,
                    &device,
                    &ctx,
                    &swap,
                    &cbuf,
                    &vs,
                    &ps,
                    &rs,
                    &vram,
                    width as f32,
                    height as f32,
                )?;
                println!("calibrate load={load} presents/s={fps:.1}");
                if fps < TARGET_FPS {
                    break;
                }
                chosen = load;
                if load >= 4096 {
                    break;
                }
                load = load.saturating_mul(2);
            }
            // Refine between the last passing load and the first failing one.
            let mut low = chosen;
            let mut high = load;
            for _ in 0..4 {
                if high <= low + 1 {
                    break;
                }
                let mid = (low + high) / 2;
                let fps = run(
                    &options,
                    mid,
                    &device,
                    &ctx,
                    &swap,
                    &cbuf,
                    &vs,
                    &ps,
                    &rs,
                    &vram,
                    width as f32,
                    height as f32,
                )?;
                println!("calibrate load={mid} presents/s={fps:.1}");
                if fps >= TARGET_FPS {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            println!("CALIBRATED_LOAD={low}");
        } else {
            let fps = run(
                &options,
                options.load,
                &device,
                &ctx,
                &swap,
                &cbuf,
                &vs,
                &ps,
                &rs,
                &vram,
                width as f32,
                height as f32,
            )?;
            println!("average presents/s: {fps:.1}");
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
