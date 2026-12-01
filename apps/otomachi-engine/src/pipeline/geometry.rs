//! Frame sizes: even cropping, the output resolution cap and the codec limit.

/// Crops tightly packed BGRA to even dimensions (H.264/NV12 requirement) by
/// dropping the last odd column/row. Returns `(data, width, height)`; the data
/// is returned untouched (no copy) when the size is already even. A result with
/// a zero dimension has empty data.
#[must_use]
pub fn crop_bgra_to_even(data: Vec<u8>, width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let (w, h) = (width & !1, height & !1);
    if (w, h) == (width, height) {
        return (data, width, height);
    }
    if w == 0 || h == 0 {
        return (Vec::new(), w, h);
    }
    let (src_row, dst_row) = (width as usize * 4, w as usize * 4);
    let mut out = Vec::with_capacity(dst_row * h as usize);
    for y in 0..h as usize {
        out.extend_from_slice(&data[y * src_row..y * src_row + dst_row]);
    }
    (out, w, h)
}

/// Output size for a source of `width`x`height` (even, from [`crop_bgra_to_even`])
/// under `resolution`: fits inside 1920x1080 / 1280x720 keeping the aspect
/// ratio, with even dimensions, and never upscales (a smaller source stays as is).
#[must_use]
pub fn fit_size(
    width: u32,
    height: u32,
    resolution: otomachi_common::OutputResolution,
) -> (u32, u32) {
    use otomachi_common::OutputResolution as R;
    match resolution {
        R::Native => (width, height),
        R::P1080 => fit_within(width, height, (1920, 1080)),
        R::P720 => fit_within(width, height, (1280, 720)),
    }
}

/// The size to encode: [`fit_size`], then within what `codec` takes
/// ([`otomachi_common::Codec::max_side`]), which "native" can exceed.
#[must_use]
pub fn encoded_size(
    width: u32,
    height: u32,
    resolution: otomachi_common::OutputResolution,
    codec: otomachi_common::Codec,
) -> (u32, u32) {
    let (width, height) = fit_size(width, height, resolution);
    fit_within(width, height, (codec.max_side(), codec.max_side()))
}

/// `width`x`height` scaled down to fit the box, as [`fit_size`] describes.
fn fit_within(width: u32, height: u32, (mw, mh): (u32, u32)) -> (u32, u32) {
    let (mw, mh) = (u64::from(mw), u64::from(mh));
    let (w, h) = (u64::from(width), u64::from(height));
    if w <= mw && h <= mh {
        return (width, height);
    }
    // Nearest even value of `n / d`.
    let even = |n: u64, d: u64| (((n + d) / (2 * d)) * 2).max(2);
    let (ow, oh) = if w * mh >= h * mw {
        (mw, even(h * mw, w).min(mh))
    } else {
        (even(w * mh, h).min(mw), mh)
    };
    (ow as u32, oh as u32)
}
