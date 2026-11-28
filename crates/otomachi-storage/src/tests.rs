use super::*;
use tempfile::{NamedTempFile, tempdir};

#[tokio::test]
async fn test_storage_manager_lifecycle() {
    let temp_file = NamedTempFile::new().unwrap();
    let db_path = temp_file.path().to_str().unwrap();

    let manager = StorageManager::new(db_path).unwrap();

    let clip = ClipMetadata {
        id: "test-uuid".to_string(),
        start_timestamp: 1000,
        end_timestamp: 2000,
        file_path: "/tmp/test.mp4".to_string(),
        resolution: "1920x1080".to_string(),
        fps: 60,
        bitrate_kbps: 16000,
        quality_preset: "equilibrado".to_string(),
        created_at: 1600000000,
    };

    // Test Save
    manager.save_clip(clip.clone()).await.unwrap();

    // Test List
    let clips = manager.list_clips().await.unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].id, "test-uuid");
    assert_eq!(clips[0].file_path, "/tmp/test.mp4");

    // Test Delete
    manager.delete_clip("test-uuid").await.unwrap();
    let clips_after = manager.list_clips().await.unwrap();
    assert_eq!(clips_after.len(), 0);
}

#[test]
fn default_config_path_is_otomachi_config_toml() {
    let path = default_config_path();
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("config.toml")
    );
    assert_eq!(
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str()),
        Some("OtomachiClips")
    );
}

fn sample_clip(id: &str, file_path: &str) -> ClipMetadata {
    ClipMetadata {
        id: id.to_string(),
        start_timestamp: 0,
        end_timestamp: 1_000,
        file_path: file_path.to_string(),
        resolution: "1920x1080".to_string(),
        fps: 60,
        bitrate_kbps: 16000,
        quality_preset: "equilibrado".to_string(),
        created_at: 1_600_000_000,
    }
}

fn touch(path: &Path) {
    std::fs::write(path, b"clip data").unwrap();
}

fn manager_in(dir: &Path) -> StorageManager {
    StorageManager::new(dir.join("clips.db").to_str().unwrap()).unwrap()
}

#[test]
fn clip_dir_is_the_database_directory() {
    let dir = tempdir().unwrap();
    let manager = manager_in(dir.path());
    assert_eq!(manager.clip_dir(), dir.path());
}

#[tokio::test]
async fn get_clip_returns_saved_clip_or_none() {
    let dir = tempdir().unwrap();
    let manager = manager_in(dir.path());
    manager
        .save_clip(sample_clip("g1", "g1.mp4"))
        .await
        .unwrap();

    let found = manager.get_clip("g1").await.unwrap().expect("clip exists");
    assert_eq!(found.file_path, "g1.mp4");
    assert!(manager.get_clip("nope").await.unwrap().is_none());
}

#[tokio::test]
async fn delete_clip_and_files_removes_row_and_clip_files() {
    let dir = tempdir().unwrap();
    let manager = manager_in(dir.path());
    let mp4 = dir.path().join("100_a.mp4");
    let clip = dir.path().join("100_a.clip");
    let other = dir.path().join("200_b.mp4");
    for path in [&mp4, &clip, &other] {
        touch(path);
    }
    manager
        .save_clip(sample_clip("a", mp4.to_str().unwrap()))
        .await
        .unwrap();

    let report = manager.delete_clip_and_files("a").await.unwrap();

    assert_eq!(report.removed.len(), 2);
    assert!(report.skipped_outside.is_empty());
    assert!(!mp4.exists());
    assert!(!clip.exists());
    assert!(other.exists(), "files of other clips must stay");
    assert!(manager.list_clips().await.unwrap().is_empty());
}

#[tokio::test]
async fn delete_clip_and_files_removes_the_thumbnail() {
    let dir = tempdir().unwrap();
    let manager = manager_in(dir.path());
    let mp4 = dir.path().join("100_a.mp4");
    let jpg = dir.path().join("100_a.jpg");
    touch(&mp4);
    touch(&jpg);
    manager
        .save_clip(sample_clip("a", mp4.to_str().unwrap()))
        .await
        .unwrap();
    manager.delete_clip_and_files("a").await.unwrap();
    assert!(!mp4.exists() && !jpg.exists());
}

