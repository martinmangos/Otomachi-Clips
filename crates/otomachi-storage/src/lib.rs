//! SQLite metadata storage and file management.

use std::path::{Path, PathBuf};
use std::time::Duration;

use otomachi_common::{ClipMetadata, OtomachiError};
use rusqlite::{Connection, OptionalExtension, Row, params};
use tokio::task;

/// Extensions a clip can have on disk. Only files with these extensions are
/// ever removed by [`StorageManager::delete_clip_and_files`].
const CLIP_FILE_EXTENSIONS: [&str; 3] = ["mp4", "clip", "jpg"];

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
#[allow(unsafe_code, reason = "GetDiskFreeSpaceExW")]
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
        open_db(&self.db_path).map(drop)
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
    /// same base name and a clip extension (`.mp4`, `.clip`). Missing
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
mod tests;
