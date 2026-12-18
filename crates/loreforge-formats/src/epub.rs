//! EPUB files: the metadata lives in the OPF package document inside the ZIP archive, located
//! through `META-INF/container.xml`.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::ReadContext;
use crate::opf;
use crate::{BookMetadata, FormatError};

/// Where every EPUB names its package document.
const CONTAINER: &str = "META-INF/container.xml";

/// Read the metadata of the EPUB at `path`, reading dates in the system time zone.
///
/// # Errors
///
/// Returns [`FormatError::Io`] or [`FormatError::Zip`] if the file cannot be opened as a ZIP
/// archive, [`FormatError::Invalid`] if it lacks a container or package document, and
/// [`FormatError::Xml`] if either is malformed.
///
/// # Examples
///
/// ```no_run
/// let metadata = loreforge_formats::epub::read_metadata("Dune.epub".as_ref())?;
/// println!("{:?} by {:?}", metadata.title, metadata.authors);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(path: &Path) -> Result<BookMetadata, FormatError> {
    read_metadata_with(path, &ReadContext::now())
}

/// Read the metadata of the EPUB at `path` with an explicit [`ReadContext`].
///
/// # Errors
///
/// As [`read_metadata`].
pub fn read_metadata_with(path: &Path, context: &ReadContext) -> Result<BookMetadata, FormatError> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let package = package_path(&mut archive)?;
    opf::read_metadata(&entry_text(&mut archive, &package)?, context)
}

/// Replace the metadata of the EPUB at `path`.
///
/// Only the package document changes; every other entry is copied without recompressing it.
/// The new file is written next to the old one and then moved over it, so an interrupted
/// write leaves the original intact.
///
/// # Arguments
///
/// * `path` - The EPUB file.
/// * `metadata` - The complete new metadata (see [`opf::write_metadata`]).
///
/// # Errors
///
/// As [`read_metadata`], plus [`FormatError::Io`] if the new file cannot be written or moved
/// into place.
pub fn write_metadata(path: &Path, metadata: &BookMetadata) -> Result<(), FormatError> {
    let temporary = temporary_path(path);
    // The archive is closed at the end of this block, before the rename, which Windows needs.
    let written = {
        let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
        let package = package_path(&mut archive)?;
        let new_package = opf::write_metadata(
            &entry_text(&mut archive, &package)?,
            metadata,
            Timestamp::now(),
        )?;
        copy_with_package(&mut archive, &package, &new_package, &temporary)
    };
    if let Err(error) = written {
        // Best effort: the temporary file may not exist if creating it failed.
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        FormatError::Io(error)
    })
}

/// Write a copy of `archive` to `target` with the entry `package` replaced by `content`.
fn copy_with_package<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    package: &str,
    content: &str,
    target: &Path,
) -> Result<(), FormatError> {
    let mut writer = ZipWriter::new(BufWriter::new(File::create(target)?));
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        let is_package = entry.name()? == package;
        if is_package {
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            writer.start_file(package, options)?;
            writer.write_all(content.as_bytes())?;
        } else {
            writer.raw_copy_file(entry)?;
        }
    }
    let mut file = writer
        .finish()?
        .into_inner()
        .map_err(|error| FormatError::Io(error.into_error()))?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

/// `book.epub` -> `book.epub.loreforge-tmp`, in the same folder so the final rename stays on
/// one volume.
fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".loreforge-tmp");
    path.with_file_name(name)
}

/// The archive path of the package document, from `META-INF/container.xml`.
fn package_path<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Result<String, FormatError> {
    let container = entry_text(archive, CONTAINER)?;
    let mut reader = Reader::from_str(&container);
    loop {
        match reader.read_event().map_err(|error| FormatError::Xml {
            document: "META-INF/container.xml",
            reason: error.to_string(),
        })? {
            Event::Start(tag) | Event::Empty(tag) if tag.local_name().as_ref() == "rootfile" => {
                for attribute in tag.attributes().flatten() {
                    if attribute.key.local_name().as_ref() == "full-path" {
                        let path = attribute
                            .normalized_value(XmlVersion::Implicit1_0)
                            .map_err(|error| FormatError::Xml {
                                document: "META-INF/container.xml",
                                reason: error.to_string(),
                            })?;
                        return Ok(path.into_owned());
                    }
                }
            }
            Event::Eof => {
                return Err(FormatError::Invalid {
                    format: "EPUB",
                    reason: "the container names no package document",
                });
            }
            _ => {}
        }
    }
}