#[tokio::test]
async fn delete_clip_and_files_removes_simulated_clip_file() {
    let dir = tempdir().unwrap();
    let manager = manager_in(dir.path());
    let clip = dir.path().join("300_sim.clip");
    touch(&clip);
    manager
        .save_clip(sample_clip("sim", clip.to_str().unwrap()))
        .await
        .unwrap();

    let report = manager.delete_clip_and_files("sim").await.unwrap();

    assert_eq!(report.removed, vec![clip.clone()]);
    assert!(!clip.exists());
}

#[tokio::test]
async fn delete_clip_and_files_ignores_missing_files() {
    let dir = tempdir().unwrap();
    let manager = manager_in(dir.path());
    let gone = dir.path().join("gone.mp4");
    manager
        .save_clip(sample_clip("gone", gone.to_str().unwrap()))
        .await
        .unwrap();

    let report = manager.delete_clip_and_files("gone").await.unwrap();

    assert!(report.removed.is_empty());
    assert!(report.skipped_outside.is_empty());
    assert!(manager.list_clips().await.unwrap().is_empty());
}

#[tokio::test]
async fn delete_clip_and_files_never_touches_files_outside_clip_dir() {
    let root = tempdir().unwrap();
    let clips = root.path().join("clips");
    std::fs::create_dir(&clips).unwrap();
    let manager = manager_in(&clips);
    let outside = root.path().join("secret.mp4");
    touch(&outside);

    // Absolute path outside the clip directory.
    manager
        .save_clip(sample_clip("abs", outside.to_str().unwrap()))
        .await
        .unwrap();
    // Same file reached through a relative traversal.
    manager
        .save_clip(sample_clip("rel", "../secret.mp4"))
        .await
        .unwrap();

    let report = manager.delete_clip_and_files("abs").await.unwrap();
    assert!(report.removed.is_empty());
    assert_eq!(report.skipped_outside, vec![outside.clone()]);
    assert!(outside.exists());

    let report = manager.delete_clip_and_files("rel").await.unwrap();
    assert!(report.removed.is_empty());
    assert_eq!(report.skipped_outside.len(), 1);
    assert!(outside.exists());

    // Both rows are gone even though the outside file was kept.
    assert!(manager.list_clips().await.unwrap().is_empty());
}

#[tokio::test]
async fn delete_clip_and_files_keeps_database_and_unknown_extensions() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("clips.db");
    let manager = manager_in(dir.path());
    let notes = dir.path().join("notes.txt");
    touch(&notes);

    // A row pointing at the database itself has no clip extension.
    manager
        .save_clip(sample_clip("db", db.to_str().unwrap()))
        .await
        .unwrap();
    let report = manager.delete_clip_and_files("db").await.unwrap();
    assert!(report.removed.is_empty());
    assert!(db.exists(), "the database must never be removed");

    manager
        .save_clip(sample_clip("txt", notes.to_str().unwrap()))
        .await
        .unwrap();
    let report = manager.delete_clip_and_files("txt").await.unwrap();
    assert!(report.removed.is_empty());
    assert!(notes.exists());
}

#[tokio::test]
async fn delete_clip_and_files_fails_for_unknown_id() {
    let dir = tempdir().unwrap();
    let manager = manager_in(dir.path());
    assert!(manager.delete_clip_and_files("missing").await.is_err());
}

#[test]
fn resolve_clip_file_accepts_inside_and_rejects_outside() {
    let root = tempdir().unwrap();
    let clips = root.path().join("clips");
    std::fs::create_dir(&clips).unwrap();
    let manager = manager_in(&clips);
    let inside = clips.join("in.mp4");
    touch(&inside);
    touch(&root.path().join("out.mp4"));

    assert_eq!(
        manager.resolve_clip_file("in.mp4").unwrap(),
        inside.canonicalize().unwrap()
    );
    assert!(manager.resolve_clip_file("../out.mp4").is_err());
    assert!(manager.resolve_clip_file("missing.mp4").is_err());
}

