//! Writing a [`Publication`] as an EPUB 2 book, laid out as Calibre's EPUB output lays one
//! out: the `mimetype` entry first and uncompressed, a container pointing at a package document
//! at the root of the archive, an NCX table of contents beside it, and every resource at its
//! path, so the links between the book's documents keep working.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Cursor, Seek, Write};
use std::path::Path;

use jiff::Timestamp;
use rayon::prelude::*;
use sha1::{Digest, Sha1};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{CONTAINER, uuid_bytes};
use crate::convert::{Publication, Resource, quote};
use crate::replace::replace_file;
use crate::xml::{push_attribute, push_text};
use crate::{FormatError, opf};

/// The content of the `mimetype` entry every EPUB starts with.
const MIMETYPE: &[u8] = b"application/epub+zip";
/// The `id` of the package's unique identifier.
const UID_ID: &str = "uuid_id";
/// The `id` of the NCX table of contents in the manifest.
const NCX_ID: &str = "ncx";
/// Media types whose contents are already compressed, so deflating them again only costs time.
const COMPRESSED_TYPES: [&str; 8] = [
    "image/jpeg",
    "image/png",
    "image/gif",
    "image/webp",
    "font/woff",
    "font/woff2",
    "application/font-woff",
    "audio/mpeg",
];

/// Write `publication` as an EPUB 2 book at `path`, replacing any file there only once the new
/// one is complete.
///
/// Spine items, table of contents entries, guide references and a cover that name no resource
/// of the book are left out. A book with no table of contents gets one entry leading to its
/// first page. The book keeps its unique identifier if that is a UUID; otherwise (as Calibre
/// replaces any other) it gets a UUID made from its title and files' paths, so writing the same
/// book twice gives the same identifier.
///
/// # Errors
///
/// [`FormatError::Invalid`] if the book has no pages to read or a resource is named like a part
/// of the EPUB container (`mimetype`, `META-INF/...`), [`FormatError::Io`] or
/// [`FormatError::Zip`] if the file cannot be written.
///
/// # Examples
///
/// See [`crate::epub::read_publication`].
pub fn write_publication(publication: &Publication, path: &Path) -> Result<(), FormatError> {
    replace_file(path, |file| write_publication_to(publication, file))
}

/// Write `publication` as an EPUB 2 book to `target`, as [`write_publication`] does. The
/// resources are compressed on every core.
///
/// # Errors
///
/// As [`write_publication`].
pub fn write_publication_to<W: Write + Seek>(
    publication: &Publication,
    target: W,
) -> Result<(), FormatError> {
    let taken: HashSet<&str> = publication
        .resources
        .iter()
        .map(|resource| resource.path.as_str())
        .collect();
    if taken
        .iter()
        .any(|path| *path == "mimetype" || path.starts_with("META-INF/"))
    {
        return Err(FormatError::Invalid {
            format: "EPUB",
            reason: "a resource is named like a part of the EPUB container",
        });
    }
    // Manifest ids are the resources' positions: `id1`, `id2`, ...
    let ids: HashMap<&str, usize> = publication
        .resources
        .iter()
        .enumerate()
        .map(|(index, resource)| (resource.path.as_str(), index + 1))
        .collect();
    if !publication
        .spine
        .iter()
        .any(|item| ids.contains_key(item.path.as_str()))
    {
        return Err(FormatError::Invalid {
            format: "EPUB",
            reason: "the spine lists no pages",
        });
    }
    let opf_name = free_name("content", "opf", &taken);
    let ncx_name = free_name("toc", "ncx", &taken);
    let uid = publication
        .unique_identifier
        .as_deref()
        .filter(|uid| uuid_bytes(uid).is_some())
        .map_or_else(|| derived_uuid(publication), str::to_owned);

    let package = package_document(publication, &ids, &ncx_name, &uid)?;
    let ncx = ncx_document(publication, &ids, &uid);
    let mut container = String::with_capacity(320);
    container.push_str(
        "<?xml version=\"1.0\"?>\n<container version=\"1.0\" \
         xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\n  <rootfiles>\n    \
         <rootfile full-path=\"",
    );
    push_attribute(&mut container, &opf_name);
    container.push_str(
        "\" media-type=\"application/oebps-package+xml\"/>\n  </rootfiles>\n</container>\n",
    );

    // Each resource becomes a one-entry archive in memory on its own thread; the compressed
    // entries are then copied into the book as they are (`raw_copy_file`), in manifest order.
    let compressed = publication
        .resources
        .par_iter()
        .map(single_entry_archive)
        .collect::<Result<Vec<_>, _>>()?;

    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut writer = ZipWriter::new(target);
    writer.start_file(
        "mimetype",
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )?;
    writer.write_all(MIMETYPE)?;
    for (name, text) in [
        (CONTAINER, container.as_str()),
        (opf_name.as_str(), package.as_str()),
        (ncx_name.as_str(), ncx.as_str()),
    ] {
        writer.start_file(name, deflated)?;
        writer.write_all(text.as_bytes())?;
    }
    for mut single in compressed {
        writer.raw_copy_file(single.by_index_raw(0)?)?;
    }
    writer.finish()?;
    Ok(())
}

