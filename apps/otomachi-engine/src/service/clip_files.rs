//! Writing clip files (`.clip` and MP4) safely: space checks and `.part` files.

use super::*;

/// Creates `dir` if needed and proves a file can be written there.
pub(super) fn prepare_clip_dir(dir: &Path) -> Result<(), OtomachiError> {
    let fail = |e: std::io::Error| {
        OtomachiError::Config(ConfigError::InvalidField {
            field: "output_dir",
            reason: format!("{} is not writable: {e}", dir.display()),
        })
    };
    std::fs::create_dir_all(dir).map_err(fail)?;
    let probe = dir.join(".otomachi-write-test");
    std::fs::write(&probe, b"").map_err(fail)?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

/// Bytes a packet adds to the `.clip` container besides its data
/// (`pts` + `duration` + `is_keyframe` + length).
pub(super) const CLIP_PACKET_OVERHEAD: u64 = 21;

/// Free bytes a clip needs beyond the encoded packets: MP4 boxes, the AAC
/// track and a floor that keeps the volume from filling up completely.
pub(super) const CLIP_SPACE_MARGIN: u64 = 200 * 1024 * 1024;

/// Bytes to keep free for a clip whose packets add up to `video_bytes` and
/// that is written `copies` times (`.clip` + `.mp4` in the real pipeline).
pub(super) fn required_clip_bytes(video_bytes: u64, copies: u64) -> u64 {
    video_bytes
        .saturating_mul(copies)
        .saturating_add(CLIP_SPACE_MARGIN)
}

/// Fails with a clear message when `dir` has less than `needed` free bytes.
///
/// An unknown free space (other platforms, unreadable volume) never blocks a
/// save: the write itself still reports a full disk through `storage_err`.
pub(super) fn ensure_clip_space(dir: &Path, needed: u64) -> Result<(), OtomachiError> {
    check_free_space(dir, needed, otomachi_storage::free_space_bytes(dir))
}

/// [`ensure_clip_space`] with the free bytes given (injectable for tests).
pub(super) fn check_free_space(
    dir: &Path,
    needed: u64,
    free: Option<u64>,
) -> Result<(), OtomachiError> {
    const MIB: u64 = 1024 * 1024;
    let Some(free) = free else {
        return Ok(());
    };
    if free < needed {
        return Err(OtomachiError::Storage(format!(
            "No hay espacio en disco: faltan {} MB en {}",
            (needed - free).div_ceil(MIB),
            dir.display()
        )));
    }
    Ok(())
}

pub(super) fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "clip".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

/// `.clip` container magic.
pub(super) const CLIP_MAGIC: &[u8; 8] = b"OTOMCLIP";

/// Current `.clip` format version (see docs/ARCHITECTURE.md).
pub(super) const CLIP_VERSION: u32 = 2;

/// Temp suffix of a file that is still being written.
pub(super) const PART_SUFFIX: &str = ".part";

/// Drops everything before the first keyframe (ADR-008).
///
/// Returns an empty vector if there is no keyframe.
pub fn trim_to_first_keyframe(mut packets: Vec<CompressedPacket>) -> Vec<CompressedPacket> {
    match packets.iter().position(|p| p.is_keyframe) {
        Some(0) => packets,
        Some(i) => packets.split_off(i),
        None => Vec::new(),
    }
}

/// Writes a `.clip` v2 file:
///
/// ```text
/// "OTOMCLIP" | u32 version=2 | u32 packet_count
/// u32 codec_config_len | codec_config bytes
/// per packet: i64 pts_ns | u64 duration_ns | u8 is_keyframe | u32 len | data
/// ```
/// All integers are little-endian.
pub(super) fn write_clip_file(
    path: &Path,
    packets: &[CompressedPacket],
    codec_config: &[u8],
) -> Result<(), OtomachiError> {
    let part = part_path(path);
    let result = (|| -> Result<(), OtomachiError> {
        let file = std::fs::File::create(&part).map_err(|e| {
            OtomachiError::Storage(format!("failed to create {}: {e}", part.display()))
        })?;
        let mut file = std::io::BufWriter::new(file);

        file.write_all(CLIP_MAGIC).map_err(storage_err)?;
        file.write_all(&CLIP_VERSION.to_le_bytes())
            .map_err(storage_err)?;
        file.write_all(&(packets.len() as u32).to_le_bytes())
            .map_err(storage_err)?;
        file.write_all(&(codec_config.len() as u32).to_le_bytes())
            .map_err(storage_err)?;
        file.write_all(codec_config).map_err(storage_err)?;

        for packet in packets {
            file.write_all(&packet.pts.to_le_bytes())
                .map_err(storage_err)?;
            file.write_all(&(packet.duration.as_nanos() as u64).to_le_bytes())
                .map_err(storage_err)?;
            file.write_all(&[u8::from(packet.is_keyframe)])
                .map_err(storage_err)?;
            file.write_all(&(packet.data.len() as u32).to_le_bytes())
                .map_err(storage_err)?;
            file.write_all(&packet.data).map_err(storage_err)?;
        }

        let file = file.into_inner().map_err(|e| storage_err(e.into_error()))?;
        file.sync_all().map_err(storage_err)?;
        drop(file); // close the handle before renaming (Windows)
        std::fs::rename(&part, path).map_err(storage_err)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// `<path>.part`: the temp name a file has until it is complete.
pub(super) fn part_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(PART_SUFFIX);
    PathBuf::from(name)
}

/// Removes a file, ignoring "not found".
pub(super) fn remove_quiet(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        warn!(path = %path.display(), "cannot remove file: {e}");
    }
}

/// Deletes leftover `*.part` files directly inside `dir` (crash leftovers).
pub(super) fn remove_stale_parts(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let is_part = path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(PART_SUFFIX));
        if is_part && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    info!(removed, dir = %dir.display(), "removed stale .part files");
}

/// Writes the playable MP4 export of the clip. A partial file is removed on
/// failure so no broken `.mp4` is left in the library folder.
/// Writes the `.mp4`. With `audio`, adds the AAC track; its frames are merged
/// with the video by pts (video first on ties), as the muxer expects.
pub(super) fn write_mp4_file(
    path: &Path,
    width: u32,
    height: u32,
    codec: Codec,
    codec_config: &[u8],
    packets: &[CompressedPacket],
    audio: Option<(&AudioTrackConfig, &[CompressedPacket])>,
) -> Result<(), OtomachiError> {
    let part = part_path(path);
    let result = (|| -> Result<(), OtomachiError> {
        let file = std::fs::File::create(&part).map_err(|e| {
            OtomachiError::Storage(format!("failed to create {}: {e}", part.display()))
        })?;
        let mut writer = Mp4Writer::new_with_codec(
            std::io::BufWriter::new(file),
            width,
            height,
            codec,
            codec_config,
        )?;
        let audio_frames: &[CompressedPacket] = match audio {
            Some((config, frames)) => {
                writer.add_audio_track(config.clone())?;
                frames
            }
            None => &[],
        };
        let mut next_audio = 0;
        for packet in packets {
            while let Some(frame) = audio_frames
                .get(next_audio)
                .filter(|frame| frame.pts < packet.pts)
            {
                writer.write_audio_sample(&frame.data, frame.pts, frame.duration)?;
                next_audio += 1;
            }
            writer.write_sample(
                &packet.data,
                packet.pts,
                packet.duration,
                packet.is_keyframe,
            )?;
        }
        for frame in &audio_frames[next_audio..] {
            writer.write_audio_sample(&frame.data, frame.pts, frame.duration)?;
        }
        let file = writer
            .finish()?
            .into_inner()
            .map_err(|e| storage_err(e.into_error()))?;
        file.sync_all().map_err(storage_err)?;
        drop(file); // close the handle before renaming (Windows)
        std::fs::rename(&part, path).map_err(storage_err)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

pub(super) fn storage_err(error: std::io::Error) -> OtomachiError {
    // ERROR_DISK_FULL / ERROR_HANDLE_DISK_FULL from WriteFile or the rename.
    if matches!(error.raw_os_error(), Some(112 | 39)) {
        return OtomachiError::Storage(format!("disk full while writing the clip: {error}"));
    }
    OtomachiError::Storage(error.to_string())
}