#[tokio::test]
async fn added_clip_dir_allows_deleting_there_but_nowhere_else() {
    let root = tempdir().unwrap();
    let lib = root.path().join("lib");
    let videos = root.path().join("videos");
    let other = root.path().join("other");
    for d in [&lib, &videos, &other] {
        std::fs::create_dir(d).unwrap();
    }
    let mut manager = manager_in(&lib);
    let in_videos = videos.join("a.mp4");
    let in_other = other.join("b.mp4");
    touch(&in_videos);
    touch(&in_other);
    manager
        .save_clip(sample_clip("a", in_videos.to_str().unwrap()))
        .await
        .unwrap();
    manager
        .save_clip(sample_clip("b", in_other.to_str().unwrap()))
        .await
        .unwrap();

    // Before the folder is allowed, nothing outside the database folder is removed.
    assert!(
        manager
            .resolve_clip_file(in_videos.to_str().unwrap())
            .is_err()
    );
    let report = manager.delete_clip_and_files("a").await.unwrap();
    assert!(report.removed.is_empty() && in_videos.exists());
    manager
        .save_clip(sample_clip("a2", in_videos.to_str().unwrap()))
        .await
        .unwrap();

    manager.add_clip_dir(&videos);
    manager.add_clip_dir(Path::new("relative")); // ignored: not absolute
    assert!(
        manager
            .resolve_clip_file(in_videos.to_str().unwrap())
            .is_ok()
    );
    let report = manager.delete_clip_and_files("a2").await.unwrap();
    assert_eq!(report.removed.len(), 1);
    assert!(!in_videos.exists());

    // A folder that was never allowed stays protected.
    let report = manager.delete_clip_and_files("b").await.unwrap();
    assert!(report.removed.is_empty());
    assert_eq!(report.skipped_outside.len(), 1);
    assert!(in_other.exists());
}

#[test]
fn fresh_database_records_the_schema_version_and_index() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("clips.db");
    let _manager = StorageManager::new(db.to_str().unwrap()).unwrap();

    let conn = Connection::open(&db).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let index: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'clips_created_at'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(index, 1);
}

#[tokio::test]
async fn unversioned_database_is_migrated_and_keeps_its_rows() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("clips.db");
    // A database written before versioning: table, one row, user_version 0.
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE clips (
                id TEXT PRIMARY KEY,
                start_timestamp INTEGER NOT NULL,
                end_timestamp INTEGER NOT NULL,
                file_path TEXT NOT NULL,
                resolution TEXT NOT NULL,
                fps INTEGER NOT NULL,
                bitrate_kbps INTEGER NOT NULL,
                quality_preset TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            INSERT INTO clips VALUES
                ('old', 0, 1000, 'old.mp4', '1280x720', 60, 8000, 'equilibrado', 1);",
        )
        .unwrap();
    }

    let manager = StorageManager::new(db.to_str().unwrap()).unwrap();
    let clips = manager.list_clips().await.unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].id, "old");

    let conn = Connection::open(&db).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
}

#[test]
fn database_from_a_newer_build_is_rejected() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("clips.db");
    {
        let conn = Connection::open(&db).unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
    }

    let err = match StorageManager::new(db.to_str().unwrap()) {
        Ok(_) => panic!("a newer schema must not be opened"),
        Err(err) => err,
    };
    assert!(err.to_string().contains("newer"), "unexpected error: {err}");
}

#[test]
fn free_space_of_an_existing_folder_is_known_on_windows() {
    let dir = tempdir().unwrap();
    let free = free_space_bytes(dir.path());
    #[cfg(windows)]
    assert!(free.is_some_and(|bytes| bytes > 0), "free space: {free:?}");
    #[cfg(not(windows))]
    assert!(free.is_none());
    assert!(free_space_bytes(&dir.path().join("missing")).is_none());
}

#[tokio::test]
async fn save_survives_clips_db_deleted_while_running() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("clips.db");
    let mgr = StorageManager::new(db.to_str().unwrap()).unwrap();
    std::fs::remove_file(&db).unwrap();
    let clip = ClipMetadata {
        id: "a".into(),
        start_timestamp: 0,
        end_timestamp: 1,
        file_path: "a.mp4".into(),
        resolution: "1080p".into(),
        fps: 60,
        bitrate_kbps: 1000,
        quality_preset: "q".into(),
        created_at: 0,
    };
    mgr.save_clip(clip).await.unwrap();
    assert_eq!(mgr.list_clips().await.unwrap().len(), 1);
}
