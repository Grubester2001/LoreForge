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

use crate::archive::{copy_changing, entry_bytes};
use crate::cover::Cover;
use crate::cover::opf::{Lenient, major_version};
use crate::replace::replace_file;
use crate::tree::parse_root;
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

/// Read the cover image of the TXTZ or HTMLZ archive at `path`, as Calibre's
/// `ebook-meta --get-cover` finds it.
///
/// The OPF document names the cover: its raster cover, else a guide cover that the manifest
/// lists as an image, else a `<meta name="cover">` or guide link ending in `.jpg`, `.jpeg` or
/// `.png`, else the `<cover-relpath-from-base>` Calibre's own TXTZ output writes. The link is
/// looked up from the root of the archive, and the bytes are returned as stored.
///
/// # Arguments
///
/// * `path` - The `.txtz` or `.htmlz` file.
///
/// # Returns
///
/// The cover, or `None` if the archive names none or the entry it names is missing.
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
/// let cover = loreforge_formats::extz::read_cover(Path::new("story.htmlz"))?;
/// println!("has a cover: {}", cover.is_some());
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_cover(path: &Path) -> Result<Option<Cover>, FormatError> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let (_, package) = package(&mut archive)?;
    let root = parse_root(&package, "the OPF package")?;
    let Some(link) = cover_link(&Lenient::new(&root), major_version(&root)) else {
        return Ok(None);
    };
    Ok(entry_bytes(&mut archive, &link)?.map(Cover::new))
}

/// The archive path of the cover a package names, in Calibre's order.
fn cover_link(package: &Lenient<'_>, version: u32) -> Option<String> {
    /// Whether a link ends in an extension Calibre accepts for these fallbacks.
    fn is_picture(link: &str) -> bool {
        let extension = link.rsplit('.').next().unwrap_or_default().to_lowercase();
        matches!(extension.as_str(), "jpeg" | "jpg" | "png")
    }
    if let Some(link) = package
        .raster_cover(version)
        .or_else(|| package.guide_raster_cover())
        .filter(|link| !link.is_empty())
    {
        return Some(link.to_owned());
    }
    if let Some(link) = package
        .cover_meta_contents()
        .into_iter()
        .find(|link| is_picture(link))
    {
        return Some(link.to_owned());
    }
    if let Some(link) = package
        .guide_covers()
        .into_iter()
        .find(|link| is_picture(link))
    {
        return Some(link.into_owned());
    }
    package.cover_relpath()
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

    /// An archive of `entries` at `path`.
    fn write_archive(path: &Path, entries: &[(&str, &[u8])]) -> Result<(), FormatError> {
        let mut writer = ZipWriter::new(File::create(path)?);
        for (name, data) in entries {
            writer.start_file(*name, SimpleFileOptions::default())?;
            writer.write_all(data)?;
        }
        writer.finish()?;
        Ok(())
    }

    #[test]
    fn covers_are_found_through_the_package() -> Result<(), FormatError> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("story.txtz");
        write_archive(&path, &[("metadata.opf", PACKAGE.as_bytes())])?;
        assert_eq!(read_cover(&path)?, None);

        let raster = r#"<package version="2.0"><metadata><meta name="cover" content="c"/></metadata><manifest><item id="c" href="images/c.png" media-type="image/png"/></manifest></package>"#;
        write_archive(
            &path,
            &[
                ("metadata.opf", raster.as_bytes()),
                ("images/c.png", b"png"),
            ],
        )?;
        assert_eq!(
            read_cover(&path)?.map(Cover::into_data),
            Some(b"png".to_vec())
        );

        // Calibre's own TXTZ output names its cover in a legacy element.
        let legacy = r#"<metadata><dc-metadata xmlns:dc="http://purl.org/dc/elements/1.1/"/><x-metadata><meta name="cover" content="cover"/></x-metadata><cover-relpath-from-base>cover.jpeg</cover-relpath-from-base></metadata>"#;
        write_archive(
            &path,
            &[("metadata.opf", legacy.as_bytes()), ("cover.jpeg", b"jpeg")],
        )?;
        assert_eq!(
            read_cover(&path)?.map(Cover::into_data),
            Some(b"jpeg".to_vec())
        );

        // A cover meta naming a picture file directly, outside the manifest.
        let named =
            r#"<package><metadata><meta name="cover" content="art.PNG"/></metadata></package>"#;
        write_archive(
            &path,
            &[("metadata.opf", named.as_bytes()), ("art.PNG", b"art")],
        )?;
        assert_eq!(
            read_cover(&path)?.map(Cover::into_data),
            Some(b"art".to_vec())
        );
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
