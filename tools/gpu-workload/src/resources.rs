//! Direct3D 11 objects of the timeline passes: targets, buffers, textures,
//! states and shaders.

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_SHADER_MACRO, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BIND_UNORDERED_ACCESS, D3D11_BLEND, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA,
    D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BLEND_SRC_ALPHA, D3D11_BUFFER_DESC,
    D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_CPU_ACCESS_WRITE, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE_ADDRESS_WRAP, D3D11_TEXTURE2D_DESC, D3D11_USAGE, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11UnorderedAccessView,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::core::{PCSTR, Result};

pub const SLICE_SIZE: u32 = 1024;
pub const SLICE_BYTES: usize = (SLICE_SIZE * SLICE_SIZE * 4) as usize;
pub const SLICE_MB: u32 = 4;

fn missing() -> windows::core::Error {
    windows::core::Error::empty()
}

/// Compiles `entry` of `source`, with `SALT` defined as `salt` when given.
pub fn compile(source: &str, entry: PCSTR, target: PCSTR, salt: Option<u32>) -> Result<Vec<u8>> {
    let value = salt.map(|s| format!("{s}\0"));
    let defines = value.as_ref().map(|v| {
        [
            D3D_SHADER_MACRO {
                Name: PCSTR(c"SALT".as_ptr().cast()),
                Definition: PCSTR(v.as_ptr()),
            },
            D3D_SHADER_MACRO::default(),
        ]
    });
    let (mut blob, mut messages): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    // SAFETY: the source, the NUL-terminated macros and the out-pointers live
    // through the call.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            None,
            defines.as_ref().map(|d| d.as_ptr()),
            None,
            entry,
            target,
            0,
            0,
            &mut blob,
            Some(&mut messages),
        )
    };
    if let Err(error) = compiled {
        // The compiler's own messages say what is wrong with the source.
        let text = messages.map_or_else(String::new, |m| {
            String::from_utf8_lossy(&bytes(&m)).into_owned()
        });
        return Err(windows::core::Error::new(error.code(), text));
    }
    Ok(bytes(&blob.ok_or_else(missing)?))
}

fn bytes(blob: &ID3DBlob) -> Vec<u8> {
    // SAFETY: pointer query on a live blob.
    let data = unsafe { blob.GetBufferPointer() };
    // SAFETY: size query on the same blob.
    let size = unsafe { blob.GetBufferSize() };
    // SAFETY: the blob owns `size` bytes at `data` while it lives.
    unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) }.to_vec()
}

const fn texture_desc(
    width: u32,
    height: u32,
    slices: u32,
    format: DXGI_FORMAT,
    bind: u32,
    usage: D3D11_USAGE,
) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: slices,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    }
}

fn texture(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    // SAFETY: valid description and out-pointer.
    unsafe { device.CreateTexture2D(desc, None, Some(&mut texture)) }?;
    texture.ok_or_else(missing)
}

fn view(device: &ID3D11Device, texture: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
    let mut view = None;
    // SAFETY: a texture created with the shader-resource bind flag.
    unsafe { device.CreateShaderResourceView(texture, None, Some(&mut view)) }?;
    view.ok_or_else(missing)
}

/// A colour target that later passes can read.
pub struct Target {
    pub target: ID3D11RenderTargetView,
    pub view: ID3D11ShaderResourceView,
}

impl Target {
    pub fn new(device: &ID3D11Device, size: (u32, u32), format: DXGI_FORMAT) -> Result<Self> {
        let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        let desc = texture_desc(size.0, size.1, 1, format, bind, D3D11_USAGE_DEFAULT);
        let texture = texture(device, &desc)?;
        let mut target = None;
        // SAFETY: created with the render-target bind flag.
        unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut target)) }?;
        Ok(Self {
            target: target.ok_or_else(missing)?,
            view: view(device, &texture)?,
        })
    }
}

/// The resident textures: an array of 4 MB slices.
pub struct TextureSet {
    pub texture: ID3D11Texture2D,
    pub view: ID3D11ShaderResourceView,
    pub slices: u32,
}