/// A ZIP archive in memory holding only `resource`, deflated unless its media type is already
/// compressed.
fn single_entry_archive(resource: &Resource) -> Result<ZipArchive<Cursor<Vec<u8>>>, FormatError> {
    let method = if COMPRESSED_TYPES.contains(&resource.media_type.as_str()) {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    };
    let buffer = Cursor::new(Vec::with_capacity(resource.data.len() / 2 + 128));
    let mut writer = ZipWriter::new(buffer);
    writer.start_file(
        resource.path.as_str(),
        SimpleFileOptions::default().compression_method(method),
    )?;
    writer.write_all(&resource.data)?;
    Ok(ZipArchive::new(writer.finish()?)?)
}

/// `stem.extension`, or `stem-2.extension`, `stem-3.extension`, ... if a resource already has
/// that path.
fn free_name(stem: &str, extension: &str, taken: &HashSet<&str>) -> String {
    let mut name = format!("{stem}.{extension}");
    let mut number = 1;
    while taken.contains(name.as_str()) {
        number += 1;
        name = format!("{stem}-{number}.{extension}");
    }
    name
}

/// A UUID (version 5 form) made from the SHA-1 of the book's title and its resources' paths.
fn derived_uuid(publication: &Publication) -> String {
    let mut hasher = Sha1::new();
    hasher.update(
        publication
            .metadata
            .title
            .as_deref()
            .unwrap_or_default()
            .as_bytes(),
    );
    for resource in &publication.resources {
        hasher.update(b"\0");
        hasher.update(resource.path.as_bytes());
    }
    let mut bytes: [u8; 20] = hasher.finalize().into();
    // The version (5, name-based with SHA-1) and the RFC 4122 variant bits.
    bytes[6] = (bytes[6] & 0x0F) | 0x50;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let mut uuid = String::with_capacity(36);
    for (index, byte) in bytes[..16].iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            uuid.push('-');
        }
        // Writing to a `String` cannot fail, so the `fmt::Result` is safely ignored.
        let _ = write!(uuid, "{byte:02x}");
    }
    uuid
}

/// `path` and `fragment` as a link from the root of the book.
fn link(path: &str, fragment: Option<&str>) -> String {
    let mut link = quote(path).into_owned();
    if let Some(fragment) = fragment {
        link.push('#');
        link.push_str(&quote(fragment));
    }
    link
}

