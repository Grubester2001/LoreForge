//! Reading entries of ZIP archives, and rewriting archives with some entries replaced or added,
//! shared by the formats that live in one (EPUB, zipped FB2, DOCX, CBZ, TXTZ and HTMLZ).

use std::io::{Read, Seek, Write};

use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::FormatError;

/// The bytes of the entry `name` (matched exactly), or `None` if the archive has no such entry.
///
/// # Errors
///
/// [`FormatError::Zip`] or [`FormatError::Io`] if the entry cannot be read.
pub(crate) fn entry_bytes<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Option<Vec<u8>>, FormatError> {
    let mut entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // `size()` only sizes the buffer, so a wrong value is harmless.
    let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
    entry.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Write a copy of `archive` to `target` with each `(name, content)` of `changes` in place of
/// the entry `name`, or added after the other entries if there is none.
///
/// Every other entry is copied without being decompressed and compressed again; changed and
/// added entries are deflated.
///
/// # Errors
///
/// [`FormatError::Zip`] if an entry cannot be read or written, [`FormatError::Io`] if `target`
/// cannot be written.
pub(crate) fn copy_changing<R: Read + Seek, W: Write + Seek>(
    archive: &mut ZipArchive<R>,
    changes: &[(&str, &[u8])],
    target: W,
) -> Result<(), FormatError> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut writer = ZipWriter::new(target);
    let mut written = vec![false; changes.len()];
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        let change = changes
            .iter()
            .position(|&(name, _)| entry.name().is_ok_and(|entry_name| entry_name == name));
        if let Some(change) = change {
            let (name, content) = changes[change];
            writer.start_file(name, options)?;
            writer.write_all(content)?;
            written[change] = true;
        } else {
            writer.raw_copy_file(entry)?;
        }
    }
    for (&(name, content), _) in changes.iter().zip(&written).filter(|(_, done)| !**done) {
        writer.start_file(name, options)?;
        writer.write_all(content)?;
    }
    writer.finish()?.flush()?;
    Ok(())
}
