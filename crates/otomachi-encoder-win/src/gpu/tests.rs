use super::converter::GpuConverter;
use super::pool::SlotPool;
use super::*;
use crate::color::bgra_to_nv12;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA,
    D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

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
    let tex = crate::encoder::bgra_texture(&dev, src as u32, src as u32, bgra).ok()?;
    let mut conv = GpuConverter::new(&dev, out as u32, out as u32).ok()?;
    let nv12 = conv
        .convert(&tex, src as u32, src as u32, 0)
        .expect("convert");
    assert_eq!(conv.texture_count(), 1, "only one slot has been requested");
    read_nv12(&dev, &ctx, &nv12, out)
}

/// Copies a `size`x`size` NV12 texture to memory, tightly packed.
fn read_nv12(
    dev: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    nv12: &ID3D11Texture2D,
    size: usize,
) -> Option<Vec<u8>> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: valid out-pointer.
    unsafe { nv12.GetDesc(&mut desc) };
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
        ..desc
    };
    let mut staging = None;
    // SAFETY: valid descriptor and out-pointer.
    unsafe { dev.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }.ok()?;
    let staging = staging?;
    // SAFETY: same size and format.
    unsafe { ctx.CopyResource(&staging, nv12) };
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: staging texture with CPU read access; unmapped below.
    unsafe { ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.ok()?;
    let pitch = mapped.RowPitch as usize;
    let rows = size * 3 / 2;
    // SAFETY: the mapping covers RowPitch * (height * 3 / 2) bytes until Unmap.
    let all = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * rows) };
    let packed = all
        .chunks(pitch)
        .flat_map(|row| row[..size].iter().copied())
        .collect();
    // SAFETY: balances the Map; `all` is not used afterwards.
    unsafe { ctx.Unmap(&staging, 0) };
    Some(packed)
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
    let _serial = crate::serial_media_test();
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
    let _serial = crate::serial_media_test();
    let (src, out) = (128, 64);
    let bgra = quadrants(src);
    let Some(gpu) = gpu_nv12(src, out, &bgra) else {
        eprintln!("skipped: no D3D11 video processor");
        return;
    };
    assert_close(&gpu, &bgra_to_nv12(&quadrants(out), out, out), out, 4);
}

#[test]
fn a_frame_read_back_comes_a_frame_late_with_its_own_pixels_and_time() {
    let _serial = crate::serial_media_test();
    // Not a multiple of 64, so mapped rows are likely to be padded.
    let size = 100;
    let Some((dev, _ctx)) = device() else {
        eprintln!("skipped: no D3D11 device");
        return;
    };
    let colours = quadrants(size);
    let black = vec![0; colours.len()];
    let texture = |pixels: &[u8]| {
        crate::encoder::bgra_texture(&dev, size as u32, size as u32, pixels).expect("texture")
    };
    let (first, second) = (texture(&colours), texture(&black));
    let Ok(mut readback) = Readback::new(&dev, size as u32, size as u32) else {
        eprintln!("skipped: no D3D11 video processor");
        return;
    };
    let step = std::time::Duration::from_millis(16);
    let crop = (size as u32, size as u32);
    readback.push(&first, crop, 1, step).expect("push");
    assert!(readback.pop_ready().expect("pop").is_none());
    readback.push(&second, crop, 2, step).expect("push");
    let frame = readback.pop_ready().expect("pop").expect("first frame");
    assert_eq!(frame.pts_ns, 1);
    assert_close(frame.nv12, &bgra_to_nv12(&colours, size, size), size, 4);
    let frame = readback.pop(0).expect("flush").expect("second frame");
    assert_eq!(frame.pts_ns, 2);
    assert_close(frame.nv12, &bgra_to_nv12(&black, size, size), size, 4);
    assert!(readback.pop(0).expect("flush").is_none());
}

#[test]
fn hardware_mft_encodes_gpu_textures_without_cpu_conversion() {
    let _serial = crate::serial_media_test();
    use crate::{EncoderOptions, EncoderSettings, MfVideoEncoder};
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
    let options = EncoderOptions {
        device: Some(dev),
        ..EncoderOptions::default()
    };
    let Ok(mut enc) = MfVideoEncoder::open(settings, options) else {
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
fn a_slot_comes_back_only_when_every_holder_releases_the_sample() {
    let _serial = crate::serial_media_test();
    let _mf = crate::mf::MfRuntime::start().expect("Media Foundation");
    let pool = SlotPool::new(2);
    let first = pool.take().expect("slot");
    let sample = pool.tracked_sample(first).expect("tracked sample");
    // A second holder, as an MFT that keeps the sample after ProcessInput.
    let held_by_mft = sample.clone();
    drop(sample);
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(pool.free_count(), 1, "still held: must not return");
    drop(held_by_mft);
    // The callback runs on a Media Foundation work queue thread.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while pool.free_count() < 2 {
        assert!(std::time::Instant::now() < deadline, "slot never returned");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        pool.take(),
        Some(first),
        "reuse a returned slot before allocating another"
    );
}
