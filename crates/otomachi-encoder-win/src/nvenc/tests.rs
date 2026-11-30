//! NVENC tests. The real ones need an NVIDIA GPU and `nvEncodeAPI64.dll`; they
//! skip themselves (and under `CI`) when either is missing.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use otomachi_common::Codec;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1};
use windows::core::Interface;

use super::{Api, NvencConfig, NvencEncoder, probe};
use std::sync::Arc;

const NVIDIA: u32 = 0x10DE;

/// D3D11 device on the first NVIDIA adapter (by LUID through its `IDXGIAdapter`).
fn nvidia_device() -> Option<ID3D11Device> {
    // SAFETY: plain DXGI/D3D11 calls with live out-pointers.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            if a.GetDesc1().ok()?.VendorId != NVIDIA {
                continue;
            }
            let adapter: IDXGIAdapter = a.cast().ok()?;
            let mut dev = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                None,
            )
            .ok()?;
            return dev;
        }
    }
    None
}

fn setup() -> Option<(Arc<Api>, ID3D11Device)> {
    if std::env::var_os("CI").is_some() {
        return None;
    }
    let api = match Api::load() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("skipping, NVENC unavailable: {e}");
            return None;
        }
    };
    let Some(dev) = nvidia_device() else {
        eprintln!("skipping, no NVIDIA adapter");
        return None;
    };
    Some((api, dev))
}

/// `n` BGRA frames of noise over a gradient (incompressible enough to keep CBR busy).
fn noise_frames(dev: &ID3D11Device, w: u32, h: u32, n: usize) -> Vec<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        ..Default::default()
    };
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    (0..n)
        .map(|k| {
            let mut px = vec![0u8; (w * h * 4) as usize];
            for (i, p) in px.chunks_exact_mut(4).enumerate() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let (x, y) = ((i as u32 % w) as u8, (i as u32 / w) as u8);
                p[0] = x
                    .wrapping_add(k as u8 * 16)
                    .wrapping_add((seed & 0x3F) as u8);
                p[1] = y.wrapping_add((seed >> 8 & 0x3F) as u8);
                p[2] = x.wrapping_add(y).wrapping_add((seed >> 16 & 0x3F) as u8);
                p[3] = 255;
            }
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: px.as_ptr().cast(),
                SysMemPitch: w * 4,
                SysMemSlicePitch: 0,
            };
            let mut tex = None;
            // SAFETY: valid descriptor and data, `px` outlives the call.
            unsafe { dev.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }.expect("texture");
            tex.expect("texture")
        })
        .collect()
}

fn config(codec: Codec, w: u32, h: u32, fps: u32) -> NvencConfig {
    NvencConfig {
        width: w,
        height: h,
        fps,
        bitrate_kbps: 16_000,
        gop_frames: fps,
        codec,
        // `OTOMACHI_TEST_PRESET` lets the ignored perf tests compare presets.
        preset: std::env::var("OTOMACHI_TEST_PRESET")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4),
    }
}

#[test]
fn preset_and_tuning_follow_quality_preset() {
    use super::encoder::tuning_for;
    use super::sys::{NV_ENC_TUNING_INFO_HIGH_QUALITY, NV_ENC_TUNING_INFO_LOW_LATENCY};
    for (name, preset, tuning) in [
        ("rendimiento", 1, NV_ENC_TUNING_INFO_LOW_LATENCY),
        ("equilibrado", 4, NV_ENC_TUNING_INFO_HIGH_QUALITY),
        ("personalizado", 4, NV_ENC_TUNING_INFO_HIGH_QUALITY),
        ("alta", 6, NV_ENC_TUNING_INFO_HIGH_QUALITY),
    ] {
        let p = crate::nvenc_preset_for(name);
        assert_eq!(p, preset, "{name}");
        assert_eq!(tuning_for(p), tuning, "{name}");
    }
}

/// NAL unit types of an Annex-B buffer (H.264: `b & 0x1F`; HEVC: `b >> 1 & 0x3F`).
fn nal_types(data: &[u8], codec: Codec) -> Vec<u8> {
    let mut v = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let b = data[i + 3];
            v.push(if codec == Codec::Hevc {
                b >> 1 & 0x3F
            } else {
                b & 0x1F
            });
            i += 3;
        } else {
            i += 1;
        }
    }
    v
}

