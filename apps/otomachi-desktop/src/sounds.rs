//! Voces al guardar (ADR-024): WAV en `sounds/` junto al exe (no van en git),
//! escalados por `sound_volume` en memoria y reproducidos con `PlaySoundW`.
//! Si falta la carpeta o un fichero, no suena nada (nunca un sonido de Windows).

#![allow(unsafe_code)]

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const OK_COUNT: usize = 6;
const NO_SPACE_PREFIX: &str = "No hay espacio en disco";
const NONE: usize = usize::MAX;

static LAST_OK: AtomicUsize = AtomicUsize::new(NONE);
/// `SND_MEMORY` needs the buffer alive until the next play replaces it.
#[cfg(windows)]
static PLAYING: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Random index in `0..n` that never equals `last`.
fn pick(last: usize, n: usize, seed: u64) -> usize {
    if last >= n {
        return (seed % n as u64) as usize;
    }
    let i = (seed % (n as u64 - 1)) as usize;
    if i >= last { i + 1 } else { i }
}

fn file_name(ok: bool, detail: &str, index: usize) -> String {
    match (ok, detail.starts_with(NO_SPACE_PREFIX)) {
        (true, _) => format!("ok_{}.wav", index + 1),
        (false, true) => "no_space.wav".to_string(),
        (false, false) => "error.wav".to_string(),
    }
}

fn dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("sounds")))
    {
        dirs.push(dir);
    }
    // Dev runs from target\release: the sounds live in the source tree.
    dirs.push(PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/sounds"
    )));
    dirs
}

/// Plays the voice for this result; false when no voice file is available.
pub fn play_result(ok: bool, detail: &str, volume: u8) -> bool {
    let index = if ok {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let i = pick(
            LAST_OK.load(Ordering::Relaxed),
            OK_COUNT,
            now.wrapping_mul(6364136223846793005) >> 20,
        );
        LAST_OK.store(i, Ordering::Relaxed);
        i
    } else {
        0
    };
    play_file(&file_name(ok, detail, index), volume)
}

fn play_file(name: &str, volume: u8) -> bool {
    let Some(bytes) = dirs()
        .into_iter()
        .find_map(|d| std::fs::read(d.join(name)).ok())
    else {
        return false;
    };
    let Some(wav) = scale(&bytes, volume) else {
        return false;
    };
    play_memory(wav)
}

#[cfg(windows)]
fn play_memory(wav: Vec<u8>) -> bool {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    use windows::core::PCWSTR;
    let Ok(mut slot) = PLAYING.lock() else {
        return false;
    };
    // SAFETY: with SND_MEMORY the pointer is a WAV image; `wav` is moved into
    // PLAYING below and stays alive until the next play replaces it.
    let ok = unsafe {
        PlaySoundW(
            PCWSTR(wav.as_ptr().cast()),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        )
    };
    *slot = wav;
    tracing::debug!(played = ok.as_bool(), "voice sound played");
    ok.as_bool()
}

#[cfg(not(windows))]
fn play_memory(_wav: Vec<u8>) -> bool {
    false
}

/// Scales PCM16 / PCM24 / float32 samples by `volume`% (0-100); None when the
/// bytes are not a WAV in one of those formats. The header is kept untouched.
fn scale(wav: &[u8], volume: u8) -> Option<Vec<u8>> {
    if wav.len() < 12 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return None;
    }
    let gain = f32::from(volume.min(100)) / 100.0;
    let (mut format, mut bits, mut data) = (0u16, 0u16, None);
    let mut pos = 12;
    while pos + 8 <= wav.len() {
        let size = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into().ok()?) as usize;
        let body = pos + 8;
        let end = body.checked_add(size)?.min(wav.len());
        match &wav[pos..pos + 4] {
            b"fmt " if end - body >= 16 => {
                format = u16::from_le_bytes([wav[body], wav[body + 1]]);
                bits = u16::from_le_bytes([wav[body + 14], wav[body + 15]]);
            }
            b"data" => data = Some(body..end),
            _ => {}
        }
        pos = end + (size & 1);
    }
    let mut out = wav.to_vec();
    let samples = &mut out[data?];
    match (format, bits) {
        (1, 16) => samples.chunks_exact_mut(2).for_each(|c| {
            let v = i16::from_le_bytes([c[0], c[1]]);
            c.copy_from_slice(&((f32::from(v) * gain).round() as i16).to_le_bytes());
        }),
        (1, 24) => samples.chunks_exact_mut(3).for_each(|c| {
            let v = i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8;
            c.copy_from_slice(&(((v as f32 * gain).round() as i32).to_le_bytes()[..3]));
        }),
        (3, 32) => samples.chunks_exact_mut(4).for_each(|c| {
            let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            c.copy_from_slice(&(v * gain).to_le_bytes());
        }),
        _ => return None,
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav16(samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut v = b"RIFF".to_vec();
        v.extend((36 + data.len() as u32).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend([1, 0, 1, 0]);
        v.extend(44100u32.to_le_bytes());
        v.extend(88200u32.to_le_bytes());
        v.extend([2, 0, 16, 0]);
        v.extend(b"data");
        v.extend((data.len() as u32).to_le_bytes());
        v.extend(data);
        v
    }

    #[test]
    fn pick_never_repeats_and_covers_all() {
        let mut last = NONE;
        let mut seen = [false; OK_COUNT];
        for seed in 0..500u64 {
            let i = pick(last, OK_COUNT, seed.wrapping_mul(6364136223846793005) >> 20);
            assert!(i < OK_COUNT && i != last);
            seen[i] = true;
            last = i;
        }
        assert!(seen.iter().all(|s| *s));
    }

    #[test]
    fn error_maps_to_voice_file() {
        assert_eq!(
            file_name(false, "No hay espacio en disco (D:)", 0),
            "no_space.wav"
        );
        assert_eq!(file_name(false, "buffer vacío", 0), "error.wav");
        assert_eq!(file_name(true, "", 2), "ok_3.wav");
    }

    #[test]
    fn scale_halves_samples_and_keeps_header() {
        let src = wav16(&[1000, -2000, i16::MAX]);
        let out = scale(&src, 50).unwrap();
        assert_eq!(out.len(), src.len());
        assert_eq!(out[..44], src[..44]);
        let s: Vec<i16> = out[44..]
            .chunks(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(s, [500, -1000, 16384]);
        assert!(scale(&src, 0).unwrap()[44..].iter().all(|b| *b == 0));
        assert!(scale(b"nope", 50).is_none());
    }

    #[test]
    fn missing_voice_plays_nothing() {
        assert!(!play_file("missing.wav", 45));
    }

    /// Manual: needs the imported voices and an audio device (`cargo test -- --ignored`).
    #[test]
    #[ignore = "plays audio"]
    fn real_playback_returns_true() {
        assert!(play_result(true, "", 45));
        assert!(play_result(false, "No hay espacio en disco", 45));
        assert!(!play_file("missing.wav", 45));
    }
}
