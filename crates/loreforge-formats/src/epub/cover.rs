//! Finding an EPUB's cover image the way Calibre's EPUB metadata reader does.
//!
//! The package's raster cover comes first, its bytes taken as they are. Without one (or when
//! its entry is missing), the first spine item stands in: as it is if it is a JPEG image, else
//! the image of a title page that is nothing but a picture. Any other first page is drawn as a
//! picture (see [`crate::cover::render`]) when LoreForge is built with the `render` feature (on by
//! default); without it the book has no cover then. A cover listed as encrypted (other than font
//! obfuscation) is never read.

use std::io::{Read, Seek};

use zip::ZipArchive;

use crate::FormatError;
use crate::archive::entry_bytes;
use crate::cover::opf::{Lenient, epub3_first_spine_item, epub3_raster_cover, major_version};
use crate::cover::page::image_links;
use crate::cover::{Cover, ImageFormat, folder_of, resolve};
use crate::html;
use crate::tree::{Element, parse_root};

/// Where an EPUB lists its encrypted entries.
const ENCRYPTION: &str = "META-INF/encryption.xml";
/// Font obfuscation algorithms, which do not hide an entry from readers.
pub(super) const OBFUSCATION_ALGORITHMS: [&str; 2] = [
    "http://ns.adobe.com/pdf/enc#RC",
    "http://www.idpf.org/2008/embedding",
];

/// The cover of the EPUB `archive`, whose package document is `package` at `package_path`.
pub(super) fn cover<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    package_path: &str,
    package: &str,
) -> Result<Option<Cover>, FormatError> {
    let root = parse_root(package, "the OPF package")?;
    let version = major_version(&root);
    // Owned copies, so the borrow of the parsed package ends here.
    let (raster, first_page) = if version < 3 {
        let lenient = Lenient::new(&root);
        (
            lenient.raster_cover(version).map(str::to_owned),
            lenient.first_spine_item().map(str::to_owned),
        )
    } else {
        (
            epub3_raster_cover(&root).map(str::to_owned),
            epub3_first_spine_item(&root).map(str::to_owned),
        )
    };
    let base = folder_of(package_path);
    let encryption = encryption_entries(archive)?;
    // A later entry for the same file replaces an earlier one, as in Calibre's map.
    let is_encrypted = |name: &str| {
        encryption
            .iter()
            .rev()
            .find(|(uri, _)| uri == name)
            .is_some_and(|(_, algorithm)| !OBFUSCATION_ALGORITHMS.contains(&algorithm.as_str()))
    };
    if let Some(raster) = raster.filter(|raster| !raster.is_empty())
        && let Some(name) = resolve(base, &raster)
    {
        if is_encrypted(&name) {
            return Ok(None);
        }
        if let Some(data) = entry_bytes(archive, &name)? {
            return Ok(Some(Cover::new(data)));
        }
    }
    let Some(page_name) = first_page.and_then(|page| resolve(base, &page)) else {
        return Ok(None);
    };
    if is_encrypted(&page_name) {
        return Ok(None);
    }
    let Some(page) = entry_bytes(archive, &page_name)? else {
        return Ok(None);
    };
    // Some manga books start their spine with the cover image itself.
    if ImageFormat::sniff(&page) == Some(ImageFormat::Jpeg) {
        return Ok(Some(Cover::new(page)));
    }
    let folder = folder_of(&page_name);
    for link in image_links(&html::decode(&page)) {
        // The link is joined to the page's folder part by part, so a leading `/` adds nothing.
        let Some(name) = resolve(folder, link.trim_start_matches('/')) else {
            continue;
        };
        if let Some(data) = entry_bytes(archive, &name)?
            && ImageFormat::sniff(&data).is_some_and(|format| format != ImageFormat::Svg)
        {
            return Ok(Some(Cover::new(data)));
        }
    }
    first_page_drawn(archive, &page_name, &page)
}

/// The first page `page`, the entry `page_name` of `archive`, drawn as a cover.
///
/// Calibre draws any first page that is not already a cover picture, whatever it holds: text,
/// an image that is missing or not a raster picture, or an image file other than a JPEG.
#[cfg(feature = "render")]
fn first_page_drawn<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    page_name: &str,
    page: &[u8],
) -> Result<Option<Cover>, FormatError> {
    crate::cover::render::render_page(page, page_name, |name| entry_bytes(archive, name))
        .map(|jpeg| Some(Cover::new(jpeg)))
}

/// Without the renderer, a first page that is not a picture gives no cover.
#[cfg(not(feature = "render"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as the renderer's version"
)]
fn first_page_drawn<R: Read + Seek>(
    _archive: &mut ZipArchive<R>,
    _page_name: &str,
    _page: &[u8],
) -> Result<Option<Cover>, FormatError> {
    Ok(None)
}

/// The entries `META-INF/encryption.xml` lists, with their algorithms, in order; none if the
/// file is missing or malformed, as Calibre treats it.
pub(super) fn encryption_entries<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Vec<(String, String)>, FormatError> {
    let Some(bytes) = entry_bytes(archive, ENCRYPTION)? else {
        return Ok(Vec::new());
    };
    let text = String::from_utf8_lossy(&bytes);
    let Ok(root) = parse_root(&text, "META-INF/encryption.xml") else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    root.element.visit_descendants(&mut |method, parent| {
        if !method.name.contains("EncryptionMethod") {
            return;
        }
        let algorithm = method.attribute("Algorithm").unwrap_or_default();
        let uri = cipher_reference(parent).unwrap_or_default();
        if !uri.is_empty() && !algorithm.is_empty() {
            entries.push((uri.to_owned(), algorithm.to_owned()));
        }
    });
    Ok(entries)
}

