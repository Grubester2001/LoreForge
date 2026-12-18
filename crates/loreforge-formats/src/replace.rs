//! Replacing a book file in one step: the new version is written next to it and renamed over
//! it, so a failed write never leaves a half-written book behind.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use crate::FormatError;

/// Replace the file at `path` with what `write` produces.
///
/// `write` receives a buffered writer for a temporary file in the same folder. Once it
/// returns, the temporary file is flushed to disk and renamed over `path`. Any error removes
/// the temporary file and leaves `path` untouched. Whatever reads the original file should be
/// moved into `write` (a `move` closure), so that it is closed when `write` returns, before
/// the rename: Windows may refuse to replace a file that is still open.
///
/// # Errors
///
/// Whatever `write` returns, and [`FormatError::Io`] if the temporary file cannot be created,
/// written or moved into place.
pub(crate) fn replace_file(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> Result<(), FormatError>,
) -> Result<(), FormatError> {
    let temporary = temporary_path(path);
    // The temporary file is closed at the end of this closure, before the rename, which
    // Windows needs.
    let written = (|| {
        let mut writer = BufWriter::new(File::create(&temporary)?);
        write(&mut writer)?;
        let file = writer
            .into_inner()
            .map_err(|error| FormatError::Io(error.into_error()))?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = written {
        // Best effort: the temporary file may not exist if creating it failed.
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        FormatError::Io(error)
    })
}

/// `book.epub` -> `book.epub.loreforge-tmp`, in the same folder so the final rename stays on
/// one volume.
fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".loreforge-tmp");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn replaced_files_hold_the_new_content() -> Result<(), FormatError> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("book.bin");
        std::fs::write(&path, b"old")?;

        replace_file(&path, |writer| Ok(writer.write_all(b"new")?))?;

        assert_eq!(std::fs::read(&path)?, b"new");
        assert!(!temporary_path(&path).exists());
        Ok(())
    }

    #[test]
    fn failed_writes_leave_the_original() -> Result<(), FormatError> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("book.bin");
        std::fs::write(&path, b"old")?;

        let result = replace_file(&path, |writer| {
            writer.write_all(b"partial")?;
            Err(FormatError::Invalid {
                format: "test",
                reason: "stopped",
            })
        });

        assert!(result.is_err());
        assert_eq!(std::fs::read(&path)?, b"old");
        assert!(!temporary_path(&path).exists());
        Ok(())
    }
}
