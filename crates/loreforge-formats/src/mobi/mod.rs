//! MOBI, AZW and AZW3 (KF8) files: the metadata lives in the EXTH block of the first record,
//! read and written the way Calibre does.
//!
//! Reading follows Calibre's `ebook-meta`: the full title (EXTH 503 if present, else the
//! header's), authors (with "Last, First" turned around), publisher, description, ISBN,
//! subjects as tags, publication date, ASIN (as the `mobi-asin` identifier) and language (EXTH
//! 524, else the header's Windows language id). MOBI files have no place for a series, rating,
//! title sort or other identifiers, so those are never read or written.
//!
//! Writing rebuilds the first record with a new EXTH block and title, as Calibre does, and
//! copies every other record unchanged; EXTH records LoreForge does not manage (cover
//! pointers, KF8 boundaries, Kindle settings) are kept. In a joint MOBI/KF8 file the KF8
//! header, which newer Kindles read, is updated too. The file is replaced in one step, so a
//! failed write leaves the original intact. Books with DRM can be read but not changed.

mod book;
mod read;
mod text;
mod write;

use std::path::Path;

use self::book::{Database, Header, invalid};
use crate::{BookMetadata, FormatError, ReadContext};

/// Read the metadata of the MOBI, AZW or AZW3 book at `path`, reading dates in the system time
/// zone.
///
/// # Arguments
///
/// * `path` - The book file.
///
/// # Returns
///
/// The title, authors, author sort (for names stored as "Last, First"), tags, publisher,
/// publication date, language, ISBN and ASIN, as Calibre reads them.
///
/// # Errors
///
/// [`FormatError::Io`] if the file cannot be read and [`FormatError::Invalid`] if it is not a
/// MOBI or Palm DOC book.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let metadata = loreforge_formats::mobi::read_metadata(Path::new("book.azw3"))?;
/// println!("{:?} by {:?}", metadata.title, metadata.authors);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(path: &Path) -> Result<BookMetadata, FormatError> {
    read_metadata_with(path, &ReadContext::now())
}

/// Read the metadata of the book at `path` with an explicit [`ReadContext`].
///
/// # Errors
///
/// As [`read_metadata`].
pub fn read_metadata_with(path: &Path, context: &ReadContext) -> Result<BookMetadata, FormatError> {
    let mut database = Database::open(path)?;
    if database.offsets.len() < 2 {
        return Err(invalid("no header record"));
    }
    let record0 = database.record(0)?;
    Ok(read::read(&Header::parse(&record0), context))
}

/// Write `metadata` into the MOBI, AZW or AZW3 book at `path`.
///
/// Title, authors, publisher, description, tags, publication date, the first language, and the
/// `isbn` and `mobi-asin` identifiers replace what the file had; a field that is empty is
/// removed. Series, rating, title sort, author sort and other identifiers have no place in a
/// MOBI file and are not written.
///
/// # Errors
///
/// As [`read_metadata`], plus [`FormatError::Encrypted`] for a book with DRM,
/// [`FormatError::Invalid`] for a Palm DOC text file (which has no metadata block), and
/// [`FormatError::Io`] if the new file cannot be written or moved into place.
pub fn write_metadata(path: &Path, metadata: &BookMetadata) -> Result<(), FormatError> {
    write::write(path, metadata)
}

#[cfg(test)]
mod tests;
