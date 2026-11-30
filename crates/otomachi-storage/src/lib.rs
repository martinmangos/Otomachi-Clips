//! SQLite metadata storage and file management.

use std::path::{Path, PathBuf};
use std::time::Duration;

use otomachi_common::{ClipMetadata, OtomachiError};
use rusqlite::{Connection, OptionalExtension, Row, params};
use tokio::task;

/// Extensions a clip can have on disk. Only files with these extensions are
/// ever removed by [`StorageManager::delete_clip_and_files`].
const CLIP_FILE_EXTENSIONS: [&str; 4] = ["mp4", "clip", "h264", "jpg"];

/// Schema version written to `PRAGMA user_version` by this build.
///
/// 1 — `clips` table plus the `clips_created_at` index.
const SCHEMA_VERSION: i64 = 1;

/// How long a connection waits for another one's write lock before failing.
///
/// The engine and the dashboard open separate connections on the same file, so
/// a save and a library refresh can overlap.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Bytes available to the current user on the volume that holds `dir`.
///
/// Windows: `GetDiskFreeSpaceExW`. Other platforms and failed queries return
/// `None`, and callers must treat that as "unknown", never as "no space".
#[allow(unsafe_code)]
pub fn free_space_bytes(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        use windows::core::PCWSTR;

        let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut available = 0_u64;
        // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the
        // call; the optional output pointers are null.
        unsafe {
            GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut available), None, None).ok()?;
        }
        Some(available)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}

/// Default directory where clips and the metadata database live.
///
/// Windows: `%USERPROFILE%\Videos\OtomachiClips`
/// Other platforms: `$HOME/Videos/OtomachiClips`
pub fn default_clip_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Videos").join("OtomachiClips")
}

/// Default SQLite database path used by the engine and the desktop app.
pub fn default_db_path() -> PathBuf {
    default_clip_dir().join("clips.db")
}

/// Default engine configuration file.
///
/// Windows: `%APPDATA%\OtomachiClips\config.toml`
/// Other platforms: `$HOME/.config/OtomachiClips/config.toml` (`APPDATA` is unset there).
pub fn default_config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(|home| PathBuf::from(home).join("AppData").join("Roaming"))
        })
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("OtomachiClips").join("config.toml")
}

/// Pre-rename (`ClipCore`) folders paired with their current `OtomachiClips` names:
/// the config folder under `%APPDATA%` (holds `config.toml` and `logs`) and the clip library.
fn legacy_dirs() -> [(PathBuf, PathBuf); 2] {
    let appdata = default_config_path()
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let videos = default_clip_dir()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    [
        (appdata.join("ClipCore"), appdata.join("OtomachiClips")),
        (videos.join("ClipCore"), default_clip_dir()),
    ]
}

/// Moves the pre-rename `ClipCore` folders to their `OtomachiClips` names at startup.
/// Never copies or deletes; a folder that cannot be moved is left as it is.
pub fn migrate_legacy_dirs() {
    migrate_dirs(&legacy_dirs());
}

fn migrate_dirs(pairs: &[(PathBuf, PathBuf)]) {
    for (old, new) in pairs {
        if old.exists() && !new.exists() {
            if let Err(e) = std::fs::rename(old, new) {
                eprintln!(
                    "warning: could not move {} to {}: {e}",
                    old.display(),
                    new.display()
                );
            }
        }
    }
}

/// Maps a config `output_dir` that still names the legacy clip folder to the new one,
/// when only the new folder exists (the folder was moved by [`migrate_legacy_dirs`]).
pub fn remap_legacy_clip_dir(dir: PathBuf) -> PathBuf {
    let [_, (old, new)] = legacy_dirs();
    if dir == old && !old.exists() && new.exists() {
        new
    } else {
        dir
    }
}

/// Outcome of removing the files of a clip from disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemovedClipFiles {
    /// Files that existed and were deleted.
    pub removed: Vec<PathBuf>,
    /// Files that exist but resolve outside the clip directory; left untouched.
    pub skipped_outside: Vec<PathBuf>,
}

/// Manages persistence of clip metadata using SQLite.
#[derive(Clone)]
pub struct StorageManager {
    db_path: String,
    /// Clip folders besides the database folder (the user-chosen output folder).
    /// Files are only ever deleted inside the database folder or one of these.
    extra_clip_dirs: Vec<PathBuf>,
}

