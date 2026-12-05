//! Saving clips and the files on disk.

use super::*;
use crate::artifact::storage_err;

pub(super) fn test_thumb() -> crate::thumbnail::Thumbnail {
    crate::thumbnail::downscale_bgra(&vec![80u8; 64 * 36 * 4], 64, 36).unwrap()
}

#[cfg(windows)]
#[tokio::test]
pub(super) async fn save_writes_a_thumbnail_next_to_the_clip() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
    service.start_replay().unwrap();
    for _ in 0..10 {
        service.record_tick();
    }
    service.handle_pipeline_event(PipelineEvent::Thumbnail(test_thumb()));
    let saved = service.save_replay("t", 5).await.unwrap();
    assert!(crate::thumbnail::thumbnail_path(&saved.path).is_file());
}

#[tokio::test]
pub(super) async fn thumbnail_failure_does_not_fail_the_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
    service.start_replay().unwrap();
    for _ in 0..10 {
        service.record_tick();
    }
    // A pixel buffer that does not match the size makes the JPEG encoder fail.
    let bad = crate::thumbnail::Thumbnail {
        bgr: Vec::new(),
        width: 64,
        height: 36,
    };
    service.handle_pipeline_event(PipelineEvent::Thumbnail(bad));
    let saved = service.save_replay("t", 5).await.unwrap();
    assert!(saved.path.is_file());
    assert!(!crate::thumbnail::thumbnail_path(&saved.path).exists());
}

#[tokio::test]
pub(super) async fn save_empty_buffer_fails() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
    let err = service.save_replay("empty", 10).await.unwrap_err();
    assert!(matches!(err, OtomachiError::Replay(_)));
}

#[test]
pub(super) fn sanitize_name_is_safe() {
    assert_eq!(sanitize_name("my clip/../x"), "my_clip____x");
    assert_eq!(sanitize_name("***"), "clip");
    assert_eq!(sanitize_name(""), "clip");
}

#[test]
pub(super) fn trim_drops_leading_non_keyframes() {
    let v = vec![
        pkt(0, false, vec![1]),
        pkt(1, false, vec![2]),
        pkt(2, true, vec![3]),
        pkt(3, false, vec![4]),
    ];
    let t = trim_to_first_keyframe(v);
    assert_eq!(t.len(), 2);
    assert!(t[0].is_keyframe);
    assert_eq!(t[0].pts, 2);
    assert!(trim_to_first_keyframe(vec![pkt(0, false, vec![1])]).is_empty());
    assert_eq!(trim_to_first_keyframe(vec![pkt(0, true, vec![1])]).len(), 1);
}

#[test]
pub(super) fn clip_file_v2_layout() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.clip");
    let packets = vec![pkt(100, true, vec![9, 8, 7]), pkt(200, false, vec![6])];
    write_clip_file(&path, &packets, &[0, 0, 0, 1, 0x67]).unwrap();
    let b = std::fs::read(&path).unwrap();

    assert_eq!(&b[..8], b"OTOMCLIP");
    assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(b[12..16].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(b[16..20].try_into().unwrap()), 5);
    assert_eq!(&b[20..25], &[0, 0, 0, 1, 0x67]);
    // first packet record
    assert_eq!(i64::from_le_bytes(b[25..33].try_into().unwrap()), 100);
    assert_eq!(
        u64::from_le_bytes(b[33..41].try_into().unwrap()),
        33_000_000
    );
    assert_eq!(b[41], 1);
    assert_eq!(u32::from_le_bytes(b[42..46].try_into().unwrap()), 3);
    assert_eq!(&b[46..49], &[9, 8, 7]);
    // second record: 8 + 8 + 1 + 4 + 1 bytes
    assert_eq!(b.len(), 49 + 22);
}

#[tokio::test]
pub(super) async fn simulated_save_keeps_clip_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 5;
    config.target_fps = 30;
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.start_replay().unwrap();
    for _ in 0..3 {
        service.record_tick();
    }
    let saved = service.save_replay("sim", 5).await.unwrap();
    assert_eq!(
        saved.path.extension().and_then(|e| e.to_str()),
        Some("clip")
    );
    assert!(!saved.path.with_extension("mp4").exists());
}

#[test]
pub(super) fn write_mp4_file_removes_partial_output_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.mp4");
    // Codec config without SPS/PPS: the muxer refuses and no file is left.
    let packets = vec![pkt(0, true, vec![0, 0, 0, 1, 0x65, 1])];
    assert!(
        write_mp4_file(
            &path,
            640,
            360,
            Codec::H264,
            &[0, 0, 0, 1, 0x65],
            &packets,
            None
        )
        .is_err()
    );
    assert!(!path.exists());
    assert!(part_files(dir.path()).is_empty());
}

pub(super) fn part_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|extension| extension == "part"))
        .collect()
}

#[tokio::test]
pub(super) async fn save_leaves_no_part_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.start_replay().unwrap();
    for _ in 0..10 {
        service.record_tick();
    }
    let saved = service.save_replay("atomic", 5).await.unwrap();
    assert!(saved.path.exists());
    assert!(part_files(dir.path()).is_empty());
}

#[test]
pub(super) fn startup_preserves_output_folder_files_owned_by_others() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("foo.mp4.part"), b"x").unwrap();
    std::fs::write(dir.path().join("keep.mp4"), b"x").unwrap();
    EngineService::new(small_config(), dir.path()).unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("foo.mp4.part")).unwrap(),
        b"x"
    );
    assert!(dir.path().join("keep.mp4").exists());
}

