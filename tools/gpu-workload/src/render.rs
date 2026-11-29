//! Direct3D 11: a flip-model swap chain, the scene shader and GPU timestamps.

use std::collections::VecDeque;

use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
    ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT, D3D11CreateDevice, ID3D11Buffer,
    ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView, ID3D11Texture2D,
    ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_FEATURE_PRESENT_ALLOW_TEARING,
    DXGI_FRAME_STATISTICS, DXGI_GPU_PREFERENCE, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
    DXGI_GPU_PREFERENCE_MINIMUM_POWER, DXGI_GPU_PREFERENCE_UNSPECIFIED,
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_PRESENT,
    DXGI_PRESENT_ALLOW_TEARING, DXGI_QUERY_VIDEO_MEMORY_INFO, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter1, IDXGIAdapter3, IDXGIFactory6, IDXGISwapChain1,
};
use windows::core::{BOOL, Interface, PCSTR, s};

use otomachi_gpu_workload::marker;
use otomachi_gpu_workload::timeline::Phase;

use crate::passes::Passes;
use crate::timing::GpuTimer;
use otomachi_gpu_workload::frame_log::{PresentStats, qpc_ticks};

const SHADER: &str = concat!(include_str!("scene.hlsl"), include_str!("world.hlsl"));

/// What the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    /// Gradients, scrolling bars, a checkerboard and a block of noise.
    Bars,
    /// A game-like view that repeats every 600 frames (`world.hlsl`).
    World,
}

impl Scene {
    const fn entry(self) -> PCSTR {
        match self {
            Self::Bars => s!("ps_main"),
            Self::World => s!("ps_world"),
        }
    }
}

/// Which GPU renders, as Windows ranks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preference {
    /// The process default: what a program that does not ask gets.
    Default,
    HighPerformance,
    MinimumPower,
}

impl Preference {
    const fn dxgi(self) -> DXGI_GPU_PREFERENCE {
        match self {
            Self::Default => DXGI_GPU_PREFERENCE_UNSPECIFIED,
            Self::HighPerformance => DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            Self::MinimumPower => DXGI_GPU_PREFERENCE_MINIMUM_POWER,
        }
    }
}

/// Constant buffer of `scene.hlsl`; 32 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Constants {
    pub frame: u32,
    pub iterations: u32,
    pub seed: u32,
    pub marker_height: u32,
    pub resolution: [f32; 2],
    pub cells: [u32; 2],
}

impl Constants {
    /// Everything the picture of `frame` depends on.
    pub fn new(frame: u32, iterations: u32, seed: u32, (width, height): (u32, u32)) -> Self {
        let cells = marker::encode(frame);
        Self {
            frame,
            iterations,
            seed,
            marker_height: (f64::from(height) * marker::HEIGHT_FRACTION) as u32,
            resolution: [width as f32, height as f32],
            cells: [cells as u32, (cells >> 32) as u32],
        }
    }
}

/// A device with the scene's shaders: what drawing a frame needs, with or
/// without a window.
pub struct Pipeline {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    constants: ID3D11Buffer,
    viewport: D3D11_VIEWPORT,
}

pub struct Renderer {
    pub adapter: String,
    pipeline: Pipeline,
    memory: Option<IDXGIAdapter3>,
    swapchain: IDXGISwapChain1,
    target: ID3D11RenderTargetView,
    tearing: bool,
    timer: GpuTimer,
}

fn compile(entry: PCSTR, target: PCSTR) -> windows::core::Result<Vec<u8>> {
    let mut blob: Option<ID3DBlob> = None;
    // SAFETY: the source slice and out-pointer are valid for the call.
    unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut blob,
            None,
        )
    }?;
    let blob = blob.ok_or_else(windows::core::Error::empty)?;
    // SAFETY: pointer query on a live blob.
    let data = unsafe { blob.GetBufferPointer() };
    // SAFETY: size query on the same blob.
    let size = unsafe { blob.GetBufferSize() };
    // SAFETY: the blob owns `size` bytes at `data` while it lives.
    Ok(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) }.to_vec())
}

fn pick_adapter(
    factory: &IDXGIFactory6,
    preference: Preference,
) -> windows::core::Result<IDXGIAdapter1> {
    // SAFETY: index 0 is the adapter this preference ranks first.
    unsafe { factory.EnumAdapterByGpuPreference(0, preference.dxgi()) }
}

fn adapter_name(adapter: &IDXGIAdapter1) -> String {
    // SAFETY: plain query on a valid adapter.
    let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
        return "unknown".into();
    };
    let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(128);
    String::from_utf16_lossy(&desc.Description[..end])
}

