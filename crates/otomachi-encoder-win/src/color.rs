//! CPU colour conversion: BGRA to NV12 using BT.709, limited (studio) range,
//! optionally scaling in the same pass (ADR-023). The GPU path does the same
//! with the video processor ([`crate::gpu`]).

/// Converts tightly packed BGRA (`w*4` bytes per row) to NV12
/// (`w*h` Y bytes followed by interleaved UV at 2x2 subsampling).
///
/// Uses BT.709 coefficients with limited range (Y 16..235, UV 16..240).
/// Chroma is computed from the average of each 2x2 block. `w` and `h` must be
/// even and `bgra.len() >= w*h*4`; otherwise the function panics.
pub(crate) fn bgra_to_nv12(bgra: &[u8], w: usize, h: usize) -> Vec<u8> {
    assert!(w % 2 == 0 && h % 2 == 0, "dimensions must be even");
    assert!(bgra.len() >= w * h * 4, "BGRA buffer too small");
    let mut out = vec![0u8; w * h * 3 / 2];
    if out.is_empty() {
        return out;
    }
    let (y_plane, uv_plane) = out.split_at_mut(w * h);
    let row_bytes = w * 4;

    // Two source rows at a time: they share one chroma row, and each 2x2 block
    // is read once for both its luma samples and its chroma average. All
    // arithmetic is the same 16.16 fixed-point as the original per-pixel code,
    // so the output is bit-identical.
    for ((pair, y_pair), uv_row) in bgra
        .chunks_exact(2 * row_bytes)
        .zip(y_plane.chunks_exact_mut(2 * w))
        .zip(uv_plane.chunks_exact_mut(w))
    {
        let (src_top, src_bottom) = pair.split_at(row_bytes);
        let (y_top, y_bottom) = y_pair.split_at_mut(w);
        let quads = src_top.chunks_exact(8).zip(src_bottom.chunks_exact(8));
        let luma_out = y_top.chunks_exact_mut(2).zip(y_bottom.chunks_exact_mut(2));
        for (((top, bottom), (yt, yb)), uv) in quads.zip(luma_out).zip(uv_row.chunks_exact_mut(2)) {
            // Fixed-size views (chunks are exactly 8 bytes): no bounds checks below.
            let top: &[u8; 8] = top.try_into().expect("chunk of 8 bytes");
            let bottom: &[u8; 8] = bottom.try_into().expect("chunk of 8 bytes");
            let p00 = bgra_rgb(top, 0);
            let p01 = bgra_rgb(top, 4);
            let p10 = bgra_rgb(bottom, 0);
            let p11 = bgra_rgb(bottom, 4);
            yt[0] = luma_bt709(p00);
            yt[1] = luma_bt709(p01);
            yb[0] = luma_bt709(p10);
            yb[1] = luma_bt709(p11);

            let sum = |c: usize| p00[c] + p01[c] + p10[c] + p11[c];
            let avg = [(sum(0) + 2) / 4, (sum(1) + 2) / 4, (sum(2) + 2) / 4];
            uv[0] = chroma_cb(avg);
            uv[1] = chroma_cr(avg);
        }
    }
    out
}

/// Horizontal bilinear taps of one destination column: source columns `x0`,
/// `x1` and the weight of `x1` in 0..=256.
#[derive(Clone, Copy)]
struct Tap {
    i0: usize,
    i1: usize,
    w: i32,
}

/// Taps for `dst` samples taken from `src` (pixel-centre aligned, edge clamped).
/// `stride` multiplies the indices (4 for BGRA columns, 1 for rows).
fn bilinear_taps(src: usize, dst: usize, stride: usize) -> Vec<Tap> {
    (0..dst)
        .map(|d| {
            // Source coordinate (d + 0.5) * src/dst - 0.5, in units of 1/(2*dst).
            let num = ((2 * d + 1) * src) as i64 - dst as i64;
            let den = 2 * dst as i64;
            if num <= 0 {
                return Tap { i0: 0, i1: 0, w: 0 };
            }
            let i0 = ((num / den) as usize).min(src - 1);
            let i1 = (i0 + 1).min(src - 1);
            Tap {
                i0: i0 * stride,
                i1: i1 * stride,
                w: ((num % den) * 256 / den) as i32,
            }
        })
        .collect()
}

