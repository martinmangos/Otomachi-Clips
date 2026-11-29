//! The work a timeline phase adds over the base scene: draw calls, compute
//! particles, texture sampling, streaming, copies, post-processing and a
//! shader compile hitch (ADR-037).

use windows::Win32::Graphics::Direct3D::{
    D3D11_PRIMITIVE_TOPOLOGY_POINTLIST, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, ID3D11BlendState, ID3D11Buffer,
    ID3D11ComputeShader, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::core::{PCSTR, Result, s};

use otomachi_gpu_workload::timeline::{Phase, Timeline};

use crate::resources::{self, Particles, SLICE_BYTES, SLICE_MB, SLICE_SIZE, Target, TextureSet};

const SHADER: &str = include_str!("passes.hlsl");
/// A shader that takes a while to compile, as new materials do in games.
const HITCH: &str = "float4 main(float4 p : SV_Position) : SV_Target {
    float a = p.x * 0.001 + SALT;
    [unroll] for (int i = 0; i < 384; i++) a = frac(sin(a + i) * 43758.5453) + sqrt(abs(a)) * 0.01;
    return a;
}";

fn missing() -> windows::core::Error {
    windows::core::Error::empty()
}

struct Shaders {
    full: ID3D11VertexShader,
    quad: ID3D11VertexShader,
    particle: ID3D11VertexShader,
    colour: ID3D11PixelShader,
    textures: ID3D11PixelShader,
    blur: ID3D11PixelShader,
    finish: ID3D11PixelShader,
    particles: ID3D11ComputeShader,
}

fn vertex(device: &ID3D11Device, entry: PCSTR) -> Result<ID3D11VertexShader> {
    let code = resources::compile(SHADER, entry, s!("vs_5_0"), None)?;
    let mut shader = None;
    // SAFETY: vertex shader bytecode just compiled.
    unsafe { device.CreateVertexShader(&code, None, Some(&mut shader)) }?;
    shader.ok_or_else(missing)
}

fn pixel(device: &ID3D11Device, code: &[u8]) -> Result<ID3D11PixelShader> {
    let mut shader = None;
    // SAFETY: pixel shader bytecode just compiled.
    unsafe { device.CreatePixelShader(code, None, Some(&mut shader)) }?;
    shader.ok_or_else(missing)
}

fn pixel_of(device: &ID3D11Device, entry: PCSTR) -> Result<ID3D11PixelShader> {
    pixel(
        device,
        &resources::compile(SHADER, entry, s!("ps_5_0"), None)?,
    )
}

impl Shaders {
    fn new(device: &ID3D11Device) -> Result<Self> {
        let code = resources::compile(SHADER, s!("cs_particles"), s!("cs_5_0"), None)?;
        let mut particles = None;
        // SAFETY: compute shader bytecode just compiled.
        unsafe { device.CreateComputeShader(&code, None, Some(&mut particles)) }?;
        Ok(Self {
            full: vertex(device, s!("vs_full"))?,
            quad: vertex(device, s!("vs_quad"))?,
            particle: vertex(device, s!("vs_particle"))?,
            colour: pixel_of(device, s!("ps_colour"))?,
            textures: pixel_of(device, s!("ps_textures"))?,
            blur: pixel_of(device, s!("ps_blur"))?,
            finish: pixel_of(device, s!("ps_final"))?,
            particles: particles.ok_or_else(missing)?,
        })
    }
}

pub struct Passes {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    shaders: Shaders,
    scene: Target,
    post: [Target; 2],
    pass_constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    alpha: ID3D11BlendState,
    additive: ID3D11BlendState,
    particles: Option<Particles>,
    textures: Option<TextureSet>,
    /// One slice of noise, uploaded again and again.
    slice_data: Vec<u8>,
    stream_cursor: u32,
    compiled: u32,
}

/// Slices a phase needs resident, also when it only streams or copies.
const fn slices_for(phase: &Phase) -> u32 {
    let streamed = if phase.upload_mb > phase.copy_mb {
        phase.upload_mb
    } else {
        phase.copy_mb
    };
    let wanted = if phase.texture_mb > 2 * streamed {
        phase.texture_mb
    } else {
        2 * streamed
    };
    wanted.div_ceil(SLICE_MB)
}

