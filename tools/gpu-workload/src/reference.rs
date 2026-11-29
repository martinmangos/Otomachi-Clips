//! The exact pictures of chosen frames, without a window: the lossless
//! reference a recorded clip is compared with (ADR-040). The frame numbers
//! come from a file, one per line; each is drawn with the same shader and
//! constants as on screen and written to standard output as raw BGRA rows.

use std::io::Write;

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, ID3D11Device,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use crate::args::Args;
use crate::render::{Constants, Pipeline};

fn texture(
    device: &ID3D11Device,
    size: (u32, u32),
    usage: D3D11_USAGE,
) -> windows::core::Result<ID3D11Texture2D> {
    let staging = usage == D3D11_USAGE_STAGING;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: if staging {
            0
        } else {
            D3D11_BIND_RENDER_TARGET.0 as u32
        },
        CPUAccessFlags: if staging {
            D3D11_CPU_ACCESS_READ.0 as u32
        } else {
            0
        },
        MiscFlags: 0,
    };
    let mut out = None;
    // SAFETY: valid description and out-pointer.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut out)) }?;
    out.ok_or_else(windows::core::Error::empty)
}

/// The frame numbers listed in `text`, one per line.
fn numbers(text: &str) -> Result<Vec<u32>, String> {
    text.split_whitespace()
        .map(|n| n.parse().map_err(|_| format!("not a frame number: {n}")))
        .collect()
}

struct Offscreen {
    pipeline: Pipeline,
    target: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    size: (u32, u32),
}

impl Offscreen {
    fn new(args: &Args) -> windows::core::Result<Self> {
        let size = (args.width, args.height);
        let pipeline = Pipeline::offscreen(args.adapter, args.scene, size)?;
        let target = texture(&pipeline.device, size, D3D11_USAGE_DEFAULT)?;
        let staging = texture(&pipeline.device, size, D3D11_USAGE_STAGING)?;
        Ok(Self {
            pipeline,
            target,
            staging,
            size,
        })
    }

    fn draw(&self, constants: &Constants, out: &mut impl Write) -> Result<(), String> {
        let context = &self.pipeline.context;
        self.pipeline
            .draw_into(&self.target, constants)
            .map_err(|e| e.to_string())?;
        // SAFETY: two textures of the same device, size and format.
        unsafe { context.CopyResource(&self.staging, &self.target) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: a staging texture with CPU read access; waits for the draw.
        unsafe { context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| e.to_string())?;
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let pitch = mapped.RowPitch as usize;
        // SAFETY: the mapping holds `height` rows of `pitch` bytes until Unmap.
        let rows = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * height) };
        let written = rows
            .chunks_exact(pitch)
            .try_for_each(|row| out.write_all(&row[..width * 4]));
        // SAFETY: mapped above; `rows` is not used after this.
        unsafe { context.Unmap(&self.staging, 0) };
        written.map_err(|e| format!("cannot write the picture: {e}"))
    }
}

/// Writes the pictures of the frames listed in `list` to standard output.
pub fn write(args: &Args, list: &std::path::Path) -> Result<(), String> {
    let text = std::fs::read_to_string(list).map_err(|e| format!("{}: {e}", list.display()))?;
    let frames = numbers(&text)?;
    if args.width == 0 || args.height == 0 {
        return Err("--reference needs --width and --height".into());
    }
    let offscreen = Offscreen::new(args).map_err(|e| e.to_string())?;
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::io::stdout().lock());
    for frame in frames {
        let constants = Constants::new(frame, args.iterations, args.seed, offscreen.size);
        offscreen.draw(&constants, &mut out)?;
    }
    out.flush()
        .map_err(|e| format!("cannot write the picture: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_list_accepts_any_spacing_and_rejects_text() {
        assert_eq!(numbers("3\r\n4 4\n").unwrap(), [3, 4, 4]);
        assert!(numbers("3 x").is_err());
    }
}
