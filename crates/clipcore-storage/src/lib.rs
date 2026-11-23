//! SQLite metadata storage and file management.

use std::path::PathBuf;

use clipcore_common::{ClipCoreError, ClipMetadata};
use rusqlite::{Connection, params};
use tokio::task;

/// Default directory where clips and the metadata database live.
///
/// Windows: `%USERPROFILE%\Videos\ClipCore`
/// Other platforms: `$HOME/Videos/ClipCore`
pub fn default_clip_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Videos").join("ClipCore")
}

/// Default SQLite database path used by the engine and the desktop app.
pub fn default_db_path() -> PathBuf {
    default_clip_dir().join("clips.db")
}

/// Default engine configuration file.
///
/// Windows: `%APPDATA%\ClipCore\config.toml`
/// Other platforms: `$HOME/.config/ClipCore/config.toml` (`APPDATA` is unset there).
pub fn default_config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(|home| PathBuf::from(home).join("AppData").join("Roaming"))
        })
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ClipCore").join("config.toml")
}

/// Manages persistence of clip metadata using SQLite.
pub struct StorageManager {
    db_path: String,
}

impl StorageManager {
    /// Creates a new StorageManager and initializes the database.
    pub fn new(db_path: &str) -> Result<Self, ClipCoreError> {
        let manager = Self {
            db_path: db_path.to_string(),
        };
        manager.init_db()?;
        Ok(manager)
    }

    /// Initializes the SQLite database and creates the clips table if it doesn't exist.
    fn init_db(&self) -> Result<(), ClipCoreError> {
        let conn = Connection::open(&self.db_path)
            .map_err(|e| ClipCoreError::Storage(format!("Failed to open database: {}", e)))?;

        conn.execute(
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
            )",
            [],
        )
        .map_err(|e| ClipCoreError::Storage(format!("Failed to create table: {}", e)))?;

        Ok(())
    }

    /// Saves a new clip's metadata to the database.
    pub async fn save_clip(&self, metadata: ClipMetadata) -> Result<(), ClipCoreError> {
        let db_path = self.db_path.clone();
        task::spawn_blocking(move || {
            let conn = Connection::open(&db_path)
                .map_err(|e| ClipCoreError::Storage(format!("Failed to open database: {}", e)))?;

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
            ).map_err(|e| ClipCoreError::Storage(format!("Failed to insert clip: {}", e)))?;

            Ok(())
        }).await.map_err(|e| ClipCoreError::Storage(format!("Task join error: {}", e)))?
    }

    /// Retrieves all saved clips, ordered by creation time (newest first).
    pub async fn list_clips(&self) -> Result<Vec<ClipMetadata>, ClipCoreError> {
        let db_path = self.db_path.clone();
        task::spawn_blocking(move || {
            let conn = Connection::open(&db_path)
                .map_err(|e| ClipCoreError::Storage(format!("Failed to open database: {}", e)))?;

            let mut stmt = conn.prepare("SELECT id, start_timestamp, end_timestamp, file_path, resolution, fps, bitrate_kbps, quality_preset, created_at FROM clips ORDER BY created_at DESC")
                .map_err(|e| ClipCoreError::Storage(format!("Failed to prepare statement: {}", e)))?;

            let clip_iter = stmt.query_map([], |row| {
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
            }).map_err(|e| ClipCoreError::Storage(format!("Failed to query clips: {}", e)))?;

            let mut clips = Vec::new();
            for clip in clip_iter {
                clips.push(clip.map_err(|e| ClipCoreError::Storage(format!("Failed to read row: {}", e)))?);
            }
            Ok(clips)
        }).await.map_err(|e| ClipCoreError::Storage(format!("Task join error: {}", e)))?
    }

    /// Deletes a clip from the database by its ID.
    pub async fn delete_clip(&self, id: &str) -> Result<(), ClipCoreError> {
        let db_path = self.db_path.clone();
        let id = id.to_string();
        task::spawn_blocking(move || {
            let conn = Connection::open(&db_path)
                .map_err(|e| ClipCoreError::Storage(format!("Failed to open database: {}", e)))?;

            conn.execute("DELETE FROM clips WHERE id = ?1", [id])
                .map_err(|e| ClipCoreError::Storage(format!("Failed to delete clip: {}", e)))?;

            Ok(())
        })
        .await
        .map_err(|e| ClipCoreError::Storage(format!("Task join error: {}", e)))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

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
    fn default_config_path_is_clipcore_config_toml() {
        let path = default_config_path();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("config.toml")
        );
        assert_eq!(
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some("ClipCore")
        );
    }
}
