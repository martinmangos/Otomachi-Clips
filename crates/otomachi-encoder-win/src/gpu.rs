//! GPU colour conversion for the hardware MFT path (ADR-026 step 5).
//!
//! BGRA textures from the capture device become NV12 textures through
//! `ID3D11VideoProcessor` (BT.709, limited range, like [`crate::bgra_to_nv12`]),
//! cropping to even size and scaling to the output size in the same pass. The
//! NV12 textures come from a small ring; the encoder wraps them with
//! `MFCreateDXGISurfaceBuffer` and hands them to the MFT, which shares the
//! device through `IMFDXGIDeviceManager`.

use otomachi_common::OtomachiError;
use std::mem::ManuallyDrop;
use std::time::Duration;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT,
    D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFDXGIDeviceManager, IMFMediaBuffer, MFCreateDXGIDeviceManager,
    MFCreateDXGISurfaceBuffer,
};
use windows::core::Interface;

/// NV12 textures in the ring. Must exceed the frames an asynchronous MFT can
/// hold; the encoder waits for outputs before it would reuse a texture in use.
pub(crate) const POOL_SIZE: usize = 12;
/// Synchronous paths map/encode/unmap or copy to staging within one call, so one texture is enough.
pub(crate) const SYNC_POOL_SIZE: usize = 1;
/// NVENC keeps `DEPTH` pictures in flight: each needs its own NV12 input texture.
pub(crate) const NVENC_POOL_SIZE: usize = 3;

fn gpu_err(ctx: &str, e: &windows::core::Error) -> OtomachiError {
    OtomachiError::Encoding(format!("GPU path, {ctx}: {e}"))
}

/// Video processor sized for one input size, with an output view per ring slot.
struct Processor {
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    views: Vec<ID3D11VideoProcessorOutputView>,
    /// Input views by source texture. The texture clone keeps its pointer
    /// from being reused by another resource while cached. Dropped with the
    /// processor (views belong to its enumerator).
    in_views: Vec<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
    in_w: u32,
    in_h: u32,
}

/// Capture rings are a handful of textures; beyond this the oldest goes.
const MAX_INPUT_VIEWS: usize = 8;

pub(crate) struct GpuConverter {
    video_device: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext1,
    manager: IMFDXGIDeviceManager,
    textures: Vec<ID3D11Texture2D>,
    next: usize,
    out_w: u32,
    out_h: u32,
    proc: Option<Processor>,
}

impl GpuConverter {
    /// Builds the converter and an NV12 ring of `pool_size` textures for
    /// `out_w`x`out_h`. Fails when the device cannot do BGRA to NV12 with the
    /// video processor.
    pub(crate) fn new(
        device: &ID3D11Device,
        out_w: u32,
        out_h: u32,
        pool_size: usize,
    ) -> Result<Self, OtomachiError> {
        if pool_size == 0 {
            return Err(OtomachiError::Encoding("GPU path: empty NV12 ring".into()));
        }
        if crate::fault::video_processor() {
            return Err(OtomachiError::Encoding("injected: video processor".into()));
        }
        let video_device: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| gpu_err("ID3D11VideoDevice (device lacks VIDEO_SUPPORT)", &e))?;
        // SAFETY: plain query of the immediate context of a valid device.
        let ctx = unsafe { device.GetImmediateContext() }
            .map_err(|e| gpu_err("GetImmediateContext", &e))?;
        let video_ctx: ID3D11VideoContext1 =
            ctx.cast().map_err(|e| gpu_err("ID3D11VideoContext1", &e))?;