impl StorageManager {
    /// Creates a new StorageManager and initializes the database.
    pub fn new(db_path: &str) -> Result<Self, OtomachiError> {
        let manager = Self {
            db_path: db_path.to_string(),
            extra_clip_dirs: Vec::new(),
        };
        manager.init_db()?;
        Ok(manager)
    }

    /// Directory where clip files live: the directory that holds the database
    /// (the engine writes `clips.db` into its output directory).
    pub fn clip_dir(&self) -> PathBuf {
        Path::new(self.db_path.as_str())
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    }

    /// Allows one more clip folder (the configured output folder, which may
    /// differ from the database folder). Must be an absolute path; anything
    /// else is ignored so a relative or empty value can never widen the rule.
    pub fn add_clip_dir(&mut self, dir: &Path) {
        if dir.is_absolute() && !self.extra_clip_dirs.iter().any(|d| d == dir) {
            self.extra_clip_dirs.push(dir.to_path_buf());
        }
    }

    /// Folders clip files may be read from and deleted in: the database
    /// folder first, then the added ones.
    fn allowed_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.clip_dir()];
        dirs.extend(self.extra_clip_dirs.iter().cloned());
        dirs
    }

    /// Resolves a clip's `file_path` to a canonical path inside the clip
    /// directory (or an added one, see [`Self::add_clip_dir`]). Fails if the
    /// file does not exist or lies outside those directories (relative `..`
    /// segments and symlinks are resolved first).
    pub fn resolve_clip_file(&self, file_path: &str) -> Result<PathBuf, OtomachiError> {
        let dirs = self.allowed_dirs();
        let clip_dir = dirs[0].canonicalize().map_err(|e| {
            OtomachiError::Storage(format!("Failed to resolve clip directory: {e}"))
        })?;
        let resolved = clip_dir
            .join(file_path)
            .canonicalize()
            .map_err(|e| OtomachiError::Storage(format!("Clip file not found: {e}")))?;
        if !canonical_roots(&dirs)
            .iter()
            .any(|r| resolved.starts_with(r))
        {
            return Err(OtomachiError::Storage(
                "Clip file lies outside the clip directory".to_string(),
            ));
        }
        Ok(resolved)
    }

    /// Initializes the database and applies the pending schema migrations.
    fn init_db(&self) -> Result<(), OtomachiError> {
        let conn = open_db(&self.db_path)?;
        if let Some(parent) = self.clip_dir().parent() {
            remap_legacy_paths(&conn, &parent.join("ClipCore"), &self.clip_dir())?;
        }
        Ok(())
    }

    /// Saves a new clip's metadata to the database.
    pub async fn save_clip(&self, metadata: ClipMetadata) -> Result<(), OtomachiError> {
        let db_path = self.db_path.clone();
        task::spawn_blocking(move || {
            let conn = open_db(&db_path)?;

            conn.execute(
                "INSERT INTO clips (id, start_timestamp, end_timestamp, file_path, resolution, fps, bitrate_kbps, quality_preset, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    metadata.id,
                    metadata.start_timestamp,
                    metadata.end_timestamp,
                    metadata.file_path,
                    metadata.resolution,
                    metadata.fps,
                    metadata.bitrate_kbps,
                    metadata.quality_preset,
                    metadata.created_at,
                ],
            ).map_err(|e| OtomachiError::Storage(format!("Failed to insert clip: {}", e)))?;

            Ok(())
        }).await.map_err(|e| OtomachiError::Storage(format!("Task join error: {}", e)))?
    }

    /// Retrieves all saved clips, ordered by creation time (newest first).
    pub async fn list_clips(&self) -> Result<Vec<ClipMetadata>, OtomachiError> {
        let db_path = self.db_path.clone();
        task::spawn_blocking(move || {
            let conn = open_db(&db_path)?;

            let mut stmt = conn.prepare("SELECT id, start_timestamp, end_timestamp, file_path, resolution, fps, bitrate_kbps, quality_preset, created_at FROM clips ORDER BY created_at DESC")
                .map_err(|e| OtomachiError::Storage(format!("Failed to prepare statement: {}", e)))?;

            let clip_iter = stmt.query_map([], clip_from_row)
                .map_err(|e| OtomachiError::Storage(format!("Failed to query clips: {}", e)))?;

            let mut clips = Vec::new();
            for clip in clip_iter {
                clips.push(clip.map_err(|e| OtomachiError::Storage(format!("Failed to read row: {}", e)))?);
            }
            Ok(clips)
        }).await.map_err(|e| OtomachiError::Storage(format!("Task join error: {}", e)))?
    }

    /// Retrieves one clip by ID, or `None` if it does not exist.
    pub async fn get_clip(&self, id: &str) -> Result<Option<ClipMetadata>, OtomachiError> {
        let db_path = self.db_path.clone();
        let id = id.to_string();
        task::spawn_blocking(move || {
            let conn = open_db(&db_path)?;

            conn.query_row(
                "SELECT id, start_timestamp, end_timestamp, file_path, resolution, fps, bitrate_kbps, quality_preset, created_at FROM clips WHERE id = ?1",
                [id],
                clip_from_row,
            )
            .optional()
            .map_err(|e| OtomachiError::Storage(format!("Failed to query clip: {e}")))
        })
        .await
        .map_err(|e| OtomachiError::Storage(format!("Task join error: {e}")))?
    }

    /// Deletes a clip from the database by its ID.
    ///
    /// Only the metadata row is removed; see [`Self::delete_clip_and_files`]
    /// for the complete removal.
    pub async fn delete_clip(&self, id: &str) -> Result<(), OtomachiError> {
        let db_path = self.db_path.clone();
        let id = id.to_string();
        task::spawn_blocking(move || {
            let conn = open_db(&db_path)?;

            conn.execute("DELETE FROM clips WHERE id = ?1", [id])
                .map_err(|e| OtomachiError::Storage(format!("Failed to delete clip: {}", e)))?;

            Ok(())
        })
        .await
        .map_err(|e| OtomachiError::Storage(format!("Task join error: {}", e)))?
    }

    /// Deletes a clip completely: its files on disk and its metadata row.
    ///
    /// The files removed are the one in `file_path` plus the siblings with the
    /// same base name and a clip extension (`.mp4`, `.clip`, `.h264`). Missing
    /// files are not an error. A file that resolves outside the clip directory
    /// is never touched and is listed in [`RemovedClipFiles::skipped_outside`].
    ///
    /// If a file exists but cannot be removed, the error is returned and the
    /// row is kept, so the operation can be retried. Fails if `id` is unknown.
    pub async fn delete_clip_and_files(&self, id: &str) -> Result<RemovedClipFiles, OtomachiError> {
        let db_path = self.db_path.clone();
        let clip_dirs = self.allowed_dirs();
        let id = id.to_string();
        task::spawn_blocking(move || {
            let conn = open_db(&db_path)?;

            let file_path: String = conn
                .query_row("SELECT file_path FROM clips WHERE id = ?1", [&id], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(|e| OtomachiError::Storage(format!("Failed to query clip: {e}")))?
                .ok_or_else(|| OtomachiError::Storage(format!("Clip not found: {id}")))?;

            let report = remove_clip_files(&clip_dirs, Path::new(&file_path))?;

            conn.execute("DELETE FROM clips WHERE id = ?1", [&id])
                .map_err(|e| OtomachiError::Storage(format!("Failed to delete clip: {e}")))?;

            Ok(report)
        })
        .await
        .map_err(|e| OtomachiError::Storage(format!("Task join error: {e}")))?
    }
}