/// Scales tightly packed BGRA `sw`x`sh` to `dw`x`dh` (bilinear) and converts it
/// to NV12 in one pass over the output, so no intermediate full frame exists.
///
/// Same colour conversion as [`bgra_to_nv12`] (BT.709 limited range, chroma from
/// the 2x2 block of scaled pixels). With `(sw, sh) == (dw, dh)` it is exactly
/// [`bgra_to_nv12`]. `dw`/`dh` must be even and non-zero. Plain bilinear
/// aliases above ~2x downscale; OtomachiClips only goes down to 1280x720 from at most
/// 4K-ish sources, where the ratio stays near 1.5x.
///
/// # Panics
/// If a dimension is zero or odd (`dw`, `dh`), or `bgra` is too short.
pub(crate) fn bgra_scale_to_nv12(
    bgra: &[u8],
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
) -> Vec<u8> {
    if (sw, sh) == (dw, dh) {
        return bgra_to_nv12(bgra, dw, dh);
    }
    assert!(
        dw > 0 && dh > 0 && dw % 2 == 0 && dh % 2 == 0,
        "output must be even"
    );
    assert!(sw > 0 && sh > 0, "source must not be empty");
    assert!(bgra.len() >= sw * sh * 4, "BGRA buffer too small");
    let cols = bilinear_taps(sw, dw, 4);
    let rows = bilinear_taps(sh, dh, 1);
    let src_row = sw * 4;
    let mut out = vec![0u8; dw * dh * 3 / 2];
    let (y_plane, uv_plane) = out.split_at_mut(dw * dh);

    // One destination row of RGB (r, g, b per pixel).
    let scale_row = |dy: usize, buf: &mut [[i32; 3]]| {
        let Tap {
            i0: y0,
            i1: y1,
            w: wy,
        } = rows[dy];
        let top = &bgra[y0 * src_row..(y0 + 1) * src_row];
        let bottom = &bgra[y1 * src_row..(y1 + 1) * src_row];
        let (wy0, wy1) = (256 - wy, wy);
        for (px, c) in buf.iter_mut().zip(&cols) {
            let (w0, w1) = (256 - c.w, c.w);
            // One bounds-checked 4-byte read per tap instead of one per channel.
            let tap = |row: &[u8], i: usize| -> [i32; 3] {
                let p: &[u8; 4] = row[i..i + 4].try_into().expect("4 bytes");
                [i32::from(p[2]), i32::from(p[1]), i32::from(p[0])]
            };
            let (a, b) = (tap(top, c.i0), tap(top, c.i1));
            let (d, e) = (tap(bottom, c.i0), tap(bottom, c.i1));
            for k in 0..3 {
                let t = a[k] * w0 + b[k] * w1;
                let u = d[k] * w0 + e[k] * w1;
                px[k] = (t * wy0 + u * wy1 + 32_768) >> 16;
            }
        }
    };

    let mut r0 = vec![[0i32; 3]; dw];
    let mut r1 = vec![[0i32; 3]; dw];
    for (cy, uv_row) in uv_plane.chunks_exact_mut(dw).enumerate() {
        scale_row(2 * cy, &mut r0);
        scale_row(2 * cy + 1, &mut r1);
        let (y_top, y_bottom) = y_plane[2 * cy * dw..(2 * cy + 2) * dw].split_at_mut(dw);
        for x in 0..dw / 2 {
            let (a, b, c, d) = (r0[2 * x], r0[2 * x + 1], r1[2 * x], r1[2 * x + 1]);
            y_top[2 * x] = luma_bt709(a);
            y_top[2 * x + 1] = luma_bt709(b);
            y_bottom[2 * x] = luma_bt709(c);
            y_bottom[2 * x + 1] = luma_bt709(d);
            let avg = |k: usize| (a[k] + b[k] + c[k] + d[k] + 2) / 4;
            let avg = [avg(0), avg(1), avg(2)];
            uv_row[2 * x] = chroma_cb(avg);
            uv_row[2 * x + 1] = chroma_cr(avg);
        }
    }
    out
}

/// Reads the pixel at byte offset `i` of a BGRA slice as `[r, g, b]`.
#[inline]
fn bgra_rgb(px: &[u8], i: usize) -> [i32; 3] {
    [i32::from(px[i + 2]), i32::from(px[i + 1]), i32::from(px[i])]
}

/// BT.709 limited-range luma, 16.16 fixed point.
#[inline]
fn luma_bt709([r, g, b]: [i32; 3]) -> u8 {
    let v = (11_966 * r + 40_254 * g + 4_064 * b + 32_768) >> 16;
    (v + 16).clamp(0, 255) as u8
}

/// BT.709 limited-range Cb, 16.16 fixed point.
#[inline]
fn chroma_cb([r, g, b]: [i32; 3]) -> u8 {
    let v = (-6_593 * r - 22_190 * g + 28_784 * b + 32_768) >> 16;
    (v + 128).clamp(0, 255) as u8
}

/// BT.709 limited-range Cr, 16.16 fixed point.
#[inline]
fn chroma_cr([r, g, b]: [i32; 3]) -> u8 {
    let v = (28_784 * r - 26_142 * g - 2_641 * b + 32_768) >> 16;
    (v + 128).clamp(0, 255) as u8
}

#[cfg(test)]
mod tests;