/// (SPS, PPS, VPS) NAL types.
fn has_headers(data: &[u8], codec: Codec) -> bool {
    let t = nal_types(data, codec);
    match codec {
        Codec::Hevc => t.contains(&32) && t.contains(&33) && t.contains(&34),
        _ => t.contains(&7) && t.contains(&8),
    }
}

#[test]
fn missing_dll_is_unavailable_not_a_panic() {
    let e = Api::load_from("otomachi_no_such_nvenc.dll").err();
    assert!(e.is_some_and(|m| m.contains("not found")));
}

#[test]
fn probe_lists_codecs() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    let caps = probe(&api, &dev).expect("probe");
    eprintln!("nvenc api {:?}, codecs {:?}", caps.api_version, caps.codecs);
    eprintln!("AV1 supported: {}", caps.supports(Codec::Av1));
    assert!(caps.supports(Codec::H264) && caps.supports(Codec::Hevc));
    assert!(caps.codecs.iter().all(|c| c.max_width >= 4096));
}

#[test]
fn first_packet_is_idr_with_headers() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    let frames = noise_frames(&dev, 1920, 1080, 1);
    for codec in [Codec::H264, Codec::Hevc] {
        let mut enc = NvencEncoder::new(&api, config(codec, 1920, 1080, 60), &dev).expect("new");
        assert!(has_headers(enc.codec_config(), codec), "{codec:?} config");
        let mut p = enc
            .encode_gpu(&frames[0], 1920, 1080, 0, Duration::from_nanos(16_666_667))
            .expect("encode");
        p.extend(enc.drain_sync().expect("drain"));
        assert_eq!(p.len(), 1, "one picture, one packet after drain");
        assert!(p[0].is_keyframe, "{codec:?} first packet is IDR");
        assert!(
            has_headers(&p[0].data, codec),
            "{codec:?} IDR repeats headers"
        );
    }
}

#[test]
fn av1_is_refused() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    assert!(NvencEncoder::new(&api, config(Codec::Av1, 1280, 720, 60), &dev).is_err());
}

fn out_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("otomachi_nvenc_{}_{name}", std::process::id()))
}

/// Runs `ffmpeg` on the elementary stream; `None` when ffmpeg is not installed.
fn ffmpeg_frames(path: &PathBuf) -> Option<(bool, usize)> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "null", "-"])
        .output()
        .ok()?;
    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-count_frames", "-select_streams", "v:0"])
        .args(["-show_entries", "stream=nb_read_frames", "-of", "csv=p=0"])
        .arg(path)
        .output()
        .ok()?;
    let n = String::from_utf8_lossy(&probe.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    let clean = out.status.success() && out.stderr.is_empty();
    if !clean {
        eprintln!("ffmpeg: {}", String::from_utf8_lossy(&out.stderr));
    }
    Some((clean, n))
}

#[test]
fn stream_300_frames_gop_and_decodes() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    let frames = noise_frames(&dev, 1920, 1080, 8);
    for codec in [Codec::H264, Codec::Hevc] {
        let mut enc = NvencEncoder::new(&api, config(codec, 1920, 1080, 60), &dev).expect("new");
        let mut es = enc.codec_config().to_vec();
        let (mut idr, mut last, mut count) = (Vec::new(), -1i64, 0usize);
        for i in 0..300i64 {
            let pts = i * 1_000_000_000 / 60;
            let pk = enc
                .encode_gpu(
                    &frames[i as usize % 8],
                    1920,
                    1080,
                    pts,
                    Duration::from_nanos(16_666_667),
                )
                .expect("encode");
            for p in pk {
                assert!(p.pts_ns > last, "pts must grow");
                last = p.pts_ns;
                if p.is_keyframe {
                    idr.push(count);
                }
                count += 1;
                es.extend_from_slice(&p.data);
            }
        }
        for p in enc.drain_sync().expect("drain") {
            assert!(p.pts_ns > last, "pts must grow while draining");
            if p.is_keyframe {
                idr.push(count);
            }
            count += 1;
            es.extend_from_slice(&p.data);
        }
        assert_eq!(count, 300);
        assert_eq!(idr, [0, 60, 120, 180, 240], "{codec:?} one IDR per second");
        let path = out_path(if codec == Codec::Hevc {
            "a.h265"
        } else {
            "a.h264"
        });
        std::fs::write(&path, &es).expect("write");
        let checked = ffmpeg_frames(&path);
        eprintln!("{codec:?} ffmpeg check: {checked:?}");
        if let Some((clean, n)) = checked {
            assert!(clean, "{codec:?} decodes without errors");
            assert_eq!(n, 300, "{codec:?} frame count");
        }
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn sync_ring_encodes_more_frames_than_textures() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    let (w, h) = (640, 360);
    let frames = noise_frames(&dev, w, h, 4);
    let mut enc = NvencEncoder::new(&api, config(Codec::H264, w, h, 60), &dev).expect("new");
    let frames_to_encode = crate::gpu::SYNC_POOL_SIZE * 3 + 3;
    let step = Duration::from_nanos(1_000_000_000 / 60);
    let mut packets = 0;
    for i in 0..frames_to_encode {
        let pts = i as i64 * 1_000_000_000 / 60;
        packets += enc
            .encode_gpu(&frames[i % frames.len()], w, h, pts, step)
            .expect("encode")
            .len();
    }
    packets += enc.drain_sync().expect("drain").len();
    assert_eq!(
        packets, frames_to_encode,
        "every frame past the one-texture ring produced a packet"
    );
}