/// Opens a connection with the busy timeout every operation uses.
///
/// Every open applies the pending migrations (a cheap `user_version` check once
/// current), so a `clips.db` deleted while the engine runs is recreated with its
/// schema instead of failing with `no such table: clips`.
fn open_db(path: &str) -> Result<Connection, OtomachiError> {
    let mut conn = Connection::open(path)
        .map_err(|e| OtomachiError::Storage(format!("Failed to open database: {e}")))?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| OtomachiError::Storage(format!("Failed to configure database: {e}")))?;
    migrate(&mut conn)?;
    Ok(conn)
}

/// Brings the schema up to [`SCHEMA_VERSION`] inside one transaction.
///
/// Databases created before versioning have `user_version = 0` and the table
/// already, so migration 1 is `CREATE ... IF NOT EXISTS` (it also adds the
/// index). A database from a newer build is rejected instead of being written
/// with a schema this build does not know.
fn migrate(conn: &mut Connection) -> Result<(), OtomachiError> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| OtomachiError::Storage(format!("Failed to read schema version: {e}")))?;
    if version > SCHEMA_VERSION {
        return Err(OtomachiError::Storage(format!(
            "database schema version {version} is newer than this build supports \
             ({SCHEMA_VERSION}); update OtomachiClips"
        )));
    }
    if version == SCHEMA_VERSION {
        return Ok(());
    }

    let tx = conn
        .transaction()
        .map_err(|e| OtomachiError::Storage(format!("Failed to start migration: {e}")))?;
    if version < 1 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS clips (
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
            CREATE INDEX IF NOT EXISTS clips_created_at ON clips (created_at DESC);",
        )
        .map_err(|e| OtomachiError::Storage(format!("Failed to migrate schema to 1: {e}")))?;
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(|e| OtomachiError::Storage(format!("Failed to record schema version: {e}")))?;
    tx.commit()
        .map_err(|e| OtomachiError::Storage(format!("Failed to commit migration: {e}")))
}