        let mut token = 0u32;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        // SAFETY: out-pointers reference live locals; the device outlives the manager use.
        unsafe {
            MFCreateDXGIDeviceManager(&mut token, &mut manager)
                .map_err(|e| gpu_err("MFCreateDXGIDeviceManager", &e))?;
            let manager = manager.ok_or_else(|| {
                OtomachiError::Encoding("GPU path: null IMFDXGIDeviceManager".into())
            })?;
            manager
                .ResetDevice(device, token)
                .map_err(|e| gpu_err("ResetDevice", &e))?;

            let desc = D3D11_TEXTURE2D_DESC {
                Width: out_w,
                Height: out_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut textures = Vec::with_capacity(pool_size);
            for _ in 0..pool_size {
                let mut tex: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&desc, None, Some(&mut tex))
                    .map_err(|e| gpu_err("CreateTexture2D(NV12)", &e))?;
                textures.push(tex.ok_or_else(|| {
                    OtomachiError::Encoding("GPU path: null NV12 texture".into())
                })?);
            }
            let mut conv = Self {
                video_device,
                video_ctx,
                manager,
                textures,
                next: 0,
                out_w,
                out_h,
                proc: None,
            };
            // Probes the formats now so an unsupported GPU is found at init.
            conv.ensure_processor(out_w, out_h)?;
            Ok(conv)
        }
    }

    /// Raw `IMFDXGIDeviceManager` for `MFT_MESSAGE_SET_D3D_MANAGER`.
    pub(crate) fn manager_param(&self) -> usize {
        self.manager.as_raw() as usize
    }

    fn ensure_processor(&mut self, in_w: u32, in_h: u32) -> Result<(), OtomachiError> {
        if self
            .proc
            .as_ref()
            .is_some_and(|p| p.in_w == in_w && p.in_h == in_h)
        {
            return Ok(());
        }
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: in_w,
            InputHeight: in_h,
            OutputFrameRate: rate,
            OutputWidth: self.out_w,
            OutputHeight: self.out_h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        // SAFETY: valid descriptors and COM objects; every call is checked.
        unsafe {
            let enumerator = self
                .video_device
                .CreateVideoProcessorEnumerator(&content)
                .map_err(|e| gpu_err("CreateVideoProcessorEnumerator", &e))?;
            let can_in = enumerator
                .CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM)
                .unwrap_or(0);
            let can_out = enumerator
                .CheckVideoProcessorFormat(DXGI_FORMAT_NV12)
                .unwrap_or(0);
            if can_in & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32 == 0
                || can_out & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32 == 0
            {
                return Err(OtomachiError::Encoding(
                    "GPU path: the video processor lacks BGRA input or NV12 output".into(),
                ));
            }
            let processor = self
                .video_device
                .CreateVideoProcessor(&enumerator, 0)
                .map_err(|e| gpu_err("CreateVideoProcessor", &e))?;
            let view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous:
                    windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
            };
            let mut views = Vec::with_capacity(self.textures.len());
            for tex in &self.textures {
                let mut view: Option<ID3D11VideoProcessorOutputView> = None;
                self.video_device
                    .CreateVideoProcessorOutputView(tex, &enumerator, &view_desc, Some(&mut view))
                    .map_err(|e| gpu_err("CreateVideoProcessorOutputView", &e))?;
                views.push(
                    view.ok_or_else(|| {
                        OtomachiError::Encoding("GPU path: null output view".into())
                    })?,
                );
            }
            // Fixed colour handling, matching the CPU path: full-range RGB in,
            // BT.709 limited-range YCbCr out; no driver "enhancements".
            self.video_ctx.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            self.video_ctx.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            self.video_ctx.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            self.video_ctx
                .VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let target = RECT {
                left: 0,
                top: 0,
                right: self.out_w as i32,
                bottom: self.out_h as i32,
            };
            self.video_ctx.VideoProcessorSetOutputTargetRect(
                &processor,
                true,
                Some(&raw const target),
            );
            self.video_ctx.VideoProcessorSetStreamDestRect(
                &processor,
                0,
                true,
                Some(&raw const target),
            );
            self.proc = Some(Processor {
                enumerator,
                processor,
                views,
                in_views: Vec::new(),
                in_w,
                in_h,
            });
        }
        Ok(())
    }

    /// Converts the top-left `w`x`h` region of `src` (BGRA, the even crop of
    /// the captured frame) into the next NV12 texture of the ring, scaled to
    /// the output size, and returns that texture. The GPU work is queued on the
    /// shared device, so it is ordered before whatever the MFT does with it.
    pub(crate) fn convert(
        &mut self,
        src: &ID3D11Texture2D,
        w: u32,
        h: u32,
    ) -> Result<ID3D11Texture2D, OtomachiError> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a valid out-pointer.
        unsafe { src.GetDesc(&mut desc) };
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || w == 0
            || h == 0
            || w > desc.Width
            || h > desc.Height
        {
            return Err(OtomachiError::Encoding(format!(
                "GPU path: unusable source {}x{} {:?} for crop {w}x{h}",
                desc.Width, desc.Height, desc.Format
            )));
        }
        self.ensure_processor(desc.Width, desc.Height)?;
        let slot = self.next;
        self.next = (self.next + 1) % self.textures.len();
        let Some(p) = self.proc.as_mut() else {
            return Err(OtomachiError::Encoding("GPU path: no processor".into()));
        };
        let crop = RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous:
                windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
        };
        // SAFETY: valid COM objects and descriptors; the stream's view is
        // released exactly once below (ManuallyDrop in the FFI struct).
        unsafe {
            let view = match p.in_views.iter().find(|(t, _)| t.as_raw() == src.as_raw()) {
                Some((_, v)) => v.clone(),
                None => {
                    let mut v: Option<ID3D11VideoProcessorInputView> = None;
                    self.video_device
                        .CreateVideoProcessorInputView(src, &p.enumerator, &in_desc, Some(&mut v))
                        .map_err(|e| gpu_err("CreateVideoProcessorInputView", &e))?;
                    let v = v.ok_or_else(|| {
                        OtomachiError::Encoding("GPU path: null input view".into())
                    })?;
                    if p.in_views.len() >= MAX_INPUT_VIEWS {
                        p.in_views.remove(0);
                    }
                    p.in_views.push((src.clone(), v.clone()));
                    v
                }
            };
            let view = Some(view);
            self.video_ctx.VideoProcessorSetStreamSourceRect(
                &p.processor,
                0,
                true,
                Some(&raw const crop),
            );
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(view),
                ..Default::default()
            };
            let res = self.video_ctx.VideoProcessorBlt(
                &p.processor,
                &p.views[slot],
                0,
                std::slice::from_ref(&stream),
            );
            drop(ManuallyDrop::into_inner(stream.pInputSurface));
            res.map_err(|e| gpu_err("VideoProcessorBlt", &e))?;
        }
        Ok(self.textures[slot].clone())
    }
}