#[test]
fn request_keyframe_forces_idr() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    let frames = noise_frames(&dev, 1280, 720, 1);
    let mut enc = NvencEncoder::new(&api, config(Codec::H264, 1280, 720, 60), &dev).expect("new");
    let d = Duration::from_millis(16);
    let mut keys = Vec::new();
    for i in 0..10 {
        if i == 5 {
            enc.request_keyframe();
        }
        keys.extend(
            enc.encode_gpu(&frames[0], 1280, 720, i * 16_000_000, d)
                .expect("encode")
                .iter()
                .map(|p| p.is_keyframe),
        );
    }
    keys.extend(
        enc.drain_sync()
            .expect("drain")
            .iter()
            .map(|p| p.is_keyframe),
    );
    assert_eq!(keys.len(), 10);
    assert_eq!(keys.iter().position(|&k| k), Some(0));
    assert!(
        keys[5] && keys.iter().filter(|&&k| k).count() == 2,
        "{keys:?}"
    );
}

#[test]
fn depth_one_matches_the_old_synchronous_mode() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    unsafe { std::env::set_var("OTOMACHI_NVENC_DEPTH", "1") };
    let mut enc = NvencEncoder::new(&api, config(Codec::H264, 640, 360, 60), &dev).expect("new");
    let frames = noise_frames(&dev, 640, 360, 2);
    let step = Duration::from_nanos(1_000_000_000 / 60);
    for i in 0..6 {
        let p = enc
            .encode_gpu(
                &frames[i % 2],
                640,
                360,
                i as i64 * step.as_nanos() as i64,
                step,
            )
            .expect("encode");
        assert_eq!(p.len(), 1, "depth 1 locks every frame immediately");
        assert_eq!(p[0].pts_ns, i as i64 * step.as_nanos() as i64);
    }
    assert!(enc.drain_sync().expect("drain").is_empty());
    unsafe { std::env::remove_var("OTOMACHI_NVENC_DEPTH") };
}

#[test]
fn discarding_pending_frames_does_not_leak() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    unsafe { std::env::remove_var("OTOMACHI_NVENC_DEPTH") };
    let frames = noise_frames(&dev, 640, 360, 3);
    let step = Duration::from_nanos(1_000_000_000 / 60);
    for round in 0..50 {
        let mut enc = NvencEncoder::new(&api, config(Codec::H264, 640, 360, 60), &dev)
            .unwrap_or_else(|e| panic!("round {round}: {e}"));
        for (i, frame) in frames.iter().enumerate() {
            let _ = enc
                .encode_gpu(frame, 640, 360, i as i64 * step.as_nanos() as i64, step)
                .expect("encode");
        }
        enc.discard_pending();
        assert!(enc.drain_sync().expect("drain").is_empty());
    }
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * q) as usize]
}

/// Solid colours cycling every frame, like `flip_source` (tests/performance).
fn flip_frames(dev: &ID3D11Device, w: u32, h: u32, n: usize) -> Vec<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        ..Default::default()
    };
    (0..n)
        .map(|k| {
            let px = vec![
                (k.wrapping_mul(37) % 256) as u8,
                (k.wrapping_mul(91) % 256) as u8,
                (k.wrapping_mul(151) % 256) as u8,
                255,
            ];
            let mut data = vec![0u8; (w * h * 4) as usize];
            for p in data.chunks_exact_mut(4) {
                p.copy_from_slice(&px);
            }
            let sub = D3D11_SUBRESOURCE_DATA {
                pSysMem: data.as_ptr().cast(),
                SysMemPitch: w * 4,
                SysMemSlicePitch: 0,
            };
            // SAFETY: `desc` and `sub` describe `data`, which outlives the call.
            unsafe {
                let mut t = None;
                dev.CreateTexture2D(&desc, Some(&sub), Some(&mut t))
                    .expect("texture");
                t.unwrap()
            }
        })
        .collect()
}

