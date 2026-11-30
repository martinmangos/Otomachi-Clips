//! BGRA converted to NV12 on one GPU and read back to system memory, for an
//! encoder on another one (ADR-045, benchmark-only).

use std::collections::VecDeque;
use std::time::Duration;

use otomachi_common::OtomachiError;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};

use super::converter::GpuConverter;
use super::gpu_err;

/// Frames left on the GPU before the oldest one is read. With one, the read
/// comes a frame later, so it does not wait for work that was just queued.
const DELAY: usize = 1;
const RING: usize = DELAY + 1;

/// A frame converted and copied, not yet read.
#[derive(Debug, Clone, Copy)]
struct Queued {
    slot: usize,
    pts_ns: i64,
    duration: Duration,
}

/// Frames converted as the encoder converts them, read back to the CPU. The
/// benchmark also uses it to see what a conversion read.
pub struct Readback {
    converter: GpuConverter,
    context: ID3D11DeviceContext,
    staging: Vec<ID3D11Texture2D>,
    queued: VecDeque<Queued>,
    next: usize,
    width: usize,
    height: usize,
    /// The last frame read, tightly packed.
    nv12: Vec<u8>,
}

/// A packed NV12 frame ready to encode.
pub struct ReadFrame<'a> {
    /// Luma rows, then interleaved chroma rows, without padding.
    pub nv12: &'a [u8],
    /// The time given with the frame.
    pub pts_ns: i64,
    /// The duration given with the frame.
    pub duration: Duration,
}

fn staging_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<ID3D11Texture2D, OtomachiError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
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
    // SAFETY: valid descriptor and out-pointer.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .map_err(|e| gpu_err("CreateTexture2D(NV12 staging)", &e))?;
    texture.ok_or_else(|| OtomachiError::Encoding("GPU path: null staging texture".into()))
}

/// Copies the two planes of a mapped NV12 surface, `height` luma rows and half
/// as many chroma rows `pitch` bytes apart, into `out` without padding.
fn pack_nv12(mapped: &[u8], pitch: usize, width: usize, height: usize, out: &mut [u8]) {
    let rows = height + height / 2;
    for (row, line) in out.chunks_exact_mut(width).take(rows).enumerate() {
        line.copy_from_slice(&mapped[row * pitch..row * pitch + width]);
    }
}

impl Readback {
    /// A converter and staging ring on `device` for `width`x`height` frames.
    ///
    /// # Errors
    /// When the device cannot convert or the staging textures cannot be made.
    pub fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self, OtomachiError> {
        // SAFETY: plain query of the immediate context of a valid device.
        let context = unsafe { device.GetImmediateContext() }
            .map_err(|e| gpu_err("GetImmediateContext", &e))?;
        Ok(Self {
            converter: GpuConverter::new(device, width, height)?,
            context,
            staging: (0..RING)
                .map(|_| staging_texture(device, width, height))
                .collect::<Result<_, _>>()?,
            queued: VecDeque::with_capacity(RING),
            next: 0,
            width: width as usize,
            height: height as usize,
            nv12: vec![0; width as usize * height as usize * 3 / 2],
        })
    }

    /// Converts the `crop_w`x`crop_h` region of `src` and queues its copy to
    /// system memory.
    ///
    /// # Errors
    /// When the conversion cannot be queued.
    pub fn push(
        &mut self,
        src: &ID3D11Texture2D,
        (crop_w, crop_h): (u32, u32),
        pts_ns: i64,
        duration: Duration,
    ) -> Result<(), OtomachiError> {
        let slot = self.next;
        let converted = self.converter.convert(src, crop_w, crop_h, slot)?;
        // SAFETY: both textures are NV12 of the converter's output size, on
        // this context's device.
        unsafe { self.context.CopyResource(&self.staging[slot], &converted) };
        self.converter.flush();
        self.queued.push_back(Queued {
            slot,
            pts_ns,
            duration,
        });
        self.next = (slot + 1) % RING;
        Ok(())
    }

    /// The oldest queued frame once `keep` newer ones are queued after it.
    ///
    /// # Errors
    /// When the staging texture cannot be read.
    pub fn pop(&mut self, keep: usize) -> Result<Option<ReadFrame<'_>>, OtomachiError> {
        if self.queued.len() <= keep {
            return Ok(None);
        }
        let Some(queued) = self.queued.pop_front() else {
            return Ok(None);
        };
        self.read(queued.slot)?;
        Ok(Some(ReadFrame {
            nv12: &self.nv12,
            pts_ns: queued.pts_ns,
            duration: queued.duration,
        }))
    }

    /// [`Self::pop`] with the usual delay.
    pub(crate) fn pop_ready(&mut self) -> Result<Option<ReadFrame<'_>>, OtomachiError> {
        self.pop(DELAY)
    }

    fn read(&mut self, slot: usize) -> Result<(), OtomachiError> {
        let texture = &self.staging[slot];
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the staging texture allows CPU reads; unmapped below.
        unsafe {
            self.context
                .Map(texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(|e| gpu_err("Map(NV12 staging)", &e))?;
        let pitch = mapped.RowPitch as usize;
        let rows = self.height + self.height / 2;
        if pitch >= self.width {
            let len = pitch * (rows - 1) + self.width;
            // SAFETY: a mapped NV12 surface holds the luma rows and then the
            // chroma rows, `RowPitch` apart, readable until Unmap.
            let bytes = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len) };
            pack_nv12(bytes, pitch, self.width, self.height, &mut self.nv12);
        }
        // SAFETY: balances the Map above; its bytes are no longer used.
        unsafe { self.context.Unmap(texture, 0) };
        if pitch < self.width {
            return Err(OtomachiError::Encoding(format!(
                "GPU path: row pitch {pitch} below width {}",
                self.width
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_planes_lose_their_padding() {
        // 4x2: two luma rows and one chroma row, 6 bytes apart.
        let mapped = [1, 1, 1, 1, 0, 0, 2, 2, 2, 2, 0, 0, 3, 4, 3, 4];
        let mut out = [0; 12];
        pack_nv12(&mapped, 6, 4, 2, &mut out);
        assert_eq!(out, [1, 1, 1, 1, 2, 2, 2, 2, 3, 4, 3, 4]);
    }
}