/// The UTF-8 text of an archive entry, without a byte order mark.
fn entry_text<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<String, FormatError> {
    let mut entry = archive.by_name(name).map_err(|error| match error {
        zip::result::ZipError::FileNotFound => FormatError::Invalid {
            format: "EPUB",
            reason: "a required entry (container or package document) is missing",
        },
        other => FormatError::Zip(other),
    })?;
    // `size()` is the uncompressed size; it only sizes the buffer, so a wrong value is harmless.
    let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
    entry.read_to_end(&mut bytes)?;
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    String::from_utf8(text.to_vec()).map_err(|_| FormatError::Invalid {
        format: "EPUB",
        reason: "a metadata document is not UTF-8",
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use loreforge_core::library::model::Rating;

    use super::*;
    use crate::Series;

    /// A minimal EPUB with the given package document, as bytes.
    fn epub_bytes(opf: &str) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default();
        let entries: [(&str, &[u8], SimpleFileOptions); 4] = [
            ("mimetype", b"application/epub+zip", stored),
            (
                CONTAINER,
                br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
                deflated,
            ),
            ("OEBPS/content.opf", opf.as_bytes(), deflated),
            ("OEBPS/cover.jpg", b"\xFF\xD8 not really a jpeg", stored),
        ];
        for (name, bytes, options) in entries {
            writer.start_file(name, options).expect("start entry");
            writer.write_all(bytes).expect("write entry");
        }
        writer.finish().expect("finish archive").into_inner()
    }

    const EPUB2: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:identifier id="uid" opf:scheme="uuid">1111</dc:identifier>
    <dc:title>Old</dc:title>
    <dc:creator opf:role="edt">Ed Itor</dc:creator>
    <meta name="cover" content="cover"/>
  </metadata>
  <manifest><item id="cover" href="cover.jpg" media-type="image/jpeg"/></manifest>
  <spine/>
</package>"#;

    fn full() -> BookMetadata {
        BookMetadata {
            title: Some("Dune: Part, One".to_owned()),
            title_sort: Some("Dune Part One".to_owned()),
            authors: vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()],
            author_sort: Some("Herbert, Frank & Herbert, Brian".to_owned()),
            tags: vec!["sf".to_owned(), "classic".to_owned()],
            series: Some(Series {
                name: "Dune".to_owned(),
                index: 1.5,
            }),
            publisher: Some("Ace & Co".to_owned()),
            published: Some("1965-08-02T05:00:00Z".parse().expect("timestamp")),
            languages: vec!["eng".to_owned(), "fra".to_owned()],
            identifiers: [("goodreads", "123"), ("isbn", "9780441013593")]
                .into_iter()
                .map(|(scheme, value)| (scheme.to_owned(), value.to_owned()))
                .collect(),
            comments: Some("<p>Spice & sand</p>".to_owned()),
            rating: Rating::from_half_stars(8),
        }
    }

    #[test]
    fn written_metadata_reads_back_and_other_entries_survive() -> Result<(), FormatError> {
        let folder = tempfile::tempdir()?;
        for opf in [
            EPUB2.to_owned(),
            EPUB2.replace("version=\"2.0\"", "version=\"3.0\""),
        ] {
            let path = folder.path().join("book.epub");
            std::fs::write(&path, epub_bytes(&opf))?;

            write_metadata(&path, &full())?;

            assert_eq!(read_metadata(&path)?, full());
            let mut archive = ZipArchive::new(File::open(&path)?)?;
            assert_eq!(archive.by_index(0)?.name()?, "mimetype");
            assert_eq!(
                archive.by_index(0)?.compression(),
                CompressionMethod::Stored
            );
            let mut cover = Vec::new();
            archive
                .by_name("OEBPS/cover.jpg")?
                .read_to_end(&mut cover)?;
            assert_eq!(cover, b"\xFF\xD8 not really a jpeg");
            let package = entry_text(&mut archive, "OEBPS/content.opf")?;
            assert!(package.contains("Ed Itor"), "editor kept");
            assert!(package.contains("<meta name=\"cover\" content=\"cover\"/>"));
            assert!(
                package.contains(">1111</dc:identifier>"),
                "unique identifier kept"
            );
            assert!(!folder.path().join("book.epub.loreforge-tmp").exists());
        }
        Ok(())
    }

    #[test]
    fn missing_package_is_reported() -> Result<(), FormatError> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("broken.epub");
        let mut writer = ZipWriter::new(File::create(&path)?);
        writer.start_file("mimetype", SimpleFileOptions::default())?;
        writer.write_all(b"application/epub+zip")?;
        writer.finish()?;

        assert!(matches!(
            read_metadata(&path),
            Err(FormatError::Invalid { format: "EPUB", .. })
        ));
        Ok(())
    }
}
