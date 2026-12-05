//! BGRA to NV12 with `ID3D11VideoProcessor` (BT.709, limited range, like the
//! CPU conversion), cropping to even size and scaling in the same pass.

use otomachi_common::OtomachiError;
use std::mem::ManuallyDrop;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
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
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager};
use windows::core::Interface;

use super::{POOL_SIZE, gpu_err};

/// Video processor sized for one input size, with an output view per ring slot.
struct Processor {
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    views: [Option<ID3D11VideoProcessorOutputView>; POOL_SIZE],
    in_w: u32,
    in_h: u32,
}

/// An `IMFDXGIDeviceManager` sharing `device` with the MFT.
fn device_manager(device: &ID3D11Device) -> Result<IMFDXGIDeviceManager, OtomachiError> {
    let mut token = 0u32;
    let mut manager: Option<IMFDXGIDeviceManager> = None;
    // SAFETY: out-pointers reference live locals.
    unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }
        .map_err(|e| gpu_err("MFCreateDXGIDeviceManager", &e))?;
    let manager = manager
        .ok_or_else(|| OtomachiError::Encoding("GPU path: null IMFDXGIDeviceManager".into()))?;
    // SAFETY: the manager keeps its own reference to the device.
    unsafe { manager.ResetDevice(device, token) }.map_err(|e| gpu_err("ResetDevice", &e))?;
    Ok(manager)
}

/// Allocates one NV12 surface when all previously used slots are busy.
fn nv12_texture(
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
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture: Option<ID3D11Texture2D> = None;
    // SAFETY: valid descriptor and out-pointer.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .map_err(|e| gpu_err("CreateTexture2D(NV12)", &e))?;
    texture.ok_or_else(|| OtomachiError::Encoding("GPU path: null NV12 texture".into()))
}

pub(super) struct GpuConverter {
    device: ID3D11Device,
    video_device: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext1,
    manager: IMFDXGIDeviceManager,
    textures: [Option<ID3D11Texture2D>; POOL_SIZE],
    out_w: u32,
    out_h: u32,
    proc: Option<Processor>,
}

impl GpuConverter {
    /// Builds the converter and its NV12 ring for `out_w`x`out_h`. Fails when
    /// the device cannot do BGRA to NV12 with the video processor.
    pub(crate) fn new(
        device: &ID3D11Device,
        out_w: u32,
        out_h: u32,
    ) -> Result<Self, OtomachiError> {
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

        let mut conv = Self {
            device: device.clone(),
            video_device,
            video_ctx,
            manager: device_manager(device)?,
            textures: [const { None }; POOL_SIZE],
            out_w,
            out_h,
            proc: None,
        };
        // Probes the formats now so an unsupported GPU is found at init.
        conv.ensure_processor(out_w, out_h)?;
        conv.ensure_slot(0)?;
        Ok(conv)
    }

    /// Raw `IMFDXGIDeviceManager` for `MFT_MESSAGE_SET_D3D_MANAGER`.
    pub(crate) fn manager_param(&self) -> usize {
        self.manager.as_raw() as usize
    }

    pub(crate) fn flush(&self) {
        let context: windows::core::Result<ID3D11DeviceContext> = self.video_ctx.cast();
        if let Ok(context) = context {
            // SAFETY: flushing a live immediate context has no preconditions.
            unsafe { context.Flush() };
        }
    }

    #[cfg(test)]
    pub(super) fn texture_count(&self) -> usize {
        self.textures.iter().flatten().count()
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
        let enumerator = self.enumerator(&content)?;
        // SAFETY: the enumerator was created by this video device.
        let processor = unsafe { self.video_device.CreateVideoProcessor(&enumerator, 0) }
            .map_err(|e| gpu_err("CreateVideoProcessor", &e))?;
        self.fix_processing(&processor);
        self.proc = Some(Processor {
            enumerator,
            processor,
            views: [const { None }; POOL_SIZE],
            in_w,
            in_h,
        });
        Ok(())
    }

    /// A processor enumerator for `content`, checked to take BGRA and write NV12.
    fn enumerator(
        &self,
        content: &D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    ) -> Result<ID3D11VideoProcessorEnumerator, OtomachiError> {
        // SAFETY: valid descriptor.
        let enumerator = unsafe { self.video_device.CreateVideoProcessorEnumerator(content) }
            .map_err(|e| gpu_err("CreateVideoProcessorEnumerator", &e))?;
        let supports = |format, flag: u32| {
            // SAFETY: format query on a live enumerator.
            unsafe { enumerator.CheckVideoProcessorFormat(format) }.unwrap_or(0) & flag != 0
        };
        let input = D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32;
        let output = D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32;
        if !supports(DXGI_FORMAT_B8G8R8A8_UNORM, input) || !supports(DXGI_FORMAT_NV12, output) {
            return Err(OtomachiError::Encoding(
                "GPU path: the video processor lacks BGRA input or NV12 output".into(),
            ));
        }
        Ok(enumerator)
    }

