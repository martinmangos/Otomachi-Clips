use super::*;

fn px(w: usize, h: usize, b: u8, g: u8, r: u8) -> Vec<u8> {
    std::iter::repeat_n([b, g, r, 255], w * h)
        .flatten()
        .collect()
}

fn near(a: u8, b: u8) -> bool {
    a.abs_diff(b) <= 2
}

#[test]
fn nv12_size_and_colors() {
    let (w, h) = (16, 8);
    for ((b, g, r), (ey, eu, ev)) in [
        ((255, 255, 255), (235, 128, 128)),
        ((0, 0, 0), (16, 128, 128)),
        ((0, 0, 255), (63, 102, 240)),
    ] {
        let out = bgra_to_nv12(&px(w, h, b, g, r), w, h);
        assert_eq!(out.len(), w * h * 3 / 2);
        assert!(near(out[0], ey), "Y {} vs {ey}", out[0]);
        assert!(near(out[w * h], eu), "U {} vs {eu}", out[w * h]);
        assert!(near(out[w * h + 1], ev), "V {} vs {ev}", out[w * h + 1]);
    }
}

/// The original per-pixel implementation, kept as the reference for
/// `nv12_matches_reference`.
fn reference_bgra_to_nv12(bgra: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 3 / 2];
    let (y_plane, uv_plane) = out.split_at_mut(w * h);
    let luma = |r: i32, g: i32, b: i32| -> u8 {
        let v = (11_966 * r + 40_254 * g + 4_064 * b + 32_768) >> 16;
        (v + 16).clamp(0, 255) as u8
    };
    let cb = |r: i32, g: i32, b: i32| -> u8 {
        let v = (-6_593 * r - 22_190 * g + 28_784 * b + 32_768) >> 16;
        (v + 128).clamp(0, 255) as u8
    };
    let cr = |r: i32, g: i32, b: i32| -> u8 {
        let v = (28_784 * r - 26_142 * g - 2_641 * b + 32_768) >> 16;
        (v + 128).clamp(0, 255) as u8
    };
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            y_plane[y * w + x] = luma(
                i32::from(bgra[i + 2]),
                i32::from(bgra[i + 1]),
                i32::from(bgra[i]),
            );
        }
    }
    for cy in 0..h / 2 {
        for cx in 0..w / 2 {
            let (mut r, mut g, mut b) = (0i32, 0i32, 0i32);
            for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let i = ((cy * 2 + dy) * w + cx * 2 + dx) * 4;
                b += i32::from(bgra[i]);
                g += i32::from(bgra[i + 1]);
                r += i32::from(bgra[i + 2]);
            }
            let (r, g, b) = ((r + 2) / 4, (g + 2) / 4, (b + 2) / 4);
            let o = cy * w + cx * 2;
            uv_plane[o] = cb(r, g, b);
            uv_plane[o + 1] = cr(r, g, b);
        }
    }
    out
}

#[test]
fn nv12_matches_reference() {
    for (w, h, seed) in [
        (2, 2, 1),
        (16, 8, 2),
        (34, 18, 3),
        (642, 30, 4),
        (1920, 1080, 5),
    ] {
        let src = noise_bgra(w, h, seed);
        assert_eq!(
            bgra_to_nv12(&src, w, h),
            reference_bgra_to_nv12(&src, w, h),
            "mismatch at {w}x{h}"
        );
    }
}

#[test]
fn nv12_empty_frame_is_empty() {
    assert!(bgra_to_nv12(&[], 0, 0).is_empty());
}

/// Deterministic pseudo-random BGRA image (opaque alpha) for benchmarks.
fn noise_bgra(w: usize, h: usize, mut seed: u32) -> Vec<u8> {
    (0..w * h * 4)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if i % 4 == 3 { 255 } else { (seed >> 24) as u8 }
        })
        .collect()
}

