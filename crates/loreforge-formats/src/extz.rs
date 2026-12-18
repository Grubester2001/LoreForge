//! TXTZ and HTMLZ archives ("extz" in Calibre): a text or HTML book zipped together with an OPF
//! package document that holds its metadata, read and written the way Calibre does.
//!
//! The metadata is the first `.opf` entry of the archive (normally `metadata.opf`), read with
//! [`crate::opf`]. Writing replaces that entry, keeping everything else in it, and copies every
//! other entry without recompressing it.

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use encoding_rs::UTF_8;
use jiff::Timestamp;
use zip::ZipArchive;

use crate::archive::copy_changing;
use crate::replace::replace_file;
use crate::xml::decode_xml;
use crate::{BookMetadata, FormatError, ReadContext, opf};

/// Read the metadata of the TXTZ or HTMLZ archive at `path`, with the system time zone for
/// dates without one.
///
/// # Arguments
///
/// * `path` - The `.txtz` or `.htmlz` file.
///
/// # Returns
///
/// The metadata of the archive's OPF package document.
///
/// # Errors
///
/// [`FormatError::Io`] or [`FormatError::Zip`] if the file cannot be opened as a ZIP archive,
/// [`FormatError::Invalid`] if it holds no OPF document or one without metadata, and
/// [`FormatError::Xml`] if that document is malformed.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let metadata = loreforge_formats::extz::read_metadata(Path::new("story.txtz"))?;
/// println!("{:?} by {:?}", metadata.title, metadata.authors);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(path: &Path) -> Result<BookMetadata, FormatError> {
    read_metadata_with(path, &ReadContext::now())
}

/// [`read_metadata`] with an explicit [`ReadContext`] for dates.
///
/// # Errors
///
/// As [`read_metadata`].
pub fn read_metadata_with(path: &Path, context: &ReadContext) -> Result<BookMetadata, FormatError> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let (_, package) = package(&mut archive)?;
    opf::read_metadata(&package, context)
}

/// Replace the metadata of the TXTZ or HTMLZ archive at `path`.
///
/// The OPF package document gets `metadata` as [`opf::write_metadata`] writes it. The new file
/// is written next to the old one and moved over it, so an interrupted write leaves the
/// original intact.
///
/// # Errors
///
/// As [`read_metadata`], plus [`FormatError::Io`] if the new file cannot be written or moved
/// into place.
pub fn write_metadata(path: &Path, metadata: &BookMetadata) -> Result<(), FormatError> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let (name, package) = package(&mut archive)?;
    let written = opf::write_metadata(&package, metadata, Timestamp::now())?;
    // `move` hands the archive to the closure, which closes it before the file is replaced.
    replace_file(path, move |target| {
        copy_changing(&mut archive, &[(&name, written.as_bytes())], target)
    })
}

/// The name and text of the first `.opf` entry (any case) of `archive`, as Calibre finds it.
fn package<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Result<(String, String), FormatError> {
    let index = archive
        .file_names_raw()
        .position(|name| name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(b".opf"))
        .ok_or(FormatError::Invalid {
            format: "TXTZ or HTMLZ archive",
            reason: "it holds no OPF package document",
        })?;
    let mut entry = archive.by_index(index)?;
    let name = entry.name()?.into_owned();
    // `size()` only sizes the buffer, so a wrong value is harmless.
    let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
    entry.read_to_end(&mut bytes)?;
    Ok((name, decode_xml(&bytes, UTF_8).into_owned()))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    const PACKAGE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uuid_id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Old</dc:title>
    <dc:creator opf:role="aut">Someone</dc:creator>
  </metadata>
  <guide/>
</package>"#;

    /// A TXTZ with a text entry and, if given, a package document named `opf_name`.
    fn txtz(path: &Path, opf_name: Option<&str>) -> Result<(), FormatError> {
        let mut writer = ZipWriter::new(File::create(path)?);
        writer.start_file("index.txt", SimpleFileOptions::default())?;
        writer.write_all(b"Once upon a time.")?;
        if let Some(name) = opf_name {
            writer.start_file(name, SimpleFileOptions::default())?;
            writer.write_all(PACKAGE.as_bytes())?;
        }
        writer.finish()?;
        Ok(())
    }

    #[test]
    fn metadata_reads_and_writes_through_the_package() -> Result<(), FormatError> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("story.txtz");
        txtz(&path, Some("Metadata.OPF"))?;
        assert_eq!(read_metadata(&path)?.title.as_deref(), Some("Old"));
        let wanted = BookMetadata {
            title: Some("New".to_owned()),
            authors: vec!["Ann Lee".to_owned()],
            tags: vec!["short".to_owned()],
            ..BookMetadata::default()
        };

        write_metadata(&path, &wanted)?;

        let read = read_metadata(&path)?;
        assert_eq!(read.title.as_deref(), Some("New"));
        assert_eq!(read.authors, ["Ann Lee"]);
        assert_eq!(read.tags, ["short"]);
        let mut archive = ZipArchive::new(File::open(&path)?)?;
        let mut text = String::new();
        archive.by_name("index.txt")?.read_to_string(&mut text)?;
        assert_eq!(text, "Once upon a time.");
        Ok(())
    }

    #[test]
    fn archives_without_a_package_are_invalid() -> Result<(), FormatError> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("bare.htmlz");
        txtz(&path, None)?;

        assert!(matches!(
            read_metadata(&path),
            Err(FormatError::Invalid { .. })
        ));
        assert!(matches!(
            write_metadata(&path, &BookMetadata::default()),
            Err(FormatError::Invalid { .. })
        ));
        Ok(())
    }
}