    /// A surface persists across processor rebuilds; its view belongs to the current processor.
    fn ensure_slot(&mut self, slot: usize) -> Result<(), OtomachiError> {
        let processor = self
            .proc
            .as_mut()
            .ok_or_else(|| OtomachiError::Encoding("GPU path: no processor".into()))?;
        if processor.views[slot].is_some() {
            return Ok(());
        }
        if self.textures[slot].is_none() {
            self.textures[slot] = Some(nv12_texture(&self.device, self.out_w, self.out_h)?);
        }
        let texture = self.textures[slot]
            .as_ref()
            .ok_or_else(|| OtomachiError::Encoding("GPU path: no NV12 texture".into()))?;
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous:
                windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
        };
        let mut view = None;
        // SAFETY: the texture and enumerator belong to this device.
        unsafe {
            self.video_device.CreateVideoProcessorOutputView(
                texture,
                &processor.enumerator,
                &desc,
                Some(&mut view),
            )
        }
        .map_err(|e| gpu_err("CreateVideoProcessorOutputView", &e))?;
        processor.views[slot] =
            Some(view.ok_or_else(|| OtomachiError::Encoding("GPU path: null output view".into()))?);
        Ok(())
    }

    /// Fixed colour handling, matching the CPU path: full-range RGB in, BT.709
    /// limited-range YCbCr out, the whole output, no driver "enhancements".
    fn fix_processing(&self, processor: &ID3D11VideoProcessor) {
        let context = &self.video_ctx;
        let target = RECT {
            left: 0,
            top: 0,
            right: self.out_w as i32,
            bottom: self.out_h as i32,
        };
        // SAFETY: plain state setters on a processor of this device.
        unsafe {
            context.VideoProcessorSetStreamColorSpace1(
                processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
        }
        // SAFETY: as above.
        unsafe {
            context.VideoProcessorSetOutputColorSpace1(
                processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
        }
        // SAFETY: as above.
        unsafe {
            context.VideoProcessorSetStreamFrameFormat(
                processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
        }
        // SAFETY: as above.
        unsafe { context.VideoProcessorSetStreamAutoProcessingMode(processor, 0, false) };
        // SAFETY: `target` outlives the call.
        unsafe {
            context.VideoProcessorSetOutputTargetRect(processor, true, Some(&raw const target));
        }
        // SAFETY: `target` outlives the call.
        unsafe {
            context.VideoProcessorSetStreamDestRect(processor, 0, true, Some(&raw const target));
        }
    }

    /// Converts the top-left `w`x`h` region of `src` (BGRA, the even crop of
    /// the captured frame) into NV12 texture `slot` of the pool, scaled to the
    /// output size, and returns that texture. The GPU work is queued on the
    /// shared device, so it is ordered before whatever the MFT does with it.
    /// The caller owns `slot`: nobody else may be reading that texture.
    pub(crate) fn convert(
        &mut self,
        src: &ID3D11Texture2D,
        w: u32,
        h: u32,
        slot: usize,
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
        self.ensure_slot(slot)?;
        let (Some(p), Some(texture)) = (self.proc.as_ref(), self.textures[slot].as_ref()) else {
            return Err(OtomachiError::Encoding(
                "GPU path: output slot is missing".into(),
            ));
        };
        let output_view = p.views[slot]
            .as_ref()
            .ok_or_else(|| OtomachiError::Encoding("GPU path: null output view".into()))?;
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
        let mut view: Option<ID3D11VideoProcessorInputView> = None;
        // SAFETY: valid objects and descriptor.
        unsafe {
            self.video_device.CreateVideoProcessorInputView(
                src,
                &p.enumerator,
                &in_desc,
                Some(&mut view),
            )
        }
        .map_err(|e| gpu_err("CreateVideoProcessorInputView", &e))?;
        // SAFETY: `crop` outlives the call.
        unsafe {
            self.video_ctx.VideoProcessorSetStreamSourceRect(
                &p.processor,
                0,
                true,
                Some(&raw const crop),
            );
        }
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(view),
            ..Default::default()
        };
        // SAFETY: the output view and the stream's input view are valid.
        let blt = unsafe {
            self.video_ctx.VideoProcessorBlt(
                &p.processor,
                output_view,
                0,
                std::slice::from_ref(&stream),
            )
        };
        // Releases the input view exactly once (the FFI struct does not drop it).
        drop(ManuallyDrop::into_inner(stream.pInputSurface));
        blt.map_err(|e| gpu_err("VideoProcessorBlt", &e))?;
        Ok(texture.clone())
    }
}