/// Mean time of `bgra_to_nv12` at 1920x1080.
/// Run: `cargo test --release -p otomachi-encoder-win -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark: run in --release with --nocapture"]
fn bench_bgra_to_nv12_1080p() {
    let (w, h) = (1920usize, 1080usize);
    let src = noise_bgra(w, h, 0x9E37_79B9);
    for _ in 0..5 {
        std::hint::black_box(bgra_to_nv12(std::hint::black_box(&src), w, h));
    }
    let iterations = 60u32;
    let start = std::time::Instant::now();
    for _ in 0..iterations {
        std::hint::black_box(bgra_to_nv12(std::hint::black_box(&src), w, h));
    }
    let per_frame = start.elapsed() / iterations;
    eprintln!(
        "bgra_to_nv12 {w}x{h}: {:.3} ms/frame ({iterations} iterations)",
        per_frame.as_secs_f64() * 1000.0
    );
}

#[test]
fn scale_same_size_is_plain_conversion() {
    let src = noise_bgra(34, 18, 7);
    assert_eq!(
        bgra_scale_to_nv12(&src, 34, 18, 34, 18),
        bgra_to_nv12(&src, 34, 18)
    );
}

#[test]
fn scale_output_size_and_flat_color_are_preserved() {
    for (sw, sh, dw, dh) in [(64, 36, 32, 18), (50, 30, 34, 20), (1920, 1080, 1280, 720)] {
        let out = bgra_scale_to_nv12(&px(sw, sh, 40, 120, 200), sw, sh, dw, dh);
        assert_eq!(out.len(), dw * dh * 3 / 2);
        let flat = bgra_to_nv12(&px(2, 2, 40, 120, 200), 2, 2);
        assert!(out[..dw * dh].iter().all(|&y| y == flat[0]), "{sw}x{sh}");
        assert!(
            out[dw * dh..].chunks(2).all(|c| c == &flat[4..6]),
            "{sw}x{sh}"
        );
    }
}

#[test]
fn scale_horizontal_ramp_matches_hand_computed_bilinear() {
    // Gray ramp 0, 64, 128, 192 over 4 columns -> 2 columns sample at 0.5 and 2.5.
    let mut src = Vec::new();
    for _ in 0..4 {
        for v in [0u8, 64, 128, 192] {
            src.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let expected = {
        let mut e = Vec::new();
        for _ in 0..2 {
            for v in [32u8, 160] {
                e.extend_from_slice(&[v, v, v, 255]);
            }
        }
        bgra_to_nv12(&e, 2, 2)
    };
    assert_eq!(bgra_scale_to_nv12(&src, 4, 4, 2, 2), expected);
}

#[test]
fn scale_up_is_monotonic_and_stays_in_range() {
    // 2x1-ish ramp stretched: values never leave the source range.
    let mut src = Vec::new();
    for _ in 0..2 {
        for v in [0u8, 255] {
            src.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let out = bgra_scale_to_nv12(&src, 2, 2, 8, 4);
    let row = &out[..8];
    assert!(row.windows(2).all(|p| p[0] <= p[1]), "{row:?}");
    assert!(row.iter().all(|&y| (16..=235).contains(&y)));
}

/// Per-frame time of the scale+convert path.
/// Run: `cargo test --release -p otomachi-encoder-win -- --ignored --nocapture bench_scale`.
#[test]
#[ignore = "benchmark: run in --release with --nocapture"]
fn bench_scale_to_nv12() {
    for (sw, sh, dw, dh) in [(2560, 1440, 1920, 1080), (1920, 1080, 1280, 720)] {
        let src = noise_bgra(sw, sh, 0x9E37_79B9);
        for _ in 0..5 {
            std::hint::black_box(bgra_scale_to_nv12(
                std::hint::black_box(&src),
                sw,
                sh,
                dw,
                dh,
            ));
        }
        let iterations = 60u32;
        let start = std::time::Instant::now();
        for _ in 0..iterations {
            std::hint::black_box(bgra_scale_to_nv12(
                std::hint::black_box(&src),
                sw,
                sh,
                dw,
                dh,
            ));
        }
        eprintln!(
            "bgra_scale_to_nv12 {sw}x{sh} -> {dw}x{dh}: {:.3} ms/frame ({iterations} iterations)",
            (start.elapsed() / iterations).as_secs_f64() * 1000.0
        );
    }
}