impl TextureSet {
    pub fn new(device: &ID3D11Device, slices: u32, format: DXGI_FORMAT) -> Result<Self> {
        // At least two, so the view is an array and copies have two slices.
        let slices = slices.max(2);
        let desc = texture_desc(
            SLICE_SIZE,
            SLICE_SIZE,
            slices,
            format,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            D3D11_USAGE_DEFAULT,
        );
        let texture = texture(device, &desc)?;
        Ok(Self {
            view: view(device, &texture)?,
            texture,
            slices,
        })
    }
}

fn buffer(
    device: &ID3D11Device,
    desc: &D3D11_BUFFER_DESC,
    initial: Option<*const D3D11_SUBRESOURCE_DATA>,
) -> Result<ID3D11Buffer> {
    let mut buffer = None;
    // SAFETY: valid description, initial data of `ByteWidth` bytes when given.
    unsafe { device.CreateBuffer(desc, initial, Some(&mut buffer)) }?;
    buffer.ok_or_else(missing)
}

/// A 16-byte constant buffer the CPU rewrites.
pub fn small_constants(device: &ID3D11Device) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: 16,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        ..Default::default()
    };
    buffer(device, &desc, None)
}

/// Particle positions and velocities, written by compute and read when drawn.
pub struct Particles {
    pub write: ID3D11UnorderedAccessView,
    pub read: ID3D11ShaderResourceView,
}

impl Particles {
    pub fn new(device: &ID3D11Device, count: u32) -> Result<Self> {
        let initial: Vec<[f32; 4]> = (0..count)
            .map(|i| {
                let angle = i as f32 * 0.618;
                let radius = (i % 997) as f32 / 997.0;
                [radius * angle.cos(), radius * angle.sin(), 0.0, 0.0]
            })
            .collect();
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: count * 16,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_UNORDERED_ACCESS.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
            StructureByteStride: 16,
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: initial.as_ptr().cast(),
            ..Default::default()
        };
        let buffer = buffer(device, &desc, Some(&raw const data))?;
        let mut write = None;
        // SAFETY: a structured buffer with the unordered-access bind flag.
        unsafe { device.CreateUnorderedAccessView(&buffer, None, Some(&mut write)) }?;
        let mut read = None;
        // SAFETY: the same buffer, with the shader-resource bind flag.
        unsafe { device.CreateShaderResourceView(&buffer, None, Some(&mut read)) }?;
        Ok(Self {
            write: write.ok_or_else(missing)?,
            read: read.ok_or_else(missing)?,
        })
    }
}

/// Alpha blending, or additive when `additive`.
pub fn blend(device: &ID3D11Device, additive: bool) -> Result<ID3D11BlendState> {
    let destination: D3D11_BLEND = if additive {
        D3D11_BLEND_ONE
    } else {
        D3D11_BLEND_INV_SRC_ALPHA
    };
    let mut desc = D3D11_BLEND_DESC::default();
    let target = &mut desc.RenderTarget[0];
    target.BlendEnable = true.into();
    target.SrcBlend = D3D11_BLEND_SRC_ALPHA;
    target.DestBlend = destination;
    target.BlendOp = D3D11_BLEND_OP_ADD;
    target.SrcBlendAlpha = D3D11_BLEND_ONE;
    target.DestBlendAlpha = D3D11_BLEND_ONE;
    target.BlendOpAlpha = D3D11_BLEND_OP_ADD;
    target.RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;
    let mut state = None;
    // SAFETY: valid description and out-pointer.
    unsafe { device.CreateBlendState(&desc, Some(&mut state)) }?;
    state.ok_or_else(missing)
}

pub fn wrapping_sampler(device: &ID3D11Device) -> Result<ID3D11SamplerState> {
    let desc = D3D11_SAMPLER_DESC {
        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D11_TEXTURE_ADDRESS_WRAP,
        AddressV: D3D11_TEXTURE_ADDRESS_WRAP,
        AddressW: D3D11_TEXTURE_ADDRESS_WRAP,
        MaxLOD: f32::MAX,
        ..Default::default()
    };
    let mut state = None;
    // SAFETY: valid description and out-pointer.
    unsafe { device.CreateSamplerState(&desc, Some(&mut state)) }?;
    state.ok_or_else(missing)
}
