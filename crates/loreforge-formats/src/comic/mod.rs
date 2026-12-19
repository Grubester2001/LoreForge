//! Comic book archives: CBZ (ZIP) and CBR (RAR), whose metadata is a `ComicBookInfo` JSON
//! document in the archive comment, read the way Calibre does. CB7 (7-Zip) archives carry no
//! metadata Calibre reads. Covers are read from all three, as Calibre chooses them.
//!
//! Reading follows Calibre's `ebook-meta`: title, series and position (the volume, else the
//! issue), publisher, publication year and month, language, rating (on Calibre's 0-10 scale),
//! tags, description, and the people credited as writer, artist, cartoonist or creator as
//! authors. The archive's type is told from its first bytes, as Calibre does, whatever the
//! file is named.
//!
//! Writing replaces the `ComicBookInfo` document in a CBZ's comment, keeping any other keys and
//! credits LoreForge does not manage. Only the end of the file changes, so even large
//! archives are updated at once; if the write fails, the original end is put back. RAR and
//! 7-Zip archives cannot be written. Comic files have no place for a title sort, author sort
//! or identifiers.

mod cover;
mod info;
mod pages;
mod rar;
mod zip;

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use jiff::Timestamp;

pub use self::pages::Comic;
use crate::cover::Cover;
use crate::{BookMetadata, FormatError};

/// The archive formats comics come in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Archive {
    Zip,
    Rar,
    SevenZip,
}

/// The archive format of `file`, from its first bytes as Calibre tells them apart.
fn archive_kind(file: &mut File) -> Result<Archive, FormatError> {
    let mut magic = [0; 3];
    file.read_exact(&mut magic)
        .map_err(|_| FormatError::Invalid {
            format: "comic archive",
            reason: "too short",
        })?;
    match &magic {
        b"Rar" => Ok(Archive::Rar),
        [b'P', b'K', _] => Ok(Archive::Zip),
        [b'7', b'z', _] => Ok(Archive::SevenZip),
        _ => Err(FormatError::Invalid {
            format: "comic archive",
            reason: "not a ZIP, RAR or 7-Zip archive",
        }),
    }
}

/// Read the metadata of the comic archive (CBZ, CBR or CB7) at `path`.
///
/// # Arguments
///
/// * `path` - The comic file.
///
/// # Returns
///
/// What the archive's `ComicBookInfo` comment holds, as Calibre reads it; empty metadata for an
/// archive without one, or with one Calibre cannot read.
///
/// # Errors
///
/// [`FormatError::Io`] if the file cannot be read, [`FormatError::Invalid`] if it is not a
/// readable archive, [`FormatError::Encrypted`] for a RAR archive with encrypted headers, and
/// [`FormatError::Unsupported`] for a RAR archive whose comment is compressed.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let metadata = loreforge_formats::comic::read_metadata(Path::new("issue.cbz"))?;
/// println!("{:?} in {:?}", metadata.title, metadata.series);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(path: &Path) -> Result<BookMetadata, FormatError> {
    let mut file = File::open(path)?;
    let comment = match archive_kind(&mut file)? {
        Archive::Zip => Some(zip::comment(&mut file)?),
        Archive::Rar => rar::comment(&mut file)?,
        Archive::SevenZip => None,
    };
    Ok(comment.map_or_else(BookMetadata::default, |comment| info::read(&comment)))
}

/// Read the cover image of the comic archive (CBZ, CBR or CB7) at `path`, as Calibre's
/// `ebook-meta --get-cover` finds it: the first image (PNG, JPEG, GIF, WebP, AVIF or JPEG XL,
/// by extension, ignoring case). For a CBZ or CBR, first is in natural name order, so `page2`
/// comes before `page10`, with case ignored and macOS resource data skipped; for a CB7, first
/// is in the archive's own order.
///
/// # Arguments
///
/// * `path` - The comic file.
///
/// # Returns
///
/// The cover as stored, or `None` for an archive without images.
///
/// # Errors
///
/// [`FormatError::Io`] if the file cannot be read, [`FormatError::Invalid`] if it is not a
/// readable archive, [`FormatError::Zip`] if a CBZ cannot be read, and
/// [`FormatError::Archive`] if a CBR or CB7 cannot be read (for instance, it is encrypted).
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let cover = loreforge_formats::comic::read_cover(Path::new("issue.cbz"))?;
/// println!("has a cover: {}", cover.is_some());
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_cover(path: &Path) -> Result<Option<Cover>, FormatError> {
    let mut file = File::open(path)?;
    match archive_kind(&mut file)? {
        Archive::Zip => {
            file.seek(SeekFrom::Start(0))?;
            cover::zip_cover(&mut ::zip::ZipArchive::new(BufReader::new(file))?)
        }
        // UnRAR opens the file itself, by name.
        Archive::Rar => cover::rar_cover(path),
        Archive::SevenZip => {
            file.seek(SeekFrom::Start(0))?;
            cover::seven_zip_cover(BufReader::new(file))
        }
    }
}

/// Write `metadata` into the CBZ archive at `path`.
///
/// Title, series and position, publisher, publication year and month, the first language,
/// rating, tags, description and authors (credited as writers) replace what the archive's
/// `ComicBookInfo` document had; a field that is empty is removed. Other keys, and credits for
/// other roles, are kept. A comment that is not a JSON object is replaced.
///
/// # Errors
///
/// [`FormatError::Unsupported`] for RAR and 7-Zip archives, [`FormatError::Invalid`] if the
/// file is not a ZIP archive or the metadata is longer than a ZIP comment can be (64 KiB), and
/// [`FormatError::Io`] if the file cannot be read or written.
pub fn write_metadata(path: &Path, metadata: &BookMetadata) -> Result<(), FormatError> {
    write_metadata_at(path, metadata, Timestamp::now())
}

/// [`write_metadata`] with `now` as the document's modification time.
fn write_metadata_at(
    path: &Path,
    metadata: &BookMetadata,
    now: Timestamp,
) -> Result<(), FormatError> {
    let existing = {
        let mut file = File::open(path)?;
        match archive_kind(&mut file)? {
            Archive::Zip => zip::comment(&mut file)?,
            Archive::Rar | Archive::SevenZip => {
                return Err(FormatError::Unsupported {
                    format: "comic archive",
                    reason: "only CBZ (ZIP) comics can be written",
                });
            }
        }
    };
    zip::replace_comment(path, &info::write(&existing, metadata, now))
}

#[cfg(test)]
mod tests;
