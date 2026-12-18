//! `FictionBook` 2 (FB2) e-books, plain or zipped (`.fb2.zip`), whose metadata is the
//! `<description>` element at the start of the XML document, read the way Calibre does.
//!
//! Reading follows Calibre's `ebook-meta`: the title, authors, genres (as tags), annotation
//! (as comments), language and series from `<title-info>`, with `<src-title-info>` as the
//! fallback Calibre uses, and the publisher, publication year and ISBN from `<publish-info>`.
//! A publication year alone becomes the 15th of the current month of that year, as in
//! Calibre. The text encoding comes from a byte-order mark or the XML declaration; without
//! either, a document that is not UTF-8 is read as Windows-1251, the Cyrillic code page most
//! such files use.
//!
//! Writing replaces those fields inside the description and leaves everything else in it,
//! and the whole book body, as it was. The document is saved as UTF-8. FB2 has no place for a
//! title sort, author sort, rating or identifiers other than the ISBN.

mod cover;
mod read;
mod tree;
mod write;

#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use encoding_rs::WINDOWS_1251;
use zip::ZipArchive;

use crate::archive::copy_changing;
use crate::cover::Cover;
use crate::replace::replace_file;
use crate::xml::decode_xml;
use crate::{BookMetadata, FormatError, ReadContext};

/// How much of a book is read first: the description nearly always ends well within it.
const PREFIX_BYTES: u64 = 64 * 1024;

/// Read the metadata of the FB2 file (plain or zipped) at `path`, with the current date for a
/// publication year without a month.
///
/// # Arguments
///
/// * `path` - The `.fb2` or `.fb2.zip` file.
///
/// # Returns
///
/// The fields Calibre reads from the document's description.
///
/// # Errors
///
/// [`FormatError::Io`] if the file cannot be read, [`FormatError::Zip`] for a broken ZIP
/// archive, [`FormatError::Invalid`] for an empty one, and [`FormatError::Xml`] if the document
/// is not well formed.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let metadata = loreforge_formats::fb2::read_metadata(Path::new("book.fb2"))?;
/// println!("{:?} by {:?}", metadata.title, metadata.authors);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(path: &Path) -> Result<BookMetadata, FormatError> {
    read_metadata_with(path, &ReadContext::now())
}

/// [`read_metadata`] with an explicit [`ReadContext`], whose date fills in the month of a
/// publication year.
///
/// # Errors
///
/// As [`read_metadata`].
pub fn read_metadata_with(path: &Path, context: &ReadContext) -> Result<BookMetadata, FormatError> {
    let mut file = BufReader::new(File::open(path)?);
    if let Some(mut archive) = zipped(&mut file)? {
        let name = entry_name(&archive)?;
        return read_book(archive.by_name(&name)?, context);
    }
    read_book(file, context)
}

/// Read the cover image of the FB2 file (plain or zipped) at `path`, as Calibre's
/// `ebook-meta --get-cover` finds it: the `<binary>` that the first `<coverpage>` image links
/// to, decoded from base64. Its media type must be one Calibre knows (`image/jpeg`,
/// `image/png`, ...; missing means JPEG), or an unknown `image/` type with an id ending in an
/// image extension.
///
/// # Arguments
///
/// * `path` - The `.fb2` or `.fb2.zip` file.
///
/// # Returns
///
/// The decoded image, or `None` if the book has no usable cover.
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
/// let cover = loreforge_formats::fb2::read_cover(Path::new("book.fb2"))?;
/// println!("has a cover: {}", cover.is_some());
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_cover(path: &Path) -> Result<Option<Cover>, FormatError> {
    let mut file = BufReader::new(File::open(path)?);
    let mut bytes = Vec::new();
    if let Some(mut archive) = zipped(&mut file)? {
        let name = entry_name(&archive)?;
        archive.by_name(&name)?.read_to_end(&mut bytes)?;
    } else {
        file.read_to_end(&mut bytes)?;
    }
    cover::cover(&decode(&bytes))
}

