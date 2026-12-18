//! OPF package documents: the XML file inside an EPUB that holds its metadata, read and written
//! the way Calibre does.
//!
//! Reading follows what Calibre's `ebook-meta` reports for the same file, including its EPUB 2
//! and EPUB 3 differences: for example a date without a time zone is local time in EPUB 2 but
//! UTC in EPUB 3, and EPUB 3 joins a subtitle to the title. Writing replaces only the elements
//! that carry the fields of [`BookMetadata`] and keeps everything else (other creators such as
//! editors, the package's unique identifier, cover entries, unknown metas) as it was.

mod read;
mod tree;
mod write;

use jiff::Timestamp;

use self::tree::Scope;
use crate::{BookMetadata, FormatError, ReadContext};

/// Read the metadata from an OPF package document.
///
/// # Arguments
///
/// * `opf` - The package document's text.
/// * `context` - How to read dates without a time zone or day, usually [`ReadContext::now`].
///
/// # Errors
///
/// Returns [`FormatError::Xml`] for malformed XML and [`FormatError::Invalid`] if there is no
/// `<package>` or `<metadata>` element.
///
/// # Examples
///
/// ```
/// use loreforge_formats::ReadContext;
/// use loreforge_formats::opf::read_metadata;
///
/// let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
///   <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
///     <dc:title>Dune</dc:title><dc:creator>Frank Herbert</dc:creator>
///   </metadata></package>"#;
/// let metadata = read_metadata(opf, &ReadContext::now())?;
/// assert_eq!(metadata.title.as_deref(), Some("Dune"));
/// assert_eq!(metadata.authors, ["Frank Herbert"]);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(opf: &str, context: &ReadContext) -> Result<BookMetadata, FormatError> {
    Ok(read::read(&tree::parse(opf, Scope::Metadata)?, context))
}

/// Replace the metadata in an OPF package document.
///
/// The document keeps its version: EPUB 3 packages get EPUB 3 style metadata (`refines`,
/// collections) and a fresh `dcterms:modified` time, EPUB 2 packages get Calibre's EPUB 2 style.
/// Everything that does not carry a [`BookMetadata`] field is kept unchanged. Other creators,
/// such as editors, are kept too; when `metadata` has no authors, readers (Calibre included)
/// then take the editors as the authors.
///
/// # Arguments
///
/// * `opf` - The package document's text.
/// * `metadata` - The complete new metadata; empty fields are removed from the document.
/// * `now` - The modification time recorded in EPUB 3 packages.
///
/// # Returns
///
/// The new document text.
///
/// # Errors
///
/// As [`read_metadata`].
pub fn write_metadata(
    opf: &str,
    metadata: &BookMetadata,
    now: Timestamp,
) -> Result<String, FormatError> {
    let package = tree::parse(opf, Scope::Whole)?;
    Ok(write::write(opf, package, metadata, now))
}

#[cfg(test)]
mod tests;