fn create_device(
    adapter: &IDXGIAdapter1,
) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    // SAFETY: valid adapter and out-pointers.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }?;
    device.zip(context).ok_or_else(windows::core::Error::empty)
}

fn tearing_supported(factory: &IDXGIFactory6) -> bool {
    let mut allowed = BOOL(0);
    // SAFETY: the out-pointer is a BOOL, as this feature writes.
    let queried = unsafe {
        factory.CheckFeatureSupport(
            DXGI_FEATURE_PRESENT_ALLOW_TEARING,
            (&raw mut allowed).cast(),
            size_of::<BOOL>() as u32,
        )
    };
    queried.is_ok() && allowed.as_bool()
}

const fn swapchain_desc(width: u32, height: u32, tearing: bool) -> DXGI_SWAP_CHAIN_DESC1 {
    DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: BOOL(0),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 3,
        Scaling: windows::Win32::Graphics::Dxgi::DXGI_SCALING_NONE,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: if tearing {
            DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32
        } else {
            DXGI_SWAP_CHAIN_FLAG(0).0 as u32
        },
    }
}

fn shaders(
    device: &ID3D11Device,
    scene: Scene,
) -> windows::core::Result<(ID3D11VertexShader, ID3D11PixelShader)> {
    let vs = compile(s!("vs_main"), s!("vs_5_0"))?;
    let ps = compile(scene.entry(), s!("ps_5_0"))?;
    let mut vertex = None;
    // SAFETY: compiled bytecode of the matching stage.
    unsafe { device.CreateVertexShader(&vs, None, Some(&mut vertex)) }?;
    let mut pixel = None;
    // SAFETY: as above.
    unsafe { device.CreatePixelShader(&ps, None, Some(&mut pixel)) }?;
    vertex.zip(pixel).ok_or_else(windows::core::Error::empty)
}

fn constant_buffer(device: &ID3D11Device) -> windows::core::Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: size_of::<Constants>() as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        ..Default::default()
    };
    let mut buffer = None;
    // SAFETY: valid description and out-pointer.
    unsafe { device.CreateBuffer(&desc, None, Some(&mut buffer)) }?;
    buffer.ok_or_else(windows::core::Error::empty)
}

fn render_target(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
) -> windows::core::Result<ID3D11RenderTargetView> {
    let mut target = None;
    // SAFETY: the texture was created as a render target.
    unsafe { device.CreateRenderTargetView(texture, None, Some(&mut target)) }?;
    target.ok_or_else(windows::core::Error::empty)
}

impl Pipeline {
    fn new(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        scene: Scene,
        (width, height): (u32, u32),
    ) -> windows::core::Result<Self> {
        let (vertex, pixel) = shaders(&device, scene)?;
        Ok(Self {
            constants: constant_buffer(&device)?,
            device,
            context,
            vertex,
            pixel,
            viewport: D3D11_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            },
        })
    }

    /// A pipeline on the adapter `preference` ranks first, with no window.
    pub fn offscreen(
        preference: Preference,
        scene: Scene,
        size: (u32, u32),
    ) -> windows::core::Result<Self> {
        // SAFETY: factory creation has no preconditions.
        let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
        let (device, context) = create_device(&pick_adapter(&factory, preference)?)?;
        Self::new(device, context, scene, size)
    }

    /// Draws the scene of `constants` into a render-target texture.
    pub fn draw_into(
        &self,
        texture: &ID3D11Texture2D,
        constants: &Constants,
    ) -> windows::core::Result<()> {
        let target = render_target(&self.device, texture)?;
        self.set(constants);
        self.bind(&target);
        // SAFETY: a fullscreen triangle from the vertex id.
        unsafe { self.context.Draw(3, 0) };
        Ok(())
    }

    fn set(&self, constants: &Constants) {
        // SAFETY: the buffer has the size of `Constants`.
        unsafe {
            self.context.UpdateSubresource(
                &self.constants,
                0,
                None,
                std::ptr::from_ref(constants).cast(),
                0,
                0,
            );
        }
    }

    fn bind(&self, target: &ID3D11RenderTargetView) {
        let context = &self.context;
        // SAFETY: all bound objects belong to this device and outlive the draw.
        unsafe { context.OMSetRenderTargets(Some(&[Some(target.clone())]), None) };
        // SAFETY: as above.
        unsafe { context.RSSetViewports(Some(&[self.viewport])) };
        // SAFETY: as above.
        unsafe { context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST) };
        // SAFETY: as above.
        unsafe { context.VSSetShader(&self.vertex, None) };
        // SAFETY: as above.
        unsafe { context.PSSetShader(&self.pixel, None) };
        // SAFETY: as above.
        unsafe { context.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())])) };
        // SAFETY: as above.
        unsafe { context.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())])) };
    }
}

