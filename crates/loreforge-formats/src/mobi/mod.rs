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
mod huffcdic;
mod index;
mod input;
mod kf8;
mod markup;
mod mobi6;
mod palmdoc;
mod read;
mod text;
mod write;

pub use input::{read_publication, read_publication_from};

use std::path::Path;

use self::book::{Database, Header, invalid, read_u32};
use crate::cover::{Cover, ImageFormat, as_jpeg};
use crate::{BookMetadata, FormatError, ReadContext};

/// Where record 0 holds the index of the book's first image record.
const FIRST_IMAGE_INDEX: usize = 0x6C;
/// The EXTH record holding the cover's position among the image records.
const EXTH_COVER_OFFSET: u32 = 201;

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

/// Read the cover image of the MOBI, AZW or AZW3 book at `path`, as Calibre's
/// `ebook-meta --get-cover` finds it.
///
/// The cover is the image record the EXTH cover offset points to (counted from the first image
/// record), else the first image record. It must be a JPEG, GIF, PNG, BMP or WebP image, and
/// is returned as JPEG as Calibre returns it: a JPEG no larger than 1650 by 2200 pixels as
/// stored, anything else shrunk to fit and converted.
///
/// # Arguments
///
/// * `path` - The book file.
///
/// # Returns
///
/// The cover, or `None` if the book has no usable cover image.
///
/// # Errors
///
/// As [`read_metadata`].
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// if let Some(cover) = loreforge_formats::mobi::read_cover(Path::new("book.azw3"))? {
///     std::fs::write("cover.jpg", cover.data())?;
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn read_cover(path: &Path) -> Result<Option<Cover>, FormatError> {
    let mut database = Database::open(path)?;
    if database.offsets.len() < 2 {
        return Ok(None);
    }
    let record0 = database.record(0)?;
    let header = Header::parse(&record0);
    // Record 0 of an old Palm DOC book is too short to name images.
    let Some(first_image) = read_u32(&record0, FIRST_IMAGE_INDEX).filter(|_| record0.len() > 16)
    else {
        return Ok(None);
    };
    // The last offset record wins; "none" (0xFFFFFFFF) does not count.
    let offset = header.exth.as_ref().and_then(|records| {
        records
            .iter()
            .filter(|record| record.kind == EXTH_COVER_OFFSET)
            .filter_map(|record| read_u32(record.content, 0))
            .rfind(|&offset| offset != u32::MAX)
    });
    let index = u64::from(first_image) + u64::from(offset.unwrap_or(0));
    let Some(data) = usize::try_from(index)
        .ok()
        .filter(|&index| index < database.offsets.len())
        .map(|index| database.record(index))
        .transpose()?
    else {
        return Ok(None);
    };
    let usable = matches!(
        ImageFormat::sniff(&data),
        Some(
            ImageFormat::Jpeg
                | ImageFormat::Gif
                | ImageFormat::Png
                | ImageFormat::Bmp
                | ImageFormat::Webp
        )
    );
    // Calibre skips a cover it cannot convert.
    Ok(usable.then(|| as_jpeg(data).ok()).flatten().map(Cover::new))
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