#[test]
pub(super) fn write_clip_file_failure_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    // Parent directory does not exist: creating the `.part` fails.
    let path = dir.path().join("missing").join("x.clip");
    assert!(write_clip_file(&path, &[pkt(0, true, vec![1])], &[]).is_err());
    assert!(!path.exists() && part_files(dir.path()).is_empty());
}

#[test]
fn competing_publishes_keep_the_first_clip_and_remove_only_their_own_staging_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("same.clip");
    std::thread::scope(|scope| {
        let write = |marker| write_clip_file(&path, &[pkt(0, true, vec![marker])], &[]);
        let other = scope.spawn(move || write(0xa1));
        let first = write(0xb2);
        let second = other.join().unwrap();
        assert_ne!(first.is_ok(), second.is_ok());
        let winning_data = if first.is_ok() { 0xb2 } else { 0xa1 };
        assert_eq!(std::fs::read(&path).unwrap().last(), Some(&winning_data));
    });
    assert!(part_files(dir.path()).is_empty());
}

#[test]
pub(super) fn required_clip_bytes_counts_every_copy_plus_the_margin() {
    assert_eq!(required_clip_bytes(0, 2), CLIP_SPACE_MARGIN);
    assert_eq!(required_clip_bytes(1_000, 2), 2_000 + CLIP_SPACE_MARGIN);
    assert_eq!(required_clip_bytes(1_000, 1), 1_000 + CLIP_SPACE_MARGIN);
    // Saturates instead of overflowing on absurd sizes.
    assert_eq!(required_clip_bytes(u64::MAX, 2), u64::MAX);
}

#[test]
pub(super) fn ensure_clip_space_rejects_an_impossible_clip() {
    let dir = tempfile::tempdir().unwrap();
    let err = ensure_clip_space(dir.path(), u64::MAX).unwrap_err();
    let message = err.to_string();
    assert!(message.contains("No hay espacio en disco"), "{message}");
    // A clip of a few bytes always fits in the temporary folder.
    assert!(ensure_clip_space(dir.path(), 1).is_ok());
    // An unknown volume never blocks the save.
    assert!(ensure_clip_space(&dir.path().join("missing"), u64::MAX).is_ok());
}

#[test]
pub(super) fn check_free_space_reports_the_missing_megabytes() {
    let mib = 1024 * 1024;
    let dir = Path::new("D:/clips");
    let err = check_free_space(dir, 500 * mib, Some(300 * mib)).unwrap_err();
    let message = err.to_string();
    assert!(message.contains("faltan 200 MB"), "{message}");
    assert!(message.contains("clips"), "{message}");
    assert!(check_free_space(dir, 500 * mib, Some(500 * mib)).is_ok());
}

#[test]
pub(super) fn failed_rename_leaves_no_clip_and_no_part() {
    let dir = tempfile::tempdir().unwrap();
    // The final name is an existing folder: the rename cannot succeed.
    let path = dir.path().join("x.clip");
    std::fs::create_dir(&path).unwrap();
    assert!(write_clip_file(&path, &[pkt(0, true, vec![1])], &[]).is_err());
    assert!(part_files(dir.path()).is_empty());
    assert!(path.is_dir());
}

#[test]
pub(super) fn storage_err_calls_a_full_disk_a_full_disk() {
    let full = std::io::Error::from_raw_os_error(112);
    assert!(storage_err(full).to_string().contains("disk full"));
    let handle_full = std::io::Error::from_raw_os_error(39);
    assert!(storage_err(handle_full).to_string().contains("disk full"));
    let other = std::io::Error::from_raw_os_error(5);
    assert!(!storage_err(other).to_string().contains("disk full"));
}

#[tokio::test]
pub(super) async fn failed_mp4_removes_the_clip_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.set_real_pipeline("monitor:0");
    service.start_replay().unwrap();
    service.handle_pipeline_event(PipelineEvent::Packet(otomachi_encoder::EncodedPacket {
        pts_ns: 0,
        duration: Duration::from_millis(33),
        data: vec![0, 0, 0, 1, 0x65, 1],
        is_keyframe: true,
    }));
    // No stream resolution: the MP4 step fails after the `.clip` was written.
    assert!(service.save_replay("orphan", 5).await.is_err());
    let files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
    assert!(
        files
            .iter()
            .all(|e| e.path().extension().is_none_or(|x| x != "clip"))
    );
    assert!(part_files(dir.path()).is_empty());
}

#[tokio::test]
pub(super) async fn saves_update_clip_counter_last_clip_and_last_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();

    // Empty buffer: the failure is visible in the status.
    assert!(service.save_quick("hotkey").await.is_err());
    let status = service.status();
    assert_eq!((status.clips_saved, status.last_clip), (0, None));
    assert!(status.last_save_error.unwrap().contains("empty"));

    service.start_replay().unwrap();
    for _ in 0..10 {
        service.record_tick();
    }
    let saved = service.save_quick("hotkey").await.unwrap();
    let status = service.status();
    assert_eq!(status.clips_saved, 1);
    assert_eq!(status.last_save_error, None);
    let last = status.last_clip.unwrap();
    assert_eq!(
        (last.id.as_str(), last.source.as_str()),
        (saved.id.as_str(), "hotkey")
    );
    assert_eq!(last.path, saved.path.to_string_lossy());
    assert!(last.duration_seconds > 0.3 && last.duration_seconds < 0.4);

    // Unknown labels count as "ui".
    service.save_replay_from("a", 5, "weird").await.unwrap();
    assert_eq!(service.status().clips_saved, 2);
    assert_eq!(service.status().last_clip.unwrap().source, "ui");
}