/// NV12 bytes with the timestamps of the BGRA frame they came from. With the
/// two-slot readback ring this frame is one behind the current input.
pub(crate) struct Nv12Frame {
    pub(crate) nv12: Vec<u8>,
    pub(crate) pts_ns: i64,
    pub(crate) duration: Duration,
}

struct StagingSlot {
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
    pts_ns: i64,
    duration: Duration,
    pending: bool,
}

/// Reads a mapped NV12 staging texture into tightly packed CPU memory.
/// `Unmap` runs on every path after a successful `Map`.
fn read_nv12(
    ctx: &ID3D11DeviceContext,
    staging: &ID3D11Texture2D,
    out_w: u32,
    out_h: u32,
) -> Result<Vec<u8>, OtomachiError> {
    let (width, rows) = (out_w as usize, out_h as usize * 3 / 2);
    // SAFETY: `staging` is valid and the mapped memory covers `RowPitch * rows`;
    // it is unmapped before returning on every path after a successful Map.
    unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| gpu_err("Map(NV12 staging)", &e))?;
        let pitch = mapped.RowPitch as usize;
        let result = if mapped.pData.is_null() || pitch < width {
            Err(OtomachiError::Encoding(format!(
                "GPU path: bad NV12 staging map (pitch {pitch}, width {width})"
            )))
        } else {
            let all = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * rows);
            let mut packed = Vec::with_capacity(width * rows);
            for row in all.chunks_exact(pitch).take(rows) {
                packed.extend_from_slice(&row[..width]);
            }
            Ok(packed)
        };
        ctx.Unmap(staging, 0);
        result
    }
}

/// Converts BGRA to NV12 on the GPU for the synchronous software MFT. Two
/// staging textures alternate: frame N is converted and copied into one slot
/// while the previous frame is mapped out of the other, so the CPU does not
/// wait for the conversion it just queued. Returns the previous frame (with
/// its own timestamps), or `None` on the first frame.
pub(crate) struct Nv12Readback {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    converter: GpuConverter,
    staging: [Option<StagingSlot>; 2],
    /// Slot for the next `CopyResource`.
    next: usize,
}

impl Nv12Readback {
    pub(crate) fn new(
        device: &ID3D11Device,
        out_w: u32,
        out_h: u32,
    ) -> Result<Self, OtomachiError> {
        // SAFETY: plain query of the immediate context of a valid device.
        let ctx = unsafe { device.GetImmediateContext() }
            .map_err(|e| gpu_err("GetImmediateContext", &e))?;
        Ok(Self {
            device: device.clone(),
            ctx,
            converter: GpuConverter::new(device, out_w, out_h, SYNC_POOL_SIZE)?,
            staging: [None, None],
            next: 0,
        })
    }