/// Rewrites `file_path`s under the pre-rename clip folder `old` to `new`, after
/// the folder was moved by [`migrate_legacy_dirs`]. Case-insensitive prefix;
/// a no-op unless `old` is gone and `new` exists, so it is idempotent.
fn remap_legacy_paths(conn: &Connection, old: &Path, new: &Path) -> Result<(), OtomachiError> {
    if old.exists() || !new.exists() {
        return Ok(());
    }
    let err = |e: rusqlite::Error| OtomachiError::Storage(format!("Failed to remap paths: {e}"));
    let old = old.to_string_lossy();
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT id, file_path FROM clips")
        .map_err(err)?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(err)?
        .collect::<Result<_, _>>()
        .map_err(err)?;
    for (id, path) in rows {
        let Some(head) = path.get(..old.len()) else {
            continue;
        };
        let rest = &path[old.len()..];
        if head.eq_ignore_ascii_case(&old) && rest.starts_with(['\\', '/']) {
            let fixed = format!("{}{rest}", new.display());
            conn.execute(
                "UPDATE clips SET file_path = ?1 WHERE id = ?2",
                (&fixed, &id),
            )
            .map_err(err)?;
        }
    }
    Ok(())
}

/// Maps a `clips` row (in the column order used by every query) to metadata.
fn clip_from_row(row: &Row<'_>) -> rusqlite::Result<ClipMetadata> {
    Ok(ClipMetadata {
        id: row.get(0)?,
        start_timestamp: row.get(1)?,
        end_timestamp: row.get(2)?,
        file_path: row.get(3)?,
        resolution: row.get(4)?,
        fps: row.get(5)?,
        bitrate_kbps: row.get(6)?,
        quality_preset: row.get(7)?,
        created_at: row.get(8)?,
    })
}

/// Paths that belong to a clip: `file_path` itself and its siblings with the
/// same base name and each clip extension. Empty if `file_path` does not have
/// a clip extension, so unrelated files (and the database) are never candidates.
fn clip_file_candidates(file_path: &Path) -> Vec<PathBuf> {
    let has_clip_extension = file_path.extension().is_some_and(|ext| {
        CLIP_FILE_EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    });
    if !has_clip_extension {
        return Vec::new();
    }

    let base = file_path.with_extension("");
    let mut candidates = vec![file_path.to_path_buf()];
    for ext in CLIP_FILE_EXTENSIONS {
        let sibling = base.with_extension(ext);
        if !candidates.contains(&sibling) {
            candidates.push(sibling);
        }
    }
    candidates
}

/// Canonical form of the folders that exist; one that cannot be resolved
/// (deleted drive, ...) allows nothing.
fn canonical_roots(dirs: &[PathBuf]) -> Vec<PathBuf> {
    dirs.iter().filter_map(|d| d.canonicalize().ok()).collect()
}

