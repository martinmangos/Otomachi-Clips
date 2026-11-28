//! How fast an open encoder route really is on this PC, with synthetic frames.
//! Shared by the capability probe (ADR-033) and the diagnostic (ADR-031).

use std::time::{Duration, Instant};

use otomachi_common::OtomachiError;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use crate::encoder::{Session, bgra_texture};
use crate::ladder::Route;

/// Distinct synthetic frames cycled during the measurement.
const PATTERNS: usize = 8;

/// What one route did when fed as fast as it accepts frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Throughput {
    /// Encoded frames per second.
    pub fps: f64,
    /// Bitrate of the output at the nominal frame rate, in kbit/s.
    pub kbps: f64,
}

/// A moving gradient with noise, so rate control has real work.
fn pattern(width: usize, height: usize, index: usize) -> Vec<u8> {
    let mut seed = 0x2545_F491_u32.wrapping_add(index as u32);
    let mut pixels = vec![255u8; width * height * 4];
    for (i, px) in pixels.chunks_exact_mut(4).enumerate() {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let noise = (seed % 24) as usize;
        let (x, y) = (i % width, i / width);
        px[0] = ((x + index * 9) % 220 + noise) as u8;
        px[1] = ((y + index * 5) % 220 + noise) as u8;
        px[2] = (((x + y) / 2 + index * 7) % 220 + noise) as u8;
    }
    pixels
}

/// The frames in the form the route takes them.
enum Frames {
    Textures(Vec<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D>),
    /// Colour conversion on the CPU is left out of the measurement.
    Nv12(Vec<Vec<u8>>),
}

/// Feeds `session` for at least `measure_for` and one second of video, then
/// drains it. The session cannot be used afterwards.
pub(crate) fn measure(
    session: &mut Session,
    device: &ID3D11Device,
    measure_for: Duration,
) -> Result<Throughput, OtomachiError> {
    let s = session.settings;
    let (w, h) = (s.width as usize, s.height as usize);
    let patterns = (0..PATTERNS).map(|i| pattern(w, h, i));
    let frames = if session.route == Route::HardwareTexture {
        Frames::Textures(
            patterns
                .map(|f| bgra_texture(device, s.width, s.height, &f))
                .collect::<Result<_, _>>()?,
        )
    } else {
        Frames::Nv12(
            patterns
                .map(|f| crate::color::bgra_to_nv12(&f, w, h))
                .collect(),
        )
    };
    let step = s.frame_duration();
    let started = Instant::now();
    let (mut sent, mut received, mut bytes) = (0u32, 0u32, 0usize);
    // At least one second of video, so the bitrate is meaningful.
    while sent < s.fps || started.elapsed() < measure_for {
        let pts = i64::try_from(step.as_nanos() * u128::from(sent)).unwrap_or(i64::MAX);
        let slot = sent as usize % PATTERNS;
        let packets = match &frames {
            Frames::Textures(t) => {
                session.encode_texture(&t[slot], s.width, s.height, pts, step)?
            }
            Frames::Nv12(n) => session.encode_nv12(&n[slot], pts, step)?,
        };
        sent += 1;
        received += u32::try_from(packets.len()).unwrap_or(u32::MAX);
        bytes += packets.iter().map(|p| p.data.len()).sum::<usize>();
    }
    let rest = session.drain()?;
    let elapsed = started.elapsed().as_secs_f64();
    received += u32::try_from(rest.len()).unwrap_or(u32::MAX);
    bytes += rest.iter().map(|p| p.data.len()).sum::<usize>();
    if received != sent {
        return Err(OtomachiError::Encoding(format!(
            "sent {sent} frames, got {received} packets"
        )));
    }
    let video_seconds = f64::from(sent) / f64::from(s.fps);
    Ok(Throughput {
        fps: f64::from(received) / elapsed,
        kbps: bytes as f64 * 8.0 / 1000.0 / video_seconds,
    })
}
