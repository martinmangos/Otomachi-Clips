//! The GPU frame path of hardware MFTs (ADR-026 step 5): BGRA textures of the
//! capture device become NV12 textures of a bounded pool, wrapped with
//! `MFCreateDXGISurfaceBuffer` for an MFT that shares the device through
//! `IMFDXGIDeviceManager`.

mod converter;
mod pool;
mod readback;
#[cfg(test)]
mod tests;

use otomachi_common::OtomachiError;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFMediaBuffer, IMFSample, MFCreateDXGISurfaceBuffer, MFCreateSample,
};
use windows::core::Interface;

use converter::GpuConverter;
use pool::SlotPool;
pub use readback::{ReadFrame, Readback};

/// NV12 textures in the pool. Must exceed the samples an asynchronous MFT can
/// hold at once; when none is free the encoder waits for one to come back.
pub(crate) const POOL_SIZE: usize = 12;

fn gpu_err(ctx: &str, e: &windows::core::Error) -> OtomachiError {
    OtomachiError::Encoding(format!("GPU path, {ctx}: {e}"))
}

pub(crate) struct GpuPath {
    converter: GpuConverter,
    pool: SlotPool,
}

impl GpuPath {
    /// Fails when the device cannot convert BGRA to NV12 at `width`x`height`.
    pub(crate) fn new(
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<Self, OtomachiError> {
        Ok(Self {
            converter: GpuConverter::new(device, width, height)?,
            pool: SlotPool::new(POOL_SIZE),
        })
    }

    /// Raw `IMFDXGIDeviceManager` for `MFT_MESSAGE_SET_D3D_MANAGER`.
    pub(crate) fn manager_param(&self) -> usize {
        self.converter.manager_param()
    }

    /// Sends the queued conversion to the GPU.
    pub(crate) fn flush(&self) {
        self.converter.flush();
    }

    /// [`GpuPath::sample`]'s conversion alone, into the texture of `slot`.
    pub(crate) fn convert(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
        slot: usize,
    ) -> Result<ID3D11Texture2D, OtomachiError> {
        self.converter.convert(src, crop_w, crop_h, slot)
    }

    /// A free texture slot, if any.
    pub(crate) fn take_slot(&self) -> Option<usize> {
        self.pool.take()
    }

    /// Converts the even `crop_w`x`crop_h` region of `src` into the texture of
    /// `slot` and wraps it in a sample that frees the slot once released.
    pub(crate) fn sample(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
        slot: usize,
    ) -> Result<IMFSample, OtomachiError> {
        let prepared = self
            .converter
            .convert(src, crop_w, crop_h, slot)
            .and_then(|texture| surface_buffer(&texture))
            .and_then(|buffer| Ok((buffer, self.pool.tracked_sample(slot)?)));
        let (buffer, sample) = match prepared {
            Ok(parts) => parts,
            Err(e) => {
                self.pool.put_back(slot);
                return Err(e);
            }
        };
        // SAFETY: both objects are valid; the sample keeps the buffer alive.
        unsafe { sample.AddBuffer(&buffer) }.map_err(|e| gpu_err("AddBuffer", &e))?;
        Ok(sample)
    }
}

/// An ordinary sample over an NV12 texture, with no pool slot to give back.
pub(crate) fn surface_sample(tex: &ID3D11Texture2D) -> Result<IMFSample, OtomachiError> {
    let buffer = surface_buffer(tex)?;
    // SAFETY: creating an empty sample has no preconditions.
    let sample = unsafe { MFCreateSample() }.map_err(|e| gpu_err("MFCreateSample", &e))?;
    // SAFETY: both objects are valid; the sample keeps the buffer alive.
    unsafe { sample.AddBuffer(&buffer) }.map_err(|e| gpu_err("AddBuffer", &e))?;
    Ok(sample)
}

/// Wraps an NV12 texture as an MF buffer with its length set (an MFT rejects a
/// DXGI buffer whose current length is zero).
fn surface_buffer(tex: &ID3D11Texture2D) -> Result<IMFMediaBuffer, OtomachiError> {
    // SAFETY: `tex` is a valid texture; the buffer keeps its own reference.
    let buffer = unsafe { MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false) }
        .map_err(|e| gpu_err("MFCreateDXGISurfaceBuffer", &e))?;
    let planes: IMF2DBuffer = buffer.cast().map_err(|e| gpu_err("IMF2DBuffer", &e))?;
    // SAFETY: plain query on a live 2D buffer.
    let len =
        unsafe { planes.GetContiguousLength() }.map_err(|e| gpu_err("GetContiguousLength", &e))?;
    // SAFETY: the surface holds exactly its contiguous length.
    unsafe { buffer.SetCurrentLength(len) }.map_err(|e| gpu_err("SetCurrentLength", &e))?;
    Ok(buffer)
}