/// The OPF 2 package document of `publication`, whose resources have the manifest ids `ids`,
/// with its NCX at `ncx_name` and the UUID `uid` as its unique identifier.
fn package_document(
    publication: &Publication,
    ids: &HashMap<&str, usize>,
    ncx_name: &str,
    uid: &str,
) -> Result<String, FormatError> {
    let mut out = String::with_capacity(1024 + publication.resources.len() * 96);
    out.push_str(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<package \
         xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\" unique-identifier=\"",
    );
    out.push_str(UID_ID);
    out.push_str(
        "\">\n  <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:opf=\"http://www.idpf.org/2007/opf\">\n    <dc:identifier id=\"",
    );
    out.push_str(UID_ID);
    out.push_str("\" opf:scheme=\"uuid\">");
    push_text(&mut out, uid);
    out.push_str("</dc:identifier>\n");
    if let Some(id) = publication
        .cover
        .as_deref()
        .and_then(|cover| ids.get(cover))
    {
        let _ = writeln!(out, "    <meta name=\"cover\" content=\"id{id}\"/>");
    }
    out.push_str("  </metadata>\n  <manifest>\n    <item id=\"");
    out.push_str(NCX_ID);
    out.push_str("\" href=\"");
    push_attribute(&mut out, &quote(ncx_name));
    out.push_str("\" media-type=\"application/x-dtbncx+xml\"/>\n");
    for (index, resource) in publication.resources.iter().enumerate() {
        let _ = write!(out, "    <item id=\"id{}\" href=\"", index + 1);
        push_attribute(&mut out, &quote(&resource.path));
        out.push_str("\" media-type=\"");
        push_attribute(&mut out, &resource.media_type);
        out.push_str("\"/>\n");
    }
    out.push_str("  </manifest>\n  <spine toc=\"");
    out.push_str(NCX_ID);
    out.push_str("\">\n");
    for item in &publication.spine {
        if let Some(id) = ids.get(item.path.as_str()) {
            let linear = if item.linear { "" } else { " linear=\"no\"" };
            let _ = writeln!(out, "    <itemref idref=\"id{id}\"{linear}/>");
        }
    }
    out.push_str("  </spine>\n");
    let guide: Vec<_> = publication
        .guide
        .iter()
        .filter(|reference| ids.contains_key(reference.path.as_str()))
        .collect();
    if !guide.is_empty() {
        out.push_str("  <guide>\n");
        for reference in guide {
            out.push_str("    <reference type=\"");
            push_attribute(&mut out, &reference.kind);
            out.push_str("\" title=\"");
            push_attribute(&mut out, &reference.title);
            out.push_str("\" href=\"");
            push_attribute(
                &mut out,
                &link(&reference.path, reference.fragment.as_deref()),
            );
            out.push_str("\"/>\n");
        }
        out.push_str("  </guide>\n");
    }
    out.push_str("</package>\n");

    // The metadata is written by the same code that edits books' metadata in place. EPUB 2
    // requires a language, so an unknown one is written as `und`, as Calibre does.
    let mut metadata = publication.metadata.clone();
    if metadata.languages.is_empty() {
        metadata.languages.push("und".to_owned());
    }
    opf::write_metadata(&out, &metadata, Timestamp::now())
}