/// The `URI` of the first element below `element` whose name contains `CipherReference`.
fn cipher_reference(element: &Element) -> Option<&str> {
    let mut found = None;
    element.visit_descendants(&mut |child, _| {
        if found.is_none() && child.name.contains("CipherReference") {
            found = Some(child.attribute("URI").unwrap_or_default());
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write as _};

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-png-";
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0\0\x10JFIF\0-jpeg-";

    /// An archive of `entries`.
    fn archive(entries: &[(&str, &[u8])]) -> ZipArchive<Cursor<Vec<u8>>> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .expect("entry");
            writer.write_all(data).expect("entry data");
        }
        ZipArchive::new(Cursor::new(writer.finish().expect("finish").into_inner()))
            .expect("readable archive")
    }

    /// A package of `version` with `metadata`, `manifest` and `spine` contents.
    fn package(version: &str, metadata: &str, manifest: &str, spine: &str) -> String {
        format!(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="{version}"><metadata>{metadata}</metadata><manifest>{manifest}</manifest><spine>{spine}</spine></package>"#
        )
    }

    /// The cover of a book whose package is `package` (at `OEBPS/content.opf`) and whose other
    /// entries are `entries`.
    fn cover_of(package: &str, entries: &[(&str, &[u8])]) -> Option<Vec<u8>> {
        cover(&mut archive(entries), "OEBPS/content.opf", package)
            .expect("readable book")
            .map(Cover::into_data)
    }

    const PAGE_ITEM: &str =
        r#"<item id="p" href="text/p.xhtml" media-type="application/xhtml+xml"/>"#;

    #[test]
    fn the_raster_cover_comes_first() {
        let opf = package(
            "2.0",
            r#"<meta name="cover" content="c"/>"#,
            &format!(r#"<item id="c" href="img/my%20c.png" media-type="image/png"/>{PAGE_ITEM}"#),
            r#"<itemref idref="p"/>"#,
        );
        let found = cover_of(
            &opf,
            &[
                ("OEBPS/img/my c.png", PNG),
                ("OEBPS/text/p.xhtml", b"<p>x</p>"),
            ],
        );
        assert_eq!(found.as_deref(), Some(PNG));
    }

    #[test]
    fn epub3_prefers_the_cover_image_property() {
        let opf = package(
            "3.0",
            r#"<meta name="cover" content="a"/>"#,
            r#"<item id="a" href="a.png" media-type="image/png"/><item id="b" href="b.jpg" media-type="image/jpeg" properties="nav cover-image"/>"#,
            "",
        );
        let found = cover_of(&opf, &[("OEBPS/a.png", PNG), ("OEBPS/b.jpg", JPEG)]);
        assert_eq!(found.as_deref(), Some(JPEG));
    }

    #[test]
    fn without_a_raster_cover_the_first_page_stands_in() {
        let svg_page = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="../img/c.png"/></svg></body></html>"#;
        let opf = package(
            "2.0",
            r#"<meta name="cover" content="missing"/>"#,
            &format!(r#"<item id="missing" href="gone.png" media-type="image/png"/>{PAGE_ITEM}"#),
            r#"<itemref idref="p"/>"#,
        );
        let found = cover_of(
            &opf,
            &[("OEBPS/text/p.xhtml", svg_page), ("OEBPS/img/c.png", PNG)],
        );
        assert_eq!(found.as_deref(), Some(PNG));

        let jpeg_page = package(
            "2.0",
            "",
            r#"<item id="i" href="i.jpg" media-type="image/jpeg"/>"#,
            r#"<itemref idref="i"/>"#,
        );
        assert_eq!(
            cover_of(&jpeg_page, &[("OEBPS/i.jpg", JPEG)]).as_deref(),
            Some(JPEG)
        );

        let text_page = package("2.0", "", PAGE_ITEM, r#"<itemref idref="p"/>"#);
        let drawn = cover_of(&text_page, &[("OEBPS/text/p.xhtml", b"<p>Chapter 1</p>")]);
        if cfg!(feature = "render") {
            let drawn = drawn.expect("the first page drawn");
            assert_eq!(
                Cover::new(drawn).format(),
                Some(ImageFormat::Jpeg),
                "drawn as Calibre draws pages"
            );
        } else {
            assert_eq!(drawn, None);
        }
    }

    #[test]
    fn encrypted_covers_are_not_read_but_obfuscated_ones_are() {
        let opf = package(
            "2.0",
            r#"<meta name="cover" content="c"/>"#,
            r#"<item id="c" href="c.png" media-type="image/png"/>"#,
            "",
        );
        let listing = |algorithm: &str| {
            format!(
                r#"<encryption xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:EncryptionMethod Algorithm="{algorithm}"/><enc:CipherData><enc:CipherReference URI="OEBPS/c.png"/></enc:CipherData></enc:EncryptedData></encryption>"#
            )
        };
        let encrypted = listing("http://www.w3.org/2001/04/xmlenc#aes128-cbc");
        let obfuscated = listing("http://www.idpf.org/2008/embedding");
        assert_eq!(
            cover_of(
                &opf,
                &[("OEBPS/c.png", PNG), (ENCRYPTION, encrypted.as_bytes())]
            ),
            None
        );
        assert_eq!(
            cover_of(
                &opf,
                &[("OEBPS/c.png", PNG), (ENCRYPTION, obfuscated.as_bytes())]
            )
            .as_deref(),
            Some(PNG)
        );
    }
}
