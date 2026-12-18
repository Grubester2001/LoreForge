//! Rewriting ZIP archives with one entry replaced, shared by the formats that live in one
//! (EPUB, zipped FB2).

use std::io::{Read, Seek, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::FormatError;

/// Write a copy of `archive` to `target` with the entry `name` replaced by `content`.
///
/// Every other entry is copied without being decompressed and compressed again; the new entry
/// is deflated.
///
/// # Errors
///
/// [`FormatError::Zip`] if an entry cannot be read or written, [`FormatError::Io`] if `target`
/// cannot be written.
pub(crate) fn copy_replacing<R: Read + Seek, W: Write + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    content: &[u8],
    target: W,
) -> Result<(), FormatError> {
    let mut writer = ZipWriter::new(target);
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        if entry.name()? == name {
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            writer.start_file(name, options)?;
            writer.write_all(content)?;
        } else {
            writer.raw_copy_file(entry)?;
        }
    }
    writer.finish()?.flush()?;
    Ok(())
}