    /// Leaves the ring empty (dropping any pending frame) and creates both
    /// staging textures for `out_w`x`out_h`.
    fn recreate_staging(&mut self, out_w: u32, out_h: u32) -> Result<(), OtomachiError> {
        self.staging = [None, None];
        self.next = 0;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: out_w,
            Height: out_h,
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
        for slot in &mut self.staging {
            let mut texture = None;
            // SAFETY: valid descriptor and out-pointer.
            unsafe {
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut texture))
                    .map_err(|e| gpu_err("CreateTexture2D(NV12 staging)", &e))?;
            }
            *slot = Some(StagingSlot {
                texture: texture.ok_or_else(|| {
                    OtomachiError::Encoding("GPU path: null NV12 staging texture".into())
                })?,
                width: out_w,
                height: out_h,
                pts_ns: 0,
                duration: Duration::ZERO,
                pending: false,
            });
        }
        Ok(())
    }

    /// Queues the even crop of `src` into the free staging slot and returns the
    /// NV12 of the previous frame, read back synchronously if it is ready.
    pub(crate) fn convert(
        &mut self,
        src: &ID3D11Texture2D,
        w: u32,
        h: u32,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Option<Nv12Frame>, OtomachiError> {
        let texture = self.converter.convert(src, w, h)?;
        let (out_w, out_h) = (self.converter.out_w, self.converter.out_h);
        // A size change discards the pending frame and rebuilds both slots.
        if self.staging.iter().any(|slot| {
            slot.as_ref()
                .is_none_or(|s| s.width != out_w || s.height != out_h)
        }) {
            self.recreate_staging(out_w, out_h)?;
        }
        let write = self.next;
        let read = (write + 1) % self.staging.len();
        let copy_to = self.staging[write]
            .as_ref()
            .ok_or_else(|| OtomachiError::Encoding("GPU path: missing staging texture".into()))?
            .texture
            .clone();
        // SAFETY: both textures are valid; work on the shared context is ordered.
        unsafe { self.ctx.CopyResource(&copy_to, &texture) };
        let slot = self.staging[write]
            .as_mut()
            .ok_or_else(|| OtomachiError::Encoding("GPU path: missing staging texture".into()))?;
        slot.pts_ns = pts_ns;
        slot.duration = duration;
        slot.pending = true;
        self.next = read;

        if !self.staging[read].as_ref().is_some_and(|slot| slot.pending) {
            return Ok(None);
        }
        let previous = self.staging[read].as_ref().expect("checked above");
        let nv12 = read_nv12(&self.ctx, &previous.texture, out_w, out_h)?;
        let frame = Nv12Frame {
            nv12,
            pts_ns: previous.pts_ns,
            duration: previous.duration,
        };
        self.staging[read].as_mut().expect("checked above").pending = false;
        Ok(Some(frame))
    }

    /// Reads the frame still waiting in the ring, with no new conversion queued.
    /// Used before draining so no input frame is lost.
    pub(crate) fn finish(&mut self) -> Result<Option<Nv12Frame>, OtomachiError> {
        let Some(index) = self
            .staging
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|s| s.pending))
        else {
            return Ok(None);
        };
        let (out_w, out_h) = (self.converter.out_w, self.converter.out_h);
        let texture = self.staging[index]
            .as_ref()
            .expect("found above")
            .texture
            .clone();
        let nv12 = read_nv12(&self.ctx, &texture, out_w, out_h)?;
        let slot = self.staging[index].as_mut().expect("found above");
        let frame = Nv12Frame {
            nv12,
            pts_ns: slot.pts_ns,
            duration: slot.duration,
        };
        slot.pending = false;
        self.next = 0;
        Ok(Some(frame))
    }

    /// Drops the pending frame without reading it. Used when the timeline is
    /// reset on pause: its old pts must not leak into the new timeline.
    pub(crate) fn discard_pending(&mut self) {
        for slot in self.staging.iter_mut().flatten() {
            slot.pending = false;
        }
        self.next = 0;
    }
}

