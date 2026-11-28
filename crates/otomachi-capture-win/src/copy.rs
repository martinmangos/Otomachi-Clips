//! Copying captured frames: GPU to GPU for the encoder, or to CPU memory.

use super::*;

impl WgcCapture {
    /// Copies the frame's texture into a tightly packed BGRA buffer, reusing
    /// `buf`'s allocation when given. Returns `(width, height, pixels, copy_time)`.
    pub(super) fn copy_frame(
        s: &mut Session,
        frame: &Direct3D11CaptureFrame,
        buf: Option<Vec<u8>>,
    ) -> Result<(u32, u32, Vec<u8>, Duration), OtomachiError> {
        let texture = Self::frame_texture(frame)?;
        Self::copy_texture(s, &texture, buf)
    }

    pub(super) fn frame_texture(
        frame: &Direct3D11CaptureFrame,
    ) -> Result<ID3D11Texture2D, OtomachiError> {
        let surface = frame.Surface().map_err(|e| cap_err("frame surface", e))?;
        let access: IDirect3DDxgiInterfaceAccess = surface
            .cast()
            .map_err(|e| cap_err("cast IDirect3DDxgiInterfaceAccess", e))?;
        // SAFETY: the surface is backed by an ID3D11Texture2D.
        unsafe { access.GetInterface() }.map_err(|e| cap_err("GetInterface<ID3D11Texture2D>", e))
    }

    /// GPU mode: copies the frame texture into the session's shader-readable
    /// slot (no CPU involved, no wait for the GPU).
    pub(super) fn copy_to_slot(
        s: &mut Session,
        frame: &Direct3D11CaptureFrame,
    ) -> Result<(u32, u32), OtomachiError> {
        let texture = Self::frame_texture(frame)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a valid out-pointer.
        unsafe { texture.GetDesc(&mut desc) };
        let (w, h) = (desc.Width, desc.Height);
        if w == 0 || h == 0 {
            return Err(cap_err("frame", format!("empty texture {w}x{h}")));
        }
        // The texture holding the last frame becomes the previous one; the new
        // frame is written over the one before that.
        std::mem::swap(&mut s.gpu_slot, &mut s.gpu_prev);
        if s.gpu_slot
            .as_ref()
            .is_none_or(|g| g.width != w || g.height != h)
        {
            let sd = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                ..desc
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            // SAFETY: valid descriptor and out-pointer.
            unsafe { s.d3d_device.CreateTexture2D(&sd, None, Some(&mut tex)) }
                .map_err(|e| cap_err("CreateTexture2D(gpu slot)", e))?;
            let texture = tex.ok_or_else(|| cap_err("CreateTexture2D", "null texture"))?;
            s.gpu_slot = Some(GpuSlot {
                texture,
                width: w,
                height: h,
            });
        }
        if let Some(g) = &s.gpu_slot {
            // SAFETY: both textures are valid and share size/format.
            unsafe { s.context.CopyResource(&g.texture, &texture) };
        }
        Ok((w, h))
    }

    /// Reads `texture` into a tightly packed BGRA buffer through the staging texture.
    pub(super) fn copy_texture(
        s: &mut Session,
        texture: &ID3D11Texture2D,
        buf: Option<Vec<u8>>,
    ) -> Result<(u32, u32, Vec<u8>, Duration), OtomachiError> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a valid out-pointer.
        unsafe { texture.GetDesc(&mut desc) };
        let (w, h) = (desc.Width, desc.Height);
        if w == 0 || h == 0 {
            return Err(cap_err("frame", format!("empty texture {w}x{h}")));
        }

        // The staging texture is only recreated when the size changes.
        let recreate = s
            .staging
            .as_ref()
            .is_none_or(|st| st.width != w || st.height != h);
        if recreate {
            let sd = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            // SAFETY: valid descriptor and out-pointer.
            unsafe { s.d3d_device.CreateTexture2D(&sd, None, Some(&mut tex)) }
                .map_err(|e| cap_err("CreateTexture2D(staging)", e))?;
            let texture = tex.ok_or_else(|| cap_err("CreateTexture2D", "null texture"))?;
            s.staging = Some(Staging {
                texture,
                width: w,
                height: h,
            });
        }
        let staging = s
            .staging
            .as_ref()
            .ok_or_else(|| cap_err("staging", "missing after creation"))?;

        let started = Instant::now();
        let row = w as usize * 4;
        let rows = h as usize;
        let mut data = buf.unwrap_or_default();
        data.clear();
        data.resize(row * rows, 0);
        // SAFETY: both textures are valid and share size and format.
        unsafe { s.context.CopyResource(&staging.texture, texture) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the staging texture allows CPU reads; unmapped below on every
        // path after a successful Map.
        unsafe {
            s.context
                .Map(&staging.texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(|e| cap_err("Map", e))?;
        let pitch = mapped.RowPitch as usize;
        // SAFETY: the mapping holds at least RowPitch * Height readable bytes
        // until Unmap.
        let src = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, pitch * rows) };
        let copied = copy_pitched_rows(src, pitch, row, rows, &mut data);
        // SAFETY: balances the Map above; `src` is not used afterwards.
        unsafe { s.context.Unmap(&staging.texture, 0) };
        copied?;
        Ok((w, h, data, started.elapsed()))
    }
}

/// Copies `h` rows of `row` bytes from a mapped staging buffer, where consecutive
/// rows are `pitch` bytes apart (`D3D11_MAPPED_SUBRESOURCE::RowPitch`), into the
/// tightly packed `dst` (`dst.len() == row * h`).
///
/// `pitch` is usually larger than `row`, and `row` is `width * 4`, which need not
/// be aligned for odd widths. Only the bytes of each row are copied; the padding
/// is skipped.
pub(super) fn copy_pitched_rows(
    src: &[u8],
    pitch: usize,
    row: usize,
    h: usize,
    dst: &mut [u8],
) -> Result<(), OtomachiError> {
    if dst.len() != row * h || pitch < row {
        return Err(cap_err(
            "copy rows",
            format!(
                "bad layout: row {row}, pitch {pitch}, h {h}, dst {} bytes",
                dst.len()
            ),
        ));
    }
    if dst.is_empty() {
        return Ok(());
    }
    // The last row only needs `row` bytes, not a full pitch.
    let needed = pitch * (h - 1) + row;
    if src.len() < needed {
        return Err(cap_err(
            "copy rows",
            format!("source too short: {} < {needed} bytes", src.len()),
        ));
    }
    if pitch == row {
        dst.copy_from_slice(&src[..row * h]);
    } else {
        for (d, s) in dst.chunks_exact_mut(row).zip(src.chunks(pitch)) {
            d.copy_from_slice(&s[..row]);
        }
    }
    Ok(())
}
