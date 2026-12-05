//! Write an output on its destination volume and publish only after flushing.

use std::fs::File;
use std::io;
use std::path::Path;

use otomachi_common::OtomachiError;

/// The temporary file belongs to this attempt. Other processes may use the
/// same directory, so a destination collision is an error.
pub(crate) fn write_new(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), OtomachiError>,
) -> Result<(), OtomachiError> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
    let mut temp = staging_file(dir.unwrap_or_else(|| Path::new("."))).map_err(storage_err)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all().map_err(storage_err)?;
    temp.persist_noclobber(path)
        .map_err(|e| storage_err(e.error))?;
    Ok(())
}

pub(crate) fn staging_file(dir: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".otomachi-")
        .suffix(".part")
        .tempfile_in(dir)
}

pub(crate) fn storage_err(error: io::Error) -> OtomachiError {
    if matches!(error.raw_os_error(), Some(112 | 39)) {
        return OtomachiError::Storage(format!("disk full while writing the clip: {error}"));
    }
    OtomachiError::Storage(error.to_string())
}