/// Removes the clip files that resolve inside one of `clip_dirs` (the first is
/// the primary one). Relative paths are taken relative to the primary folder.
fn remove_clip_files(
    clip_dirs: &[PathBuf],
    file_path: &Path,
) -> Result<RemovedClipFiles, OtomachiError> {
    let clip_dir = &clip_dirs[0];
    // The primary folder must resolve (as before); the others are optional.
    clip_dir
        .canonicalize()
        .map_err(|e| OtomachiError::Storage(format!("Failed to resolve clip directory: {e}")))?;
    let roots = canonical_roots(clip_dirs);
    let mut report = RemovedClipFiles::default();

    for candidate in clip_file_candidates(&clip_dir.join(file_path)) {
        if !candidate.is_file() {
            continue;
        }
        let Ok(resolved) = candidate.canonicalize() else {
            continue;
        };
        if !roots.iter().any(|root| resolved.starts_with(root)) {
            report.skipped_outside.push(candidate);
            continue;
        }
        // Remove the entry itself: if it is a link, the target is not touched.
        std::fs::remove_file(&candidate).map_err(|e| {
            OtomachiError::Storage(format!("Failed to delete {}: {e}", candidate.display()))
        })?;
        report.removed.push(candidate);
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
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
            quality_preset: "Balanced".to_string(),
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
            quality_preset: "Balanced".to_string(),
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
        let h264 = dir.path().join("100_a.h264");
        let other = dir.path().join("200_b.mp4");
        for path in [&mp4, &clip, &h264, &other] {
            touch(path);
        }
        manager
            .save_clip(sample_clip("a", mp4.to_str().unwrap()))
            .await
            .unwrap();

        let report = manager.delete_clip_and_files("a").await.unwrap();

        assert_eq!(report.removed.len(), 3);
        assert!(report.skipped_outside.is_empty());
        assert!(!mp4.exists());
        assert!(!clip.exists());
        assert!(!h264.exists());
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
                    ('old', 0, 1000, 'old.mp4', '1280x720', 60, 8000, 'Balanced', 1);",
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

    #[test]
    fn remap_legacy_paths_rewrites_prefix_once() {
        let root = tempdir().unwrap();
        let new = root.path().join("OtomachiClips");
        std::fs::create_dir_all(&new).unwrap();
        let old = root.path().join("ClipCore");
        let legacy = format!("{}\\a.mp4", old.display().to_string().to_uppercase());
        let other = "D:\\elsewhere\\b.mp4";
        let mgr = StorageManager::new(new.join("clips.db").to_str().unwrap()).unwrap();
        let conn = open_db(&mgr.db_path).unwrap();
        for (id, p) in [("1", legacy.as_str()), ("2", other)] {
            conn.execute(
                "INSERT INTO clips VALUES (?1, 0, 1, ?2, '1080p', 60, 1000, 'q', 0)",
                (id, p),
            )
            .unwrap();
        }
        let paths = || -> Vec<String> {
            conn.prepare("SELECT file_path FROM clips ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        for _ in 0..2 {
            remap_legacy_paths(&conn, &old, &new).unwrap();
            assert_eq!(paths(), [format!("{}\\a.mp4", new.display()), other.into()]);
        }
    }

    #[test]
    fn migrate_dirs_moves_old_only_and_leaves_other_cases_alone() {
        let root = tempdir().unwrap();
        let pair = |tag: &str| {
            (
                root.path().join(format!("ClipCore-{tag}")),
                root.path().join(format!("OtomachiClips-{tag}")),
            )
        };
        let (old_only, new_only) = pair("moved");
        let (both_old, both_new) = pair("both");
        let (none_old, none_new) = pair("none");

        std::fs::create_dir_all(&old_only).unwrap();
        std::fs::write(old_only.join("config.toml"), "x").unwrap();
        std::fs::create_dir_all(&both_old).unwrap();
        std::fs::write(both_old.join("old.txt"), "old").unwrap();
        std::fs::create_dir_all(&both_new).unwrap();
        std::fs::write(both_new.join("new.txt"), "new").unwrap();

        migrate_dirs(&[
            (old_only.clone(), new_only.clone()),
            (both_old.clone(), both_new.clone()),
            (none_old.clone(), none_new.clone()),
        ]);

        // Old only: moved, contents intact.
        assert!(!old_only.exists());
        assert_eq!(
            std::fs::read_to_string(new_only.join("config.toml")).unwrap(),
            "x"
        );
        // Both: nothing touched.
        assert_eq!(
            std::fs::read_to_string(both_old.join("old.txt")).unwrap(),
            "old"
        );
        assert_eq!(
            std::fs::read_to_string(both_new.join("new.txt")).unwrap(),
            "new"
        );
        assert!(!both_new.join("old.txt").exists());
        // None: no-op.
        assert!(!none_old.exists() && !none_new.exists());
    }
}