impl Passes {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        size: (u32, u32),
        timeline: &Timeline,
    ) -> Result<Self> {
        let most = timeline.most(|p| p.particles);
        let mut state = 0x2545_F491u32;
        let slice_data = (0..SLICE_BYTES)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        Ok(Self {
            device: device.clone(),
            context: context.clone(),
            shaders: Shaders::new(device)?,
            scene: Target::new(device, size, DXGI_FORMAT_R8G8B8A8_UNORM)?,
            post: [
                Target::new(device, size, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
                Target::new(device, size, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
            ],
            pass_constants: resources::small_constants(device)?,
            sampler: resources::wrapping_sampler(device)?,
            alpha: resources::blend(device, false)?,
            additive: resources::blend(device, true)?,
            particles: (most > 0)
                .then(|| Particles::new(device, most))
                .transpose()?,
            textures: None,
            slice_data,
            stream_cursor: 0,
            compiled: 0,
        })
    }

    /// Where the base scene draws.
    pub const fn scene_target(&self) -> &ID3D11RenderTargetView {
        &self.scene.target
    }

    /// What a new phase needs: its textures made (a memory and upload spike)
    /// and, when asked, a shader compiled on this thread.
    pub fn enter(&mut self, phase: &Phase) -> Result<()> {
        let slices = slices_for(phase);
        if self.textures.as_ref().map_or(0, |t| t.slices) != slices.max(2) || slices == 0 {
            self.textures = None;
            if slices > 0 {
                let set = TextureSet::new(&self.device, slices, DXGI_FORMAT_R8G8B8A8_UNORM)?;
                for slice in 0..set.slices {
                    self.upload(&set, slice);
                }
                self.textures = Some(set);
            }
        }
        if phase.compile {
            self.compiled += 1;
            // A new salt every time: nothing comes from a cache.
            let code = resources::compile(HITCH, s!("main"), s!("ps_5_0"), Some(self.compiled))?;
            drop(pixel(&self.device, &code)?);
        }
        Ok(())
    }

    fn upload(&self, set: &TextureSet, slice: u32) {
        // SAFETY: one whole slice of the array, from a buffer of its size.
        unsafe {
            self.context.UpdateSubresource(
                &set.texture,
                slice,
                None,
                self.slice_data.as_ptr().cast(),
                SLICE_SIZE * 4,
                0,
            );
        }
    }

    fn pass_values(&self, values: [u32; 4]) -> Result<()> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: a dynamic buffer, rewritten whole.
        unsafe {
            self.context.Map(
                &self.pass_constants,
                0,
                D3D11_MAP_WRITE_DISCARD,
                0,
                Some(&mut mapped),
            )
        }?;
        // SAFETY: the mapping holds the buffer's 16 bytes.
        unsafe { mapped.pData.cast::<[u32; 4]>().write_unaligned(values) };
        // SAFETY: mapped above.
        unsafe { self.context.Unmap(&self.pass_constants, 0) };
        Ok(())
    }

    fn bind_target(&self, target: &ID3D11RenderTargetView, blend: Option<&ID3D11BlendState>) {
        let context = &self.context;
        // SAFETY: a live view of this device.
        unsafe { context.OMSetRenderTargets(Some(&[Some(target.clone())]), None) };
        // SAFETY: a live state of this device, or the default one.
        unsafe { context.OMSetBlendState(blend, None, u32::MAX) };
    }

    fn bind_shaders(&self, vertex: &ID3D11VertexShader, pixel: &ID3D11PixelShader) {
        // SAFETY: live shaders of this device.
        unsafe { self.context.VSSetShader(vertex, None) };
        // SAFETY: as above.
        unsafe { self.context.PSSetShader(pixel, None) };
    }

    fn bind_views(&self, slot: u32, view: Option<&ID3D11ShaderResourceView>) {
        let views = [view.cloned()];
        // SAFETY: a live view of this device, or none.
        unsafe { self.context.PSSetShaderResources(slot, Some(&views)) };
    }

    fn move_particles(&self, count: u32) -> Result<()> {
        let Some(particles) = &self.particles else {
            return Ok(());
        };
        self.pass_values([count, 0, 0, 0])?;
        let context = &self.context;
        let views = [Some(particles.write.clone())];
        // SAFETY: the buffer is not bound for reading at this point.
        unsafe { context.CSSetUnorderedAccessViews(0, 1, Some(views.as_ptr()), None) };
        // SAFETY: live compute shader.
        unsafe { context.CSSetShader(&self.shaders.particles, None) };
        // SAFETY: groups of 64 covering `count`.
        unsafe { context.Dispatch(count.div_ceil(64), 1, 1) };
        let none = [None];
        // SAFETY: unbinds it so it can be read.
        unsafe { context.CSSetUnorderedAccessViews(0, 1, Some(none.as_ptr()), None) };
        let read = [Some(particles.read.clone())];
        // SAFETY: bound for reading only now.
        unsafe { context.VSSetShaderResources(0, Some(&read)) };
        self.bind_shaders(&self.shaders.particle, &self.shaders.colour);
        self.bind_target(&self.scene.target, Some(&self.additive));
        // SAFETY: points read by vertex id.
        unsafe { context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_POINTLIST) };
        // SAFETY: `count` is within the buffer.
        unsafe { context.Draw(count, 0) };
        let unbound = [None];
        // SAFETY: free it for the next compute pass.
        unsafe { context.VSSetShaderResources(0, Some(&unbound)) };
        // SAFETY: back to triangles.
        unsafe { context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST) };
        Ok(())
    }

    fn draw_quads(&self, count: u32) -> Result<()> {
        self.bind_shaders(&self.shaders.quad, &self.shaders.colour);
        self.bind_target(&self.scene.target, Some(&self.alpha));
        for index in 0..count {
            self.pass_values([0, 0, 0, index])?;
            // SAFETY: six vertices from their ids.
            unsafe { self.context.Draw(6, 0) };
        }
        Ok(())
    }

    fn stream(&mut self, phase: &Phase) {
        let Some(set) = &self.textures else {
            return;
        };
        for _ in 0..phase.upload_mb.div_ceil(SLICE_MB) {
            self.stream_cursor = (self.stream_cursor + 1) % set.slices;
            self.upload(set, self.stream_cursor);
        }
        for k in 0..phase.copy_mb.div_ceil(SLICE_MB) {
            let from = (self.stream_cursor + k) % set.slices;
            let to = (from + set.slices / 2) % set.slices;
            // SAFETY: two different whole slices of one array.
            unsafe {
                self.context.CopySubresourceRegion(
                    &set.texture,
                    to,
                    0,
                    0,
                    0,
                    &set.texture,
                    from,
                    None,
                );
            }
        }
    }

    fn sample_textures(&self) -> Result<()> {
        let Some(set) = &self.textures else {
            return Ok(());
        };
        self.pass_values([0, set.slices, 0, 0])?;
        self.bind_shaders(&self.shaders.full, &self.shaders.textures);
        self.bind_target(&self.scene.target, Some(&self.alpha));
        self.bind_views(1, Some(&set.view));
        // SAFETY: live sampler.
        unsafe {
            self.context
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        }
        // SAFETY: a full-screen triangle.
        unsafe { self.context.Draw(3, 0) };
        self.bind_views(1, None);
        Ok(())
    }

    /// Everything the phase asks for, then the picture and its marker onto
    /// `screen`. The base scene is already in [`Self::scene_target`], and the
    /// frame constants in slot 0.
    pub fn run(&mut self, phase: &Phase, screen: &ID3D11RenderTargetView) -> Result<()> {
        let buffers = [Some(self.pass_constants.clone())];
        // SAFETY: live buffer, for every stage that reads it.
        unsafe { self.context.VSSetConstantBuffers(1, Some(&buffers)) };
        // SAFETY: as above.
        unsafe { self.context.PSSetConstantBuffers(1, Some(&buffers)) };
        // SAFETY: as above.
        unsafe { self.context.CSSetConstantBuffers(1, Some(&buffers)) };
        self.stream(phase);
        if phase.texture_mb > 0 {
            self.sample_textures()?;
        }
        if phase.particles > 0 {
            self.move_particles(phase.particles)?;
        }
        if phase.draws > 0 {
            self.draw_quads(phase.draws)?;
        }
        let mut latest = &self.scene.view;
        for pass in 0..phase.post_passes {
            let into = &self.post[(pass % 2) as usize];
            self.pass_values([0, 0, pass, 0])?;
            self.bind_views(2, None);
            self.bind_shaders(&self.shaders.full, &self.shaders.blur);
            self.bind_target(&into.target, None);
            self.bind_views(2, Some(latest));
            // SAFETY: a full-screen triangle.
            unsafe { self.context.Draw(3, 0) };
            latest = &into.view;
        }
        self.bind_views(2, None);
        self.bind_shaders(&self.shaders.full, &self.shaders.finish);
        self.bind_target(screen, None);
        self.bind_views(2, Some(latest));
        // SAFETY: a full-screen triangle.
        unsafe { self.context.Draw(3, 0) };
        self.bind_views(2, None);
        Ok(())
    }
}
