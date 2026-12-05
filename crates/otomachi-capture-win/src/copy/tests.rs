use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_USAGE_IMMUTABLE,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use super::*;

#[test]
fn staging_readback_visits_pitched_rows_and_can_map_again() {
    let (mut device, mut context) = (None, None);
    // SAFETY: valid out-pointers; WARP does not require a display or hardware adapter.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .expect("create WARP device");
    let (device, context) = (device.unwrap(), context.unwrap());
    let (width, height) = (65, 3);
    let row = width * 4;
    let pixels: Vec<u8> = (0..row * height).map(|i| (i % 251) as u8).collect();
    let description = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let input = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: row,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    // SAFETY: the descriptor matches the BGRA pixel slice and the out-pointer is valid.
    unsafe { device.CreateTexture2D(&description, Some(&input), Some(&mut texture)) }
        .expect("create BGRA texture");
    let texture = texture.unwrap();
    let mut staging = None;
    for _ in 0..2 {
        let stage = prepare_staging(&device, &mut staging, &texture).unwrap();
        with_texture_bytes(&context, stage, &texture, |src, w, h, pitch| {
            assert_eq!((w, h), (width, height));
            let row = row as usize;
            for y in 0..h as usize {
                assert_eq!(
                    &src[y * pitch..y * pitch + row],
                    &pixels[y * row..(y + 1) * row]
                );
            }
        })
        .expect("staging readback");
    }
}