/// The NCX table of contents of `publication`, whose resources have the manifest ids `ids`,
/// for a book whose unique identifier is `uid`.
fn ncx_document(publication: &Publication, ids: &HashMap<&str, usize>, uid: &str) -> String {
    let title = publication.metadata.title.as_deref().unwrap_or("Unknown");
    let mut entries: Vec<(&str, usize, &str, Option<&str>)> = publication
        .toc
        .iter()
        .filter(|link| ids.contains_key(link.path.as_str()))
        .map(|link| {
            (
                link.title.as_str(),
                link.depth,
                link.path.as_str(),
                link.fragment.as_deref(),
            )
        })
        .collect();
    if entries.is_empty()
        && let Some(first) = publication
            .spine
            .iter()
            .find(|item| ids.contains_key(item.path.as_str()))
    {
        entries.push((title, 0, first.path.as_str(), None));
    }

    let mut points = String::with_capacity(entries.len() * 160);
    // How many navigation points are open; an entry nests at most one level below the one
    // before it, whatever depth it claims.
    let mut open = 0;
    let mut deepest = 0;
    for (index, (label, depth, path, fragment)) in entries.into_iter().enumerate() {
        let depth = depth.min(open);
        for _ in depth..open {
            points.push_str("</navPoint>\n");
        }
        open = depth + 1;
        deepest = deepest.max(open);
        let _ = write!(
            points,
            "<navPoint id=\"num_{order}\" playOrder=\"{order}\"><navLabel><text>",
            order = index + 1
        );
        push_text(&mut points, label);
        points.push_str("</text></navLabel><content src=\"");
        push_attribute(&mut points, &link(path, fragment));
        points.push_str("\"/>\n");
    }
    for _ in 0..open {
        points.push_str("</navPoint>\n");
    }

    let mut out = String::with_capacity(512 + points.len());
    out.push_str(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ncx \
         xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\">\n  <head>\n    \
         <meta name=\"dtb:uid\" content=\"",
    );
    push_attribute(&mut out, uid);
    let _ = write!(
        out,
        "\"/>\n    <meta name=\"dtb:depth\" content=\"{deepest}\"/>\n    \
         <meta name=\"dtb:totalPageCount\" content=\"0\"/>\n    \
         <meta name=\"dtb:maxPageNumber\" content=\"0\"/>\n  </head>\n  <docTitle><text>"
    );
    push_text(&mut out, title);
    out.push_str("</text></docTitle>\n<navMap>\n");
    out.push_str(&points);
    out.push_str("</navMap>\n</ncx>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::{SpineItem, TocLink};

    fn page(path: &str) -> Resource {
        Resource {
            path: path.to_owned(),
            media_type: "application/xhtml+xml".to_owned(),
            data: b"<html/>".to_vec(),
        }
    }

    fn toc_link(title: &str, depth: usize, path: &str) -> TocLink {
        TocLink {
            title: title.to_owned(),
            depth,
            path: path.to_owned(),
            fragment: None,
        }
    }

    #[test]
    fn free_names_avoid_resource_paths() {
        let taken: HashSet<&str> = ["content.opf", "content-2.opf"].into_iter().collect();
        assert_eq!(free_name("toc", "ncx", &taken), "toc.ncx");
        assert_eq!(free_name("content", "opf", &taken), "content-3.opf");
    }

    #[test]
    fn derived_uuids_are_stable_version_5_uuids() {
        let publication = Publication {
            resources: vec![page("a.xhtml")],
            ..Publication::default()
        };

        let uuid = derived_uuid(&publication);

        assert_eq!(uuid, derived_uuid(&publication));
        assert_eq!(uuid.len(), 36);
        assert_eq!(uuid.as_bytes()[14], b'5');
        assert!(uuid_bytes(&uuid).is_some());
    }

    #[test]
    fn toc_entries_nest_at_most_one_level_deeper_than_the_last() {
        let publication = Publication {
            resources: vec![page("a.xhtml")],
            toc: vec![
                toc_link("One", 0, "a.xhtml"),
                toc_link("Deep", 3, "a.xhtml"),
                toc_link("Two", 0, "a.xhtml"),
                toc_link("Gone", 0, "missing.xhtml"),
            ],
            ..Publication::default()
        };
        let ids = HashMap::from([("a.xhtml", 1)]);

        let ncx = ncx_document(&publication, &ids, "x");

        let shape: String = ncx
            .lines()
            .filter_map(|line| {
                if line.starts_with("<navPoint") {
                    Some('(')
                } else if line == "</navPoint>" {
                    Some(')')
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(shape, "(())()");
        assert!(ncx.contains("<meta name=\"dtb:depth\" content=\"2\"/>"));
        assert!(!ncx.contains("Gone"));
    }

    #[test]
    fn a_book_without_a_toc_gets_an_entry_for_its_first_page() {
        let publication = Publication {
            resources: vec![page("a.xhtml")],
            spine: vec![SpineItem {
                path: "a.xhtml".to_owned(),
                linear: true,
            }],
            ..Publication::default()
        };
        let ids = HashMap::from([("a.xhtml", 1)]);

        let ncx = ncx_document(&publication, &ids, "x");

        assert!(ncx.contains("<text>Unknown</text></navLabel><content src=\"a.xhtml\"/>"));
    }
}
