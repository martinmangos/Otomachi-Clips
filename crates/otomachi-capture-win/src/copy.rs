//! Captured frames: kept on the GPU for the encoder, or copied to CPU memory.

use super::*;

/// Counters for the GPU → CPU copy path (`CopyResource` + `Map` + row copy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyStats {
    /// Frames copied since the capture was created.
    pub frames: u64,
    /// Total time spent copying those frames. `Map` waits for the GPU, so this
    /// is the real per-frame cost seen by the pipeline.
    pub total: Duration,
}

impl CopyStats {
    /// Mean copy time per frame, or zero when no frame was copied yet.
    #[must_use]
    pub fn average(&self) -> Duration {
        match u32::try_from(self.frames) {
            Ok(n) if n > 0 => self.total / n,
            _ => Duration::ZERO,
        }
    }
}

struct MappedTexture<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
}

impl Drop for MappedTexture<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard is created only after a successful map of subresource zero.
        unsafe { self.context.Unmap(self.texture, 0) };
    }
}

impl WgcCapture {
    /// Reads the newest GPU-mode frame as tightly packed BGRA when a consumer
    /// needs to own all its pixels.
    ///
    /// # Errors
    /// When there is no GPU frame or the copy fails.
    pub fn read_gpu_frame(&mut self) -> Result<(Vec<u8>, u32, u32), OtomachiError> {
        let (session, texture) = self.gpu_readback_source()?;
        let (w, h, data, _) = Self::copy_texture(session, &texture, None)?;
        Ok((data, w, h))
    }

    /// Visits the newest GPU-mode frame as BGRA with its original row pitch.
    /// The mapping is valid only during `read`, which receives bytes, width,
    /// height and the distance in bytes between rows. The final row may end
    /// immediately after its last pixel.
    ///
    /// # Errors
    /// When there is no GPU frame or the readback fails.
    pub fn with_gpu_frame_bytes<T>(
        &mut self,
        read: impl FnOnce(&[u8], u32, u32, usize) -> T,
    ) -> Result<T, OtomachiError> {
        let (session, texture) = self.gpu_readback_source()?;
        let staging = prepare_staging(&session.d3d_device, &mut session.staging, &texture)?;
        with_texture_bytes(&session.context, staging, &texture, read)
    }

    fn gpu_readback_source(&mut self) -> Result<(&mut Session, ID3D11Texture2D), OtomachiError> {
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| cap_err("GPU readback", "capture not started"))?;
        let texture = session
            .gpu_slot
            .as_ref()
            .map(|slot| slot.texture.clone())
            .ok_or_else(|| cap_err("GPU readback", "no GPU frame yet"))?;
        Ok((session, texture))
    }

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

    /// GPU mode: keeps `frame` itself, open, as the newest slot; its texture is
    /// read directly, with no copy. The frame before it becomes the previous
    /// one, and the one before that goes back to Windows.
    pub(super) fn keep_in_slot(
        s: &mut Session,
        frame: Direct3D11CaptureFrame,
    ) -> Result<(u32, u32), OtomachiError> {
        let texture = match Self::frame_texture(&frame) {
            Ok(texture) => texture,
            Err(error) => {
                let _ = frame.Close();
                return Err(error);
            }
        };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a valid out-pointer.
        unsafe { texture.GetDesc(&mut desc) };
        let slot = GpuSlot {
            frame,
            texture,
            width: desc.Width,
            height: desc.Height,
        };
        let (width, height) = (slot.width, slot.height);
        if width == 0 || height == 0 {
            return Err(cap_err("frame", format!("empty texture {width}x{height}")));
        }
        s.gpu_prev = s.gpu_slot.replace(slot);
        Ok((width, height))
    }

    /// Reads `texture` into a tightly packed BGRA buffer through the staging texture.
    fn copy_texture(
        s: &mut Session,
        texture: &ID3D11Texture2D,
        buf: Option<Vec<u8>>,
    ) -> Result<(u32, u32, Vec<u8>, Duration), OtomachiError> {
        let staging = prepare_staging(&s.d3d_device, &mut s.staging, texture)?;
        let started = Instant::now();
        let row = staging.width as usize * 4;
        let rows = staging.height as usize;
        let mut data = buf.unwrap_or_default();
        data.clear();
        data.resize(row * rows, 0);
        with_texture_bytes(&s.context, staging, texture, |src, _, _, pitch| {
            copy_pitched_rows(src, pitch, row, rows, &mut data)
        })??;
        Ok((staging.width, staging.height, data, started.elapsed()))
    }
}

fn prepare_staging<'a>(
    device: &ID3D11Device,
    staging: &'a mut Option<Staging>,
    texture: &ID3D11Texture2D,
) -> Result<&'a Staging, OtomachiError> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `desc` is a valid out-pointer.
    unsafe { texture.GetDesc(&mut desc) };
    let (w, h) = (desc.Width, desc.Height);
    if w == 0 || h == 0 {
        return Err(cap_err("frame", format!("empty texture {w}x{h}")));
    }

    // The staging texture is only recreated when the size changes.
    let recreate = staging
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
        unsafe { device.CreateTexture2D(&sd, None, Some(&mut tex)) }
            .map_err(|e| cap_err("CreateTexture2D(staging)", e))?;
        let texture = tex.ok_or_else(|| cap_err("CreateTexture2D", "null texture"))?;
        *staging = Some(Staging {
            texture,
            width: w,
            height: h,
        });
    }
    staging
        .as_ref()
        .ok_or_else(|| cap_err("staging", "missing after creation"))
}

fn with_texture_bytes<T>(
    context: &ID3D11DeviceContext,
    staging: &Staging,
    texture: &ID3D11Texture2D,
    read: impl FnOnce(&[u8], u32, u32, usize) -> T,
) -> Result<T, OtomachiError> {
    let (w, h) = (staging.width, staging.height);
    // SAFETY: both textures are valid and share size and format.
    unsafe { context.CopyResource(&staging.texture, texture) };
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: the staging texture allows CPU reads; unmapped below on every
    // path after a successful Map.
    unsafe { context.Map(&staging.texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
        .map_err(|e| cap_err("Map", e))?;
    let _mapping = MappedTexture {
        context,
        texture: &staging.texture,
    };
    let pitch = mapped.RowPitch as usize;
    let row = (w as usize).checked_mul(4).filter(|&row| row <= pitch);
    let len = row
        .and_then(|row| pitch.checked_mul(h as usize - 1)?.checked_add(row))
        .filter(|&len| len <= isize::MAX as usize && !mapped.pData.is_null())
        .ok_or_else(|| cap_err("Map", "invalid BGRA layout"))?;
    // SAFETY: a successful read map covers these pitched rows, including
    // the pixels of the final row. The guard unmaps only after `read` returns.
    let src = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len) };
    Ok(read(src, w, h, pitch))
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

#[cfg(test)]
mod tests;
