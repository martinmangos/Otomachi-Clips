//! The startup trial: a route counts only once it has produced a usable start
//! of stream (ADR-031). Announcing a codec, activating and accepting media
//! types prove nothing about that.

use otomachi_common::OtomachiError;
use otomachi_encoder::EncodedPacket;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use super::session::Session;
use crate::bitstream::config_is_complete;
use crate::ladder::Route;
use crate::settings::EncoderSettings;

/// Frames fed before giving up on a first packet. Low-latency encoders emit
/// from the first frame; this leaves room for slower start-ups.
const TRIAL_FRAMES: u32 = 30;

/// A `width`x`height` BGRA texture filled with `pixels`.
pub(crate) fn bgra_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> Result<ID3D11Texture2D, OtomachiError> {
    if pixels.len() != width as usize * height as usize * 4 {
        return Err(OtomachiError::Encoding("texture size mismatch".into()));
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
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
    let initial = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: width * 4,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    // SAFETY: the descriptor matches `pixels` (checked above), which outlives
    // the call.
    unsafe { device.CreateTexture2D(&desc, Some(&initial), Some(&mut texture)) }
        .map_err(|e| OtomachiError::Encoding(format!("CreateTexture2D(trial): {e}")))?;
    texture.ok_or_else(|| OtomachiError::Encoding("no trial texture".into()))
}

/// A grey NV12 frame (limited range black).
fn grey_nv12(settings: &EncoderSettings) -> Vec<u8> {
    let luma = settings.width as usize * settings.height as usize;
    let mut frame = vec![16u8; luma];
    frame.resize(luma + luma / 2, 128);
    frame
}

/// Whether `packets` start a stream that can be saved.
fn check_start(session: &Session, packets: &[EncodedPacket]) -> Result<(), OtomachiError> {
    let fail = |what: &str| Err(OtomachiError::Encoding(format!("startup trial: {what}")));
    let Some(first) = packets.first() else {
        return fail("no output");
    };
    if !first.is_keyframe {
        return fail("the first packet is not a keyframe");
    }
    let complete = session
        .codec_config
        .as_deref()
        .is_some_and(|c| config_is_complete(session.settings.codec, c));
    if !complete {
        return fail("incomplete codec configuration");
    }
    Ok(())
}

/// What the trial feeds the encoder.
enum Source {
    Texture(ID3D11Texture2D),
    Memory(Vec<u8>),
}

/// Encodes synthetic frames until the first packet and checks it. The session
/// is not reused afterwards.
pub(super) fn run(
    session: &mut Session,
    device: Option<&ID3D11Device>,
) -> Result<(), OtomachiError> {
    let s = session.settings;
    let source = match (session.route, device) {
        (Route::HardwareTexture, Some(device)) => {
            let black = vec![0u8; s.width as usize * s.height as usize * 4];
            Source::Texture(bgra_texture(device, s.width, s.height, &black)?)
        }
        _ => Source::Memory(grey_nv12(&s)),
    };
    let step = s.frame_duration();
    let mut packets = Vec::new();
    for index in 0..TRIAL_FRAMES {
        let pts = i64::try_from(step.as_nanos() * u128::from(index)).unwrap_or(i64::MAX);
        packets = match &source {
            Source::Texture(texture) => {
                session.encode_texture(texture, s.width, s.height, pts, step)?
            }
            Source::Memory(nv12) => session.encode_nv12(nv12, pts, step)?,
        };
        if !packets.is_empty() {
            break;
        }
    }
    if packets.is_empty() {
        packets = session.drain()?;
    }
    check_start(session, &packets)
}