/// Read the metadata of the book `reader` holds. The description comes first in a book, so
/// the start is read first and the rest only if the description does not end there.
fn read_book(mut reader: impl Read, context: &ReadContext) -> Result<BookMetadata, FormatError> {
    let mut bytes = Vec::new();
    // `by_ref` reads through `reader` without giving it up, so the rest can follow.
    reader.by_ref().take(PREFIX_BYTES).read_to_end(&mut bytes)?;
    if bytes.len() as u64 == PREFIX_BYTES {
        // A description that ends within the start is the one the whole document has; any
        // other outcome may come from the cut, so the whole document decides.
        if let Ok(document) = tree::parse(&decode(&bytes))
            && document.description.is_some()
        {
            return Ok(read::read(&document, context));
        }
        reader.read_to_end(&mut bytes)?;
    }
    let document = tree::parse(&decode(&bytes))?;
    Ok(read::read(&document, context))
}

/// Write `metadata` into the FB2 file (plain or zipped) at `path`.
///
/// Title, authors, tags (as genres), comments (as the annotation, one paragraph per line, HTML
/// reduced to text), the first language, series and position, publisher, publication year
/// and ISBN replace what the description had; a field that is empty is removed. In a ZIP
/// archive only the book's entry changes. The new file is written next to the old one and
/// moved over it, so an interrupted write leaves the original intact.
///
/// # Errors
///
/// As [`read_metadata`], plus [`FormatError::Io`] if the new file cannot be written or moved
/// into place.
pub fn write_metadata(path: &Path, metadata: &BookMetadata) -> Result<(), FormatError> {
    let mut file = BufReader::new(File::open(path)?);
    if let Some(mut archive) = zipped(&mut file)? {
        let name = entry_name(&archive)?;
        let mut bytes = Vec::new();
        archive.by_name(&name)?.read_to_end(&mut bytes)?;
        let text = decode(&bytes);
        let mut written = Vec::with_capacity(text.len() + 1024);
        write::edit(&text, metadata)?.write_to(&text, &mut written)?;
        // `move` hands the archive to the closure, which closes it before the file is replaced.
        return replace_file(path, move |target| {
            copy_changing(&mut archive, &[(&name, &written)], target)
        });
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    // The original is closed before it is replaced, which Windows needs.
    drop(file);
    let text = decode(&bytes);
    let edit = write::edit(&text, metadata)?;
    replace_file(path, |target| Ok(edit.write_to(&text, target)?))
}

/// The ZIP archive `file` is, if it starts like one; otherwise `file` is rewound.
fn zipped(
    file: &mut BufReader<File>,
) -> Result<Option<ZipArchive<&mut BufReader<File>>>, FormatError> {
    let mut magic = [0; 2];
    let is_zip = file.read_exact(&mut magic).is_ok() && magic == *b"PK";
    file.seek(SeekFrom::Start(0))?;
    Ok(if is_zip {
        Some(ZipArchive::new(file)?)
    } else {
        None
    })
}

/// The entry holding the book: the first whose name ends in `.fb2` (any case), else the first,
/// as Calibre chooses.
fn entry_name<R: Read + Seek>(archive: &ZipArchive<R>) -> Result<String, FormatError> {
    let index = archive
        .file_names_raw()
        .position(|name| name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(b".fb2"))
        .unwrap_or(0);
    let name = archive.name_for_index(index).ok_or(FormatError::Invalid {
        format: "zipped FB2",
        reason: "the archive is empty",
    })??;
    Ok(name.into_owned())
}

/// The document's text, as [`decode_xml`] reads it, with Windows-1251 for documents that
/// declare no encoding and are not UTF-8.
fn decode(bytes: &[u8]) -> Cow<'_, str> {
    decode_xml(bytes, WINDOWS_1251)
}
