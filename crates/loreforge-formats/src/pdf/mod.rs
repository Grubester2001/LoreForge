//! PDF files: the document information dictionary and the XMP metadata packet, read and
//! written the way Calibre does.
//!
//! Reading follows what Calibre's `ebook-meta` reports: the information dictionary as
//! `pdfinfo` prints it (each value up to its first line break; the subject becomes the first
//! tag), merged with the XMP packet, whose values win unless the dictionary was modified later.
//! Files encrypted with an empty user password (most "protected" PDFs, which only restrict
//! printing or copying) are decrypted as readers do.
//!
//! Writing appends an incremental update instead of rewriting the file, as PDF allows: the
//! original bytes, including any digital signatures, stay as they are, and only the new
//! information dictionary, XMP packet and (if it had none) catalog are added.

mod crypt;
mod file;
mod filters;
mod object;
mod parse;
mod read;
mod text;
mod write;
mod xmp;

use std::path::Path;

use jiff::Timestamp;

use self::file::PdfFile;
use crate::{BookMetadata, FormatError, ReadContext};

/// Read the metadata of the PDF at `path`.
///
/// # Arguments
///
/// * `path` - The PDF file.
///
/// # Returns
///
/// The title, authors, tags, series, publisher, publication date, languages, identifiers,
/// description and rating, as Calibre reads them.
///
/// # Errors
///
/// [`FormatError::Io`] if the file cannot be read, [`FormatError::Invalid`] if it is not a
/// readable PDF, and [`FormatError::Encrypted`] if it needs a password.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let metadata = loreforge_formats::pdf::read_metadata(Path::new("book.pdf"))?;
/// println!("{:?} by {:?}", metadata.title, metadata.authors);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(path: &Path) -> Result<BookMetadata, FormatError> {
    read_metadata_with(path, &ReadContext::now())
}

/// Read the metadata of the PDF at `path` with an explicit [`ReadContext`].
///
/// # Errors
///
/// As [`read_metadata`].
pub fn read_metadata_with(path: &Path, context: &ReadContext) -> Result<BookMetadata, FormatError> {
    let mut pdf = PdfFile::open(path)?;
    read::read(&mut pdf, context)
}

/// Write `metadata` into the PDF at `path`.
///
/// The fields go into both the information dictionary (title, authors, keywords) and the XMP
/// packet (every field), appended as an incremental update. Other information entries and
/// XMP properties are kept; the subject is removed when there are no tags, because readers
/// would otherwise show it as a tag. If the write fails, the file is cut back to its original
/// length.
///
/// # Errors
///
/// As [`read_metadata`], plus [`FormatError::Io`] if the file cannot be written and
/// [`FormatError::Invalid`] if it has no document catalog to attach the metadata to.
pub fn write_metadata(path: &Path, metadata: &BookMetadata) -> Result<(), FormatError> {
    write::write(path, metadata, Timestamp::now())
}

#[cfg(test)]
mod tests;