impl Renderer {
    pub fn new(
        hwnd: HWND,
        width: u32,
        height: u32,
        preference: Preference,
        scene: Scene,
    ) -> windows::core::Result<Self> {
        // SAFETY: factory creation has no preconditions.
        let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
        let adapter = pick_adapter(&factory, preference)?;
        let (device, context) = create_device(&adapter)?;
        let tearing = tearing_supported(&factory);
        let desc = swapchain_desc(width, height, tearing);
        // SAFETY: valid device, window and description.
        let swapchain =
            unsafe { factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None) }?;
        // SAFETY: buffer 0 of a swap chain is a 2D texture.
        let back: ID3D11Texture2D = unsafe { swapchain.GetBuffer(0) }?;
        let target = render_target(&device, &back)?;
        let timer = GpuTimer::new(&device)?;
        Ok(Self {
            adapter: adapter_name(&adapter),
            memory: adapter.cast().ok(),
            pipeline: Pipeline::new(device, context, scene, (width, height))?,
            swapchain,
            target,
            tearing,
            timer,
        })
    }

    /// The passes of a timeline, on this device.
    pub fn passes(
        &self,
        timeline: &otomachi_gpu_workload::timeline::Timeline,
    ) -> windows::core::Result<Passes> {
        let viewport = &self.pipeline.viewport;
        let size = (viewport.Width as u32, viewport.Height as u32);
        Passes::new(
            &self.pipeline.device,
            &self.pipeline.context,
            size,
            timeline,
        )
    }

    /// Video memory this process uses on the adapter, shared memory included.
    #[must_use]
    pub fn video_memory_mb(&self) -> u64 {
        let Some(adapter) = &self.memory else {
            return 0;
        };
        [
            DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
            DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
        ]
        .into_iter()
        .filter_map(|group| {
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            // SAFETY: node 0 and a valid out-pointer.
            unsafe { adapter.QueryVideoMemoryInfo(0, group, &mut info) }
                .ok()
                .map(|()| info.CurrentUsage >> 20)
        })
        .sum()
    }

    #[must_use]
    pub fn present_stats(&self) -> PresentStats {
        // SAFETY: plain query on a valid swap chain.
        let present_id = unsafe { self.swapchain.GetLastPresentCount() }.unwrap_or(0);
        let mut statistics = DXGI_FRAME_STATISTICS::default();
        // SAFETY: valid out-pointer. Fails while statistics are disjoint.
        if unsafe { self.swapchain.GetFrameStatistics(&mut statistics) }.is_err() {
            return PresentStats {
                present_id,
                ..PresentStats::default()
            };
        }
        PresentStats {
            present_id,
            shown_id: statistics.PresentCount,
            shown_refresh: statistics.PresentRefreshCount,
            sync_refresh: statistics.SyncRefreshCount,
            sync_ticks: qpc_ticks(statistics.SyncQPCTime),
        }
    }

    /// Draws and presents one frame. GPU times that became ready are appended
    /// to `gpu_ms`.
    /// With `extra`, the scene goes off screen and the phase's passes finish
    /// the picture.
    pub fn frame(
        &mut self,
        constants: &Constants,
        vsync: bool,
        gpu_ms: &mut VecDeque<f64>,
        extra: Option<(&mut Passes, &Phase)>,
    ) -> windows::core::Result<()> {
        let context = &self.pipeline.context;
        self.pipeline.set(constants);
        match &extra {
            Some((passes, _)) => self.pipeline.bind(passes.scene_target()),
            None => self.pipeline.bind(&self.target),
        }
        self.timer.begin(context);
        // SAFETY: a fullscreen triangle from the vertex id.
        unsafe { context.Draw(3, 0) };
        if let Some((passes, phase)) = extra {
            passes.run(phase, &self.target)?;
        }
        self.timer.end(context);
        let (interval, flags) = match (vsync, self.tearing) {
            (true, _) => (1, DXGI_PRESENT(0)),
            (false, true) => (0, DXGI_PRESENT_ALLOW_TEARING),
            (false, false) => (0, DXGI_PRESENT(0)),
        };
        // SAFETY: valid swap chain; flags match its creation flags.
        unsafe { self.swapchain.Present(interval, flags) }.ok()?;
        self.timer.collect(&self.pipeline.context, gpu_ms);
        Ok(())
    }
}