/// Wraps an NV12 texture as an MF buffer with its length set (an MFT rejects a
/// DXGI buffer whose current length is zero).
pub(crate) fn surface_buffer(tex: &ID3D11Texture2D) -> Result<IMFMediaBuffer, OtomachiError> {
    // SAFETY: `tex` is a valid texture; the buffer keeps its own reference.
    unsafe {
        let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)
            .map_err(|e| gpu_err("MFCreateDXGISurfaceBuffer", &e))?;
        let len = buf
            .cast::<IMF2DBuffer>()
            .and_then(|b| b.GetContiguousLength())
            .map_err(|e| gpu_err("GetContiguousLength", &e))?;
        buf.SetCurrentLength(len)
            .map_err(|e| gpu_err("SetCurrentLength", &e))?;
        Ok(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bgra_to_nv12;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA,
        D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11DeviceContext,
    };

    fn device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
        let (mut dev, mut ctx) = (None, None);
        // SAFETY: out-pointers reference live locals.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        }
        .ok()?;
        Some((dev?, ctx?))
    }

    /// Upload tightly packed BGRA into a shader-resource/render-target texture.
    fn bgra_texture(
        dev: &ID3D11Device,
        bgra: &[u8],
        w: usize,
        h: usize,
    ) -> Option<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w as u32,
            Height: h as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bgra.as_ptr().cast(),
            SysMemPitch: (w * 4) as u32,
            SysMemSlicePitch: 0,
        };
        let mut tex = None;
        // SAFETY: valid descriptor/data; `bgra` outlives the call.
        unsafe { dev.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }.ok()?;
        tex
    }

    /// Four flat quadrants (red, green, blue, grey) of `size`x`size` BGRA.
    fn quadrants(size: usize) -> Vec<u8> {
        let colors = [
            [0u8, 0, 255, 255],
            [0, 255, 0, 255],
            [255, 0, 0, 255],
            [128, 128, 128, 255],
        ];
        let mut v = Vec::with_capacity(size * size * 4);
        for y in 0..size {
            for x in 0..size {
                v.extend_from_slice(
                    &colors[usize::from(y >= size / 2) * 2 + usize::from(x >= size / 2)],
                );
            }
        }
        v
    }

    /// Runs the converter on `bgra` (`src`x`src`) to `out`x`out` and returns
    /// the NV12 bytes as read back from the GPU, tightly packed.
    fn gpu_nv12(src: usize, out: usize, bgra: &[u8]) -> Option<Vec<u8>> {
        let (dev, ctx) = device()?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: src as u32,
            Height: src as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bgra.as_ptr().cast(),
            SysMemPitch: (src * 4) as u32,
            SysMemSlicePitch: 0,
        };
        let mut tex = None;
        // SAFETY: valid descriptor/data; `bgra` outlives the call.
        unsafe { dev.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }.ok()?;
        let mut conv = GpuConverter::new(&dev, out as u32, out as u32, POOL_SIZE).ok()?;
        let nv12 = conv
            .convert(&tex?, src as u32, src as u32)
            .expect("convert");
        read_nv12(&dev, &ctx, &nv12, out)
    }

    /// Reads an NV12 texture back into tightly packed CPU bytes.
    fn read_nv12(
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        nv12: &ID3D11Texture2D,
        out: usize,
    ) -> Option<Vec<u8>> {
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: out as u32,
            Height: out as u32,
            MipLevels: 1,
            ArraySize: 1,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            MiscFlags: 0,
        };
        let mut staging = None;
        // SAFETY: valid descriptor; the mapped memory covers RowPitch * height * 3/2.
        unsafe {
            dev.CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .ok()?;
            let staging = staging?;
            ctx.CopyResource(&staging, nv12);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
            let pitch = m.RowPitch as usize;
            let all = std::slice::from_raw_parts(m.pData.cast::<u8>(), pitch * out * 3 / 2);
            let mut packed = Vec::with_capacity(out * out * 3 / 2);
            for row in 0..out * 3 / 2 {
                packed.extend_from_slice(&all[row * pitch..row * pitch + out]);
            }
            ctx.Unmap(&staging, 0);
            Some(packed)
        }
    }

    fn assert_close(gpu: &[u8], cpu: &[u8], size: usize, tol: i32) {
        // Sample the middle of each quadrant: flat colour, no edge filtering.
        for (qx, qy) in [(1, 1), (3, 1), (1, 3), (3, 3)] {
            let (x, y) = (qx * size / 4, qy * size / 4);
            let ys = [y * size + x];
            let uv = size * size + (y / 2) * size + (x & !1);
            for i in ys.into_iter().chain([uv, uv + 1]) {
                let d = (i32::from(gpu[i]) - i32::from(cpu[i])).abs();
                assert!(
                    d <= tol,
                    "byte {i} (quadrant {qx},{qy}): gpu {} vs cpu {}",
                    gpu[i],
                    cpu[i]
                );
            }
        }
    }

    #[test]
    fn video_processor_matches_cpu_conversion_709_limited() {
        let size = 64;
        let bgra = quadrants(size);
        let Some(gpu) = gpu_nv12(size, size, &bgra) else {
            eprintln!("skipped: no D3D11 video processor");
            return;
        };
        assert_close(&gpu, &bgra_to_nv12(&bgra, size, size), size, 4);
    }

    #[test]
    fn video_processor_scales_and_keeps_colours() {
        let (src, out) = (128, 64);
        let bgra = quadrants(src);
        let Some(gpu) = gpu_nv12(src, out, &bgra) else {
            eprintln!("skipped: no D3D11 video processor");
            return;
        };
        assert_close(&gpu, &bgra_to_nv12(&quadrants(out), out, out), out, 4);
    }

    #[test]
    fn sync_ring_converts_many_frames_without_corruption() {
        let size = 64;
        let Some((dev, ctx)) = device() else {
            eprintln!("SKIP: no D3D11 device");
            return;
        };
        let bgra = quadrants(size);
        let Some(tex) = bgra_texture(&dev, &bgra, size, size) else {
            eprintln!("SKIP: cannot upload the BGRA texture");
            return;
        };
        let Ok(mut conv) = GpuConverter::new(&dev, size as u32, size as u32, SYNC_POOL_SIZE) else {
            eprintln!("SKIP: no D3D11 video processor");
            return;
        };
        let expected = bgra_to_nv12(&bgra, size, size);
        // Reuses the single texture of the NVENC/readback ring many times.
        for i in 0..(3 * SYNC_POOL_SIZE + 3) {
            let nv12 = conv
                .convert(&tex, size as u32, size as u32)
                .expect("convert");
            let Some(packed) = read_nv12(&dev, &ctx, &nv12, size) else {
                eprintln!("SKIP: cannot read the NV12 texture (frame {i})");
                return;
            };
            assert_close(&packed, &expected, size, 4);
        }
    }

    #[test]
    fn input_views_are_cached_per_texture() {
        let size = 64;
        let Some((dev, _ctx)) = device() else {
            eprintln!("SKIP: no D3D11 device");
            return;
        };
        let bgra = quadrants(size);
        let (Some(a), Some(b)) = (
            bgra_texture(&dev, &bgra, size, size),
            bgra_texture(&dev, &bgra, size, size),
        ) else {
            eprintln!("SKIP: cannot upload the BGRA texture");
            return;
        };
        let Ok(mut conv) = GpuConverter::new(&dev, size as u32, size as u32, POOL_SIZE) else {
            eprintln!("SKIP: no D3D11 video processor");
            return;
        };
        let cached = |c: &GpuConverter| c.proc.as_ref().map_or(0, |p| p.in_views.len());
        for i in 0..10 {
            let t = if i % 2 == 0 { &a } else { &b };
            conv.convert(t, size as u32, size as u32).expect("convert");
        }
        assert_eq!(cached(&conv), 2);
    }

    #[test]
    fn hardware_mft_encodes_gpu_textures_without_cpu_conversion() {
        let _hw = crate::hw_lock();
        use crate::{EncoderSettings, MfVideoEncoder};
        use std::time::Duration;
        let Some((dev, _ctx)) = device() else {
            eprintln!("skipped: no D3D11 device");
            return;
        };
        let (w, h) = (1280usize, 720usize);
        let bgra = quadrants(w);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w as u32,
            Height: w as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bgra.as_ptr().cast(),
            SysMemPitch: (w * 4) as u32,
            SysMemSlicePitch: 0,
        };
        let mut tex = None;
        // SAFETY: valid descriptor/data; `bgra` outlives the call.
        unsafe { dev.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }.expect("texture");
        let tex = tex.expect("texture");
        let settings = EncoderSettings {
            width: w as u32,
            height: h as u32,
            fps: 60,
            bitrate_kbps: 8000,
            gop_frames: 60,
            codec: otomachi_common::Codec::H264,
        };
        let Ok(mut enc) = MfVideoEncoder::with_gpu_device(settings, true, Some(dev)) else {
            eprintln!("skipped: no encoder");
            return;
        };
        if !enc.gpu_active() {
            eprintln!(
                "skipped: encoder did not take the GPU path ({})",
                enc.backend_name()
            );
            return;
        }
        let step = Duration::from_nanos(1_000_000_000 / 60);
        let mut packets = Vec::new();
        // More frames than the NV12 ring, so texture reuse is exercised.
        for i in 0..(3 * POOL_SIZE) {
            let pts = i64::try_from(step.as_nanos() * i as u128).expect("pts");
            packets.extend(
                enc.encode_gpu(&tex, w as u32, h as u32, pts, step)
                    .expect("encode_gpu"),
            );
        }
        packets.extend(enc.drain_sync().expect("drain"));
        assert_eq!(packets.len(), 3 * POOL_SIZE);
        assert!(packets[0].is_keyframe);
    }

    #[test]
    fn software_nv12_readback_matches_cpu_conversion() {
        let size = 64;
        let Some((dev, _ctx)) = device() else {
            eprintln!("SKIP: no D3D11 device");
            return;
        };
        let bgra = quadrants(size);
        let Some(tex) = bgra_texture(&dev, &bgra, size, size) else {
            eprintln!("SKIP: cannot upload the BGRA texture");
            return;
        };
        let mut reader = match Nv12Readback::new(&dev, size as u32, size as u32) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("SKIP: no D3D11 video processor: {e}");
                return;
            }
        };
        let step = Duration::from_nanos(1_000_000_000 / 60);
        let step_ns = i64::try_from(step.as_nanos()).expect("pts");
        let first = reader
            .convert(&tex, size as u32, size as u32, 0, step)
            .expect("convert");
        assert!(first.is_none(), "the first frame stays in the ring");
        let second = reader
            .convert(&tex, size as u32, size as u32, step_ns, step)
            .expect("second convert")
            .expect("previous frame");
        assert_eq!(second.pts_ns, 0, "the returned frame is one behind");
        assert_eq!(second.duration, step);
        assert_eq!(second.nv12.len(), size * size * 3 / 2);
        assert_close(&second.nv12, &bgra_to_nv12(&bgra, size, size), size, 4);
        // A third frame reuses the staging slot instead of recreating it.
        let third = reader
            .convert(&tex, size as u32, size as u32, 2 * step_ns, step)
            .expect("third convert")
            .expect("previous frame");
        assert_eq!(third.pts_ns, step_ns);
        assert_eq!(third.nv12, second.nv12);
    }

    #[test]
    fn readback_survives_more_frames_than_the_nv12_ring() {
        let size = 64;
        let Some((dev, _ctx)) = device() else {
            eprintln!("SKIP: no D3D11 device");
            return;
        };
        let bgra = quadrants(size);
        let Some(tex) = bgra_texture(&dev, &bgra, size, size) else {
            eprintln!("SKIP: cannot upload the BGRA texture");
            return;
        };
        let Ok(mut reader) = Nv12Readback::new(&dev, size as u32, size as u32) else {
            eprintln!("SKIP: no D3D11 video processor");
            return;
        };
        let frames = 3 * SYNC_POOL_SIZE + 3;
        let step = Duration::from_nanos(1_000_000_000 / 60);
        let step_ns = i64::try_from(step.as_nanos()).expect("pts");
        let expected = bgra_to_nv12(&bgra, size, size);
        let mut delivered = 0;
        for i in 0..frames {
            let pts = i as i64 * step_ns;
            if let Some(frame) = reader
                .convert(&tex, size as u32, size as u32, pts, step)
                .expect("convert")
            {
                assert_eq!(frame.pts_ns, pts - step_ns, "frames stay in order");
                assert_close(&frame.nv12, &expected, size, 4);
                delivered += 1;
            }
        }
        if let Some(frame) = reader.finish().expect("finish") {
            assert_eq!(frame.pts_ns, (frames as i64 - 1) * step_ns);
            assert_close(&frame.nv12, &expected, size, 4);
            delivered += 1;
        }
        assert_eq!(delivered, frames, "no frame is lost after reusing the ring");
    }

    #[test]
    fn software_encoder_encodes_gpu_texture_via_nv12_readback() {
        let _hw = crate::hw_lock();
        use crate::{EncoderChoice, EncoderSettings, MfVideoEncoder};
        let Some((dev, _ctx)) = device() else {
            eprintln!("SKIP: no D3D11 device");
            return;
        };
        let (w, h) = (640usize, 360usize);
        let Some(tex) = bgra_texture(&dev, &quadrants(w), w, w) else {
            eprintln!("SKIP: cannot upload the BGRA texture");
            return;
        };
        let settings = EncoderSettings {
            width: w as u32,
            height: h as u32,
            fps: 60,
            bitrate_kbps: 2000,
            gop_frames: 60,
            codec: otomachi_common::Codec::H264,
        };
        let Ok(mut enc) =
            MfVideoEncoder::with_choice(settings, false, Some(dev), EncoderChoice::Software)
        else {
            eprintln!("SKIP: no software H.264 MFT");
            return;
        };
        eprintln!("backend: {}", enc.backend_name());
        if !enc.gpu_active() {
            eprintln!("SKIP: software GPU NV12 path unavailable");
            return;
        }
        assert!(!enc.is_hardware());
        // MF timestamps use 100 ns ticks; align inputs to compare them exactly.
        let step = Duration::from_nanos(1_000_000_000 / 60 / 100 * 100);
        let step_ns = i64::try_from(step.as_nanos()).expect("pts");
        let mut packets = Vec::new();
        let mut expected_pts = Vec::new();
        for i in 0..3 {
            let pts = step_ns * i;
            expected_pts.push(pts);
            packets.extend(
                enc.encode_gpu(&tex, w as u32, h as u32, pts, step)
                    .expect("encode_gpu"),
            );
        }
        assert_eq!(packets.len(), 2, "one frame stays in the readback ring");
        packets.extend(enc.drain_sync().expect("drain"));
        assert_eq!(packets.len(), 3, "drain must not lose the pending frame");
        let actual_pts: Vec<i64> = packets.iter().map(|p| p.pts_ns).collect();
        assert_eq!(actual_pts, expected_pts);
        assert!(actual_pts.windows(2).all(|w| w[0] < w[1]));
        assert!(packets[0].is_keyframe);
    }

    #[test]
    fn software_nv12_single_frame_drain_emits_one_packet() {
        let _hw = crate::hw_lock();
        use crate::{EncoderChoice, EncoderSettings, MfVideoEncoder};
        let Some((dev, _ctx)) = device() else {
            eprintln!("SKIP: no D3D11 device");
            return;
        };
        let (w, h) = (640usize, 360usize);
        let Some(tex) = bgra_texture(&dev, &quadrants(w), w, w) else {
            eprintln!("SKIP: cannot upload the BGRA texture");
            return;
        };
        let settings = EncoderSettings {
            width: w as u32,
            height: h as u32,
            fps: 60,
            bitrate_kbps: 2000,
            gop_frames: 60,
            codec: otomachi_common::Codec::H264,
        };
        let Ok(mut enc) =
            MfVideoEncoder::with_choice(settings, false, Some(dev), EncoderChoice::Software)
        else {
            eprintln!("SKIP: no software H.264 MFT");
            return;
        };
        if !enc.gpu_active() {
            eprintln!("SKIP: software GPU NV12 path unavailable");
            return;
        }
        // MF timestamps use 100 ns ticks; align inputs to compare them exactly.
        let step = Duration::from_nanos(1_000_000_000 / 60 / 100 * 100);
        let pts = 123_456_700;
        let packets = enc
            .encode_gpu(&tex, w as u32, h as u32, pts, step)
            .expect("encode_gpu");
        assert!(packets.is_empty(), "the only frame is pending");
        let packets = enc.drain_sync().expect("drain");
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].pts_ns, pts);
        assert_eq!(packets[0].duration, step);
        assert!(packets[0].is_keyframe);
    }

    fn noise_bgra(w: usize, h: usize, mut seed: u32) -> Vec<u8> {
        (0..w * h * 4)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if i % 4 == 3 { 255 } else { (seed >> 24) as u8 }
            })
            .collect()
    }

    /// GPU conversion + NV12 readback, to compare with the CPU benches in
    /// `lib.rs` (run with `--release --ignored --nocapture`).
    #[test]
    #[ignore = "benchmark: run in --release with --nocapture"]
    fn bench_gpu_nv12_readback() {
        let Some((dev, _ctx)) = device() else {
            eprintln!("SKIP: no D3D11 device");
            return;
        };
        for (sw, sh, dw, dh) in [
            (1920usize, 1080usize, 1920usize, 1080usize),
            (2560, 1440, 1920, 1080),
        ] {
            let src = noise_bgra(sw, sh, 0x9E37_79B9);
            let Some(tex) = bgra_texture(&dev, &src, sw, sh) else {
                eprintln!("SKIP: cannot upload the BGRA texture");
                return;
            };
            let Ok(mut reader) = Nv12Readback::new(&dev, dw as u32, dh as u32) else {
                eprintln!("SKIP: no D3D11 video processor");
                return;
            };
            let step = Duration::from_nanos(1_000_000_000 / 60);
            let step_ns = i64::try_from(step.as_nanos()).expect("pts");
            // Fill the ring: every measured iteration maps the previous frame.
            for _ in 0..5 {
                std::hint::black_box(
                    reader
                        .convert(&tex, sw as u32, sh as u32, step_ns, step)
                        .expect("convert"),
                );
            }
            let iterations = 60u32;
            let start = std::time::Instant::now();
            for _ in 0..iterations {
                std::hint::black_box(
                    reader
                        .convert(&tex, sw as u32, sh as u32, step_ns, step)
                        .expect("convert"),
                );
            }
            eprintln!(
                "gpu NV12 readback (2-slot ring) {sw}x{sh} -> {dw}x{dh}: {:.3} ms/frame ({iterations} iterations)",
                (start.elapsed() / iterations).as_secs_f64() * 1000.0
            );
        }
    }
}
