//! Word documents (DOCX), whose metadata lives in the package's core properties
//! (`docProps/core.xml`) and application properties (`docProps/app.xml`), read the way Calibre
//! does.
//!
//! Reading follows Calibre's `ebook-meta`: the title, authors (with an author sort made from
//! them, as Calibre makes it), tags from the subjects and keywords, the description as
//! comments, and the languages from the core properties; the document's default language
//! from its styles when the core properties name none; and the company from the application
//! properties as the publisher. The parts are found through the package relationships, in
//! transitional and strict packages alike.
//!
//! Writing replaces those fields in the core properties and the company in the application
//! properties, keeping every other property, and creates either part (with its relationship
//! and content type) if it is missing. Tags are written as comma-separated keywords and the
//! subjects are removed; only the first language is kept, as the format allows one. DOCX has
//! no place for a title sort, series, publication date, rating or identifiers.

mod cover;
mod package;
mod read;
mod write;

#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use zip::ZipArchive;

use crate::archive::copy_changing;
use crate::cover::Cover;
use crate::replace::replace_file;
use crate::{BookMetadata, FormatError};

/// Dublin Core elements.
const DC: &str = "http://purl.org/dc/elements/1.1/";
/// Open Packaging core properties.
const CP: &str = "http://schemas.openxmlformats.org/package/2006/metadata/core-properties";
/// What separates keywords: commas and semicolons, ASCII or full width, as Calibre splits them.
const KEYWORD_SEPARATORS: [char; 4] = [',', ';', '\u{ff0c}', '\u{ff1b}'];

/// Read the metadata of the DOCX file at `path`.
///
/// # Arguments
///
/// * `path` - The `.docx` file.
///
/// # Returns
///
/// The fields Calibre reads from the package's properties.
///
/// # Errors
///
/// [`FormatError::Io`] or [`FormatError::Zip`] if the file cannot be opened as a ZIP archive,
/// [`FormatError::Invalid`] if it has no package relationships, and [`FormatError::Xml`] if a
/// metadata part is malformed.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let metadata = loreforge_formats::docx::read_metadata(Path::new("notes.docx"))?;
/// println!("{:?} by {:?}", metadata.title, metadata.authors);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(path: &Path) -> Result<BookMetadata, FormatError> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let parts = package::Parts::of(&mut archive)?;
    read::read(&mut archive, &parts)
}

/// Read the cover image of the Word document at `path`, as Calibre's `ebook-meta --get-cover`
/// finds it: the first image of a drawing, in document order, whose height is 0.8 to 1.8 times
/// its width and that has at least 160,000 pixels. Only JPEG, PNG, GIF, JPEG 2000, WebP, AVIF and
/// JPEG XL images can qualify, as Calibre measures only those.
///
/// # Arguments
///
/// * `path` - The `.docx` file.
///
/// # Returns
///
/// The cover as stored, or `None` if no image qualifies.
///
/// # Errors
///
/// [`FormatError::Io`] or [`FormatError::Zip`] if the file cannot be read as a ZIP archive, and
/// [`FormatError::Xml`] if the main document or its relationships are malformed.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let cover = loreforge_formats::docx::read_cover(Path::new("report.docx"))?;
/// println!("has a cover: {}", cover.is_some());
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_cover(path: &Path) -> Result<Option<Cover>, FormatError> {
    cover::cover(&mut ZipArchive::new(BufReader::new(File::open(path)?))?)
}

/// Write `metadata` into the DOCX file at `path`.
///
/// Title, authors, tags (as keywords), comments (as the description), the first language and
/// the publisher (as the company) replace what the package had; a field that is empty is
/// removed. Only the property parts change, and the package relationships and content types
/// when a part has to be created; every other entry is copied without recompressing it. The
/// new file is written next to the old one and moved over it, so an interrupted write leaves
/// the original intact.
///
/// # Errors
///
/// As [`read_metadata`], plus [`FormatError::Io`] if the new file cannot be written or moved
/// into place.
pub fn write_metadata(path: &Path, metadata: &BookMetadata) -> Result<(), FormatError> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let parts = package::Parts::of(&mut archive)?;
    let changes = write::changes(&mut archive, &parts, metadata)?;
    // `move` hands the archive to the closure, which closes it before the file is replaced.
    replace_file(path, move |target| {
        let changes: Vec<(&str, &[u8])> = changes
            .iter()
            .map(|(name, content)| (name.as_str(), content.as_slice()))
            .collect();
        copy_changing(&mut archive, &changes, target)
    })
}