/// Paced run at `fps` for `secs`: (p50, p99 encode ms, p50, p99 convert ms, kbps).
fn measure(
    api: &Arc<Api>,
    dev: &ID3D11Device,
    codec: Codec,
    fps: u32,
    secs: u32,
    frames: &[ID3D11Texture2D],
) -> (f64, f64, f64, f64, f64) {
    let mut enc = NvencEncoder::new(api, config(codec, 1920, 1080, fps), dev).expect("new");
    let step = Duration::from_nanos(1_000_000_000 / u64::from(fps));
    let (mut conv, mut encode) = (Vec::new(), Vec::new());
    let mut bytes = 0usize;
    let total = u64::from(fps * secs);
    let start = Instant::now();
    for i in 0..total {
        let due = start + step * i as u32;
        while Instant::now() < due {
            std::hint::spin_loop();
        }
        let t0 = Instant::now();
        let nv12 = enc
            .gpu
            .convert(&frames[i as usize % frames.len()], 1920, 1080)
            .expect("convert");
        let t1 = Instant::now();
        let p = enc
            .encode_nv12(&nv12, (i * 1_000_000_000 / u64::from(fps)) as i64, step)
            .expect("encode");
        let t2 = Instant::now();
        conv.push((t1 - t0).as_secs_f64() * 1e3);
        encode.push((t2 - t1).as_secs_f64() * 1e3);
        bytes += p.iter().map(|p| p.data.len()).sum::<usize>();
    }
    bytes += enc
        .drain_sync()
        .expect("drain")
        .iter()
        .map(|p| p.data.len())
        .sum::<usize>();
    let kbps = bytes as f64 * 8.0 / f64::from(secs) / 1000.0;
    (
        pct(&mut encode, 0.5),
        pct(&mut encode, 0.99),
        pct(&mut conv, 0.5),
        pct(&mut conv, 0.99),
        kbps,
    )
}

/// `cargo test -p otomachi-encoder-win nvenc::tests::perf -- --ignored --nocapture`
#[test]
#[ignore = "10 s per case; run by hand for the ADR-030 numbers"]
fn perf_latency_and_bitrate() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    for (codec, fps) in [
        (Codec::H264, 60),
        (Codec::H264, 120),
        (Codec::Hevc, 60),
        (Codec::Hevc, 120),
    ] {
        let frames = noise_frames(&dev, 1920, 1080, 8);
        let (e50, e99, c50, c99, kbps) = measure(&api, &dev, codec, fps, 10, &frames);
        eprintln!(
            "{codec:?} 1080p{fps}: encode p50 {e50:.2} ms p99 {e99:.2} ms | convert p50 {c50:.2} ms p99 {c99:.2} ms | {kbps:.0} kbps (target 16000)"
        );
        assert!(
            (14_400.0..=17_600.0).contains(&kbps),
            "{codec:?} {fps} fps bitrate {kbps}"
        );
    }
}

/// Async decision (ADR-030 section 3): noise was the worst case; measure the
/// actual `flip_source` content (solid colour per frame) before paying for an
/// async ring. `cargo test -p otomachi-encoder-win perf_latency_flip -- --ignored --nocapture`
#[test]
#[ignore = "10 s per case; run by hand for the ADR-030 phase 5 numbers"]
fn perf_latency_flip_source() {
    let _hw = crate::hw_lock();
    let Some((api, dev)) = setup() else { return };
    let frames = flip_frames(&dev, 1920, 1080, 8);
    for (codec, fps) in [(Codec::H264, 60), (Codec::H264, 120)] {
        let (e50, e99, c50, c99, kbps) = measure(&api, &dev, codec, fps, 10, &frames);
        eprintln!(
            "flip {codec:?} 1080p{fps}: encode p50 {e50:.2} ms p99 {e99:.2} ms | convert p50 {c50:.2} ms p99 {c99:.2} ms | {kbps:.0} kbps (target 16000)"
        );
    }
}
