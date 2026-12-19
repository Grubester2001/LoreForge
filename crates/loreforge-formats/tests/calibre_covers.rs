//! Cover images checked against Calibre's `ebook-meta --get-cover` (opt-in: set
//! `LOREFORGE_CALIBREDB` to `calibredb`; `ebook-meta` and `ebook-convert` are found next to
//! it).
//!
//! Crafted books (comics as CBZ, CBR and CB7) exercise each rule Calibre follows to find a
//! cover; real EPUBs (from `LOREFORGE_REAL_BOOKS`) and the MOBI, AZW3, FB2, DOCX, TXTZ and HTMLZ
//! files Calibre converts them to check the common cases. LoreForge must return the same bytes Calibre saves, except
//! for MOBI covers Calibre converts to JPEG itself, where the picture's size must match.
//! PDF covers, which another renderer draws, must have the same size as Calibre's and differ
//! little on average. Covers stored in a library must match what `calibredb set_metadata`
//! stores.

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use common::pdf::one_page_pdf;
use common::rar::{RarSpec, build_rar5};
use common::{calibre_cover, calibre_tool, files_below};
use image::{DynamicImage, ImageFormat as Encoding, Rgb, RgbImage};
use loreforge_core::library::calibre::{COVER_FILE, CalibreLibrary, DATABASE_FILE, OpenMode};
use loreforge_core::library::ids::BookId;
use loreforge_formats::cover::generate::CoverDesign;
use loreforge_formats::cover::{Cover, ImageFormat};
use loreforge_formats::{FormatError, comic, docx, epub, extz, fb2, mobi, pdf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

mod common;

/// A reader of covers.
type ReadCover = fn(&Path) -> Result<Option<Cover>, FormatError>;
/// Crafted books: a name and the file's bytes.
type Cases = Vec<(&'static str, Vec<u8>)>;
/// A maker of archives from entries: a name and the entry's bytes.
type BuildArchive = fn(&[(&'static str, Vec<u8>)]) -> Vec<u8>;

/// An encoded `width` by `height` picture in `encoding`, coloured by `shade` so that each is
/// different.
fn picture(width: u32, height: u32, shade: u8, encoding: Encoding) -> Vec<u8> {
    let image = RgbImage::from_pixel(width, height, Rgb([shade, 255 - shade, 90]));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut out, encoding)
        .expect("encodes");
    out.into_inner()
}

/// A ZIP archive of `entries`, the first stored (as an EPUB's `mimetype` must be).
fn archive<Name: AsRef<str>>(entries: &[(Name, Vec<u8>)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (position, (name, data)) in entries.iter().enumerate() {
        let method = if position == 0 {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        writer
            .start_file(
                name.as_ref(),
                SimpleFileOptions::default().compression_method(method),
            )
            .expect("entry");
        writer.write_all(data).expect("entry data");
    }
    writer.finish().expect("finish").into_inner()
}

/// An EPUB whose package `OEBPS/content.opf` has `version`, `metadata` children, `manifest`
/// items and `spine` item references, with `extra` entries.
fn epub_book(version: &str, parts: [&str; 3], extra: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let [metadata, manifest, spine] = parts;
    let package = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="{version}" unique-identifier="id">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
<dc:title>Cover test</dc:title><dc:identifier id="id">x</dc:identifier>
<dc:language>en</dc:language>{metadata}</metadata>
<manifest>{manifest}</manifest><spine>{spine}</spine></package>"#
    );
    let mut entries = vec![
        ("mimetype", b"application/epub+zip".to_vec()),
        (
            "META-INF/container.xml",
            br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.to_vec(),
        ),
        ("OEBPS/content.opf", package.into_bytes()),
    ];
    entries.extend(extra);
    archive(&entries)
}

/// A title page holding one SVG image that links to `link`.
fn svg_page(link: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Cover</title></head><body><div><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" version="1.1" viewBox="0 0 600 800"><title>Cover test</title><image width="600" height="800" xlink:href="{link}"/></svg></div></body></html>"#
    )
    .into_bytes()
}

/// A title page holding one `<img>` with `src` and `alt`, and `text`.
fn img_page(src: &str, alt: &str, text: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Cover</title></head><body><div><img src="{src}" alt="{alt}"/>{text}</div></body></html>"#
    )
    .into_bytes()
}

/// A manifest item.
fn item(id: &str, href: &str, kind: &str) -> String {
    format!(r#"<item id="{id}" href="{href}" media-type="{kind}"/>"#)
}

/// Encryption metadata listing `uri` as encrypted with `algorithm`.
fn encryption(uri: &str, algorithm: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0"?><encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:EncryptionMethod Algorithm="{algorithm}"/><enc:CipherData><enc:CipherReference URI="{uri}"/></enc:CipherData></enc:EncryptedData></encryption>"#
    )
    .into_bytes()
}

/// Crafted EPUBs: a name and the book.
#[expect(clippy::too_many_lines, reason = "one entry per case")]
fn epub_cases() -> Cases {
    let png = |shade| picture(60, 80, shade, Encoding::Png);
    let jpeg = |shade| picture(60, 80, shade, Encoding::Jpeg);
    let page = item("p", "page.xhtml", "application/xhtml+xml");
    vec![
        (
            "meta_id",
            epub_book(
                "2.0",
                [
                    r#"<meta name="cover" content="c"/>"#,
                    &format!("{}{page}", item("c", "images/c.png", "image/png")),
                    r#"<itemref idref="p"/>"#,
                ],
                vec![
                    ("OEBPS/images/c.png", png(1)),
                    ("OEBPS/page.xhtml", img_page("x.png", "", "")),
                ],
            ),
        ),
        (
            "meta_href",
            epub_book(
                "2.0",
                [
                    r#"<meta name="cover" content="images/c.png"/>"#,
                    &format!("{}{page}", item("img", "images/c.png", "image/png")),
                    r#"<itemref idref="p"/>"#,
                ],
                vec![("OEBPS/images/c.png", png(2))],
            ),
        ),
        (
            "meta_names_page_svg",
            epub_book(
                "2.0",
                [
                    r#"<meta name="cover" content="p"/>"#,
                    &format!("{page}{}", item("c", "images/c.png", "image/png")),
                    r#"<itemref idref="p"/>"#,
                ],
                vec![
                    ("OEBPS/page.xhtml", svg_page("images/c.png")),
                    ("OEBPS/images/c.png", png(3)),
                ],
            ),
        ),
        (
            "quoted_href",
            epub_book(
                "2.0",
                [
                    r#"<meta name="cover" content="c"/>"#,
                    &item("c", "images/my%20cover.png", "image/png"),
                    "",
                ],
                vec![("OEBPS/images/my cover.png", png(4))],
            ),
        ),
        (
            "epub3_property",
            epub_book(
                "3.0",
                [
                    r#"<meta name="cover" content="a"/>"#,
                    &format!(
                        r#"{}<item id="b" href="b.png" media-type="image/png" properties="cover-image"/>{page}"#,
                        item("a", "a.png", "image/png")
                    ),
                    r#"<itemref idref="p"/>"#,
                ],
                vec![("OEBPS/a.png", png(5)), ("OEBPS/b.png", png(6))],
            ),
        ),
        (
            "epub3_meta",
            epub_book(
                "3.0",
                [
                    r#"<meta name="cover" content="a"/>"#,
                    &format!("{}{page}", item("a", "a.png", "image/png")),
                    r#"<itemref idref="p"/>"#,
                ],
                vec![("OEBPS/a.png", png(7))],
            ),
        ),
        (
            "epub3_image_spine",
            epub_book(
                "3.0",
                [
                    "",
                    &format!("{}{page}", item("i", "i.png", "image/png")),
                    r#"<itemref idref="i"/><itemref idref="p"/>"#,
                ],
                vec![("OEBPS/i.png", png(8))],
            ),
        ),
        (
            "jpeg_first_page",
            epub_book(
                "2.0",
                [
                    "",
                    &item("i", "i.jpg", "image/jpeg"),
                    r#"<itemref idref="i"/>"#,
                ],
                vec![("OEBPS/i.jpg", jpeg(9))],
            ),
        ),
        (
            "simple_img_page",
            epub_book(
                "2.0",
                ["", &page, r#"<itemref idref="p"/>"#],
                vec![
                    ("OEBPS/page.xhtml", img_page("images/c.png", "", "")),
                    ("OEBPS/images/c.png", png(10)),
                ],
            ),
        ),
        (
            "alt_cover_page",
            epub_book(
                "2.0",
                ["", &page, r#"<itemref idref="p"/>"#],
                vec![
                    ("OEBPS/page.xhtml", img_page("c.png", "Cover", " caption")),
                    ("OEBPS/c.png", png(11)),
                ],
            ),
        ),
        (
            "missing_raster_uses_page",
            epub_book(
                "2.0",
                [
                    r#"<meta name="cover" content="c"/>"#,
                    &format!("{}{page}", item("c", "gone.png", "image/png")),
                    r#"<itemref idref="p"/>"#,
                ],
                vec![
                    ("OEBPS/page.xhtml", svg_page("../OEBPS/real.png")),
                    ("OEBPS/real.png", png(12)),
                ],
            ),
        ),
        (
            "encrypted",
            epub_book(
                "2.0",
                [
                    r#"<meta name="cover" content="c"/>"#,
                    &format!("{}{page}", item("c", "c.png", "image/png")),
                    r#"<itemref idref="p"/>"#,
                ],
                vec![
                    ("OEBPS/c.png", png(13)),
                    ("OEBPS/page.xhtml", svg_page("c.png")),
                    (
                        "META-INF/encryption.xml",
                        encryption("OEBPS/c.png", "http://www.w3.org/2001/04/xmlenc#aes128-cbc"),
                    ),
                ],
            ),
        ),
        (
            "obfuscated",
            epub_book(
                "2.0",
                [
                    r#"<meta name="cover" content="c"/>"#,
                    &item("c", "c.png", "image/png"),
                    "",
                ],
                vec![
                    ("OEBPS/c.png", png(14)),
                    (
                        "META-INF/encryption.xml",
                        encryption("OEBPS/c.png", "http://www.idpf.org/2008/embedding"),
                    ),
                ],
            ),
        ),
        ("no_cover", epub_book("2.0", ["", "", ""], Vec::new())),
    ]
}

/// Base64 of `data`.
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let bytes = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let group = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]);
        for position in 0..4 {
            if position <= chunk.len() {
                out.push(char::from(
                    ALPHABET[(group >> (18 - 6 * position) & 63) as usize],
                ));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Crafted FB2 books: a name and the document.
fn fb2_cases() -> Cases {
    let png = base64(&picture(60, 80, 20, Encoding::Png));
    let book = |coverpage: &str, binaries: &str| {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><book-title>Cover test</book-title><lang>en</lang>{coverpage}</title-info></description><body><p>x</p></body>{binaries}</FictionBook>"#
        )
        .into_bytes()
    };
    vec![
        (
            "coverpage",
            book(
                r##"<coverpage><image l:href="#c.png"/></coverpage>"##,
                &format!(
                    r#"<binary id="c.png" content-type="image/png">
{png}
</binary>"#
                ),
            ),
        ),
        (
            "default_type",
            book(
                r##"<coverpage><image l:href="#c"/></coverpage>"##,
                &format!(r#"<binary id="c">{png}</binary>"#),
            ),
        ),
        (
            "odd_type_with_extension",
            book(
                r##"<coverpage><image l:href="#c.png"/></coverpage>"##,
                &format!(r#"<binary id="c.png" content-type="image/jpg">{png}</binary>"#),
            ),
        ),
        (
            "odd_type_without_extension",
            book(
                r##"<coverpage><image l:href="#c"/></coverpage>"##,
                &format!(r#"<binary id="c" content-type="image/jpg">{png}</binary>"#),
            ),
        ),
        (
            "unpadded",
            book(
                r##"<coverpage><image l:href="#c"/></coverpage>"##,
                &format!(
                    r#"<binary id="c" content-type="image/png">{}</binary>"#,
                    png.trim_end_matches('=')
                ),
            ),
        ),
        (
            "no_hash",
            book(
                r#"<coverpage><image l:href="c"/></coverpage>"#,
                &format!(r#"<binary id="c">{png}</binary>"#),
            ),
        ),
    ]
}

/// A DOCX whose body holds `body` and whose `word/media` holds `images`.
fn docx_book(body: &str, images: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let relationships = images.iter().fold(String::new(), |mut out, (name, _)| {
        // Writing into a `String` cannot fail.
        let _ = write!(
            out,
            r#"<Relationship Id="{name}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/{name}"/>"#
        );
        out
    });
    let mut entries: Vec<(String, Vec<u8>)> = vec![
        (
            "[Content_Types].xml".to_owned(),
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_vec(),
        ),
        (
            "_rels/.rels".to_owned(),
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_vec(),
        ),
        (
            "word/document.xml".to_owned(),
            format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml"><w:body>{body}</w:body></w:document>"#
            )
            .into_bytes(),
        ),
        (
            "word/_rels/document.xml.rels".to_owned(),
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{relationships}</Relationships>"#
            )
            .into_bytes(),
        ),
    ];
    entries.extend(
        images
            .iter()
            .map(|(name, data)| (format!("word/media/{name}"), data.clone())),
    );
    archive(&entries)
}

/// A drawing showing the image with relationship id `id`.
fn drawing(id: &str) -> String {
    format!(
        r#"<w:p><w:r><w:drawing><a:graphic><a:blip r:embed="{id}"/></a:graphic></w:drawing></w:r></w:p>"#
    )
}

/// Crafted DOCX documents: a name and the document.
fn docx_cases() -> Cases {
    let small = ("small.png", picture(100, 100, 30, Encoding::Png));
    let wide = ("wide.png", picture(800, 400, 31, Encoding::Png));
    let tall = ("tall.png", picture(400, 600, 32, Encoding::Png));
    let bitmap = ("tall.bmp", picture(400, 600, 33, Encoding::Bmp));
    vec![
        (
            "first_fitting",
            docx_book(
                &format!(
                    "{}{}{}",
                    drawing("small.png"),
                    drawing("wide.png"),
                    drawing("tall.png")
                ),
                &[small.clone(), wide, tall.clone()],
            ),
        ),
        (
            "vml",
            docx_book(
                r#"<w:p><w:r><w:pict><v:shape><v:imagedata r:id="tall.png"/></v:shape></w:pict></w:r></w:p>"#,
                std::slice::from_ref(&tall),
            ),
        ),
        ("unmeasured", docx_book(&drawing("tall.bmp"), &[bitmap])),
        (
            "outside_drawing",
            docx_book(r#"<w:p><a:blip r:embed="tall.png"/></w:p>"#, &[tall]),
        ),
        ("none", docx_book(&drawing("small.png"), &[small])),
    ]
}

/// A stored RAR 5 archive of `entries`.
fn rar_archive(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    build_rar5(&RarSpec {
        files: entries
            .iter()
            .map(|(name, data)| ((*name).to_owned(), data.clone()))
            .collect(),
        ..RarSpec::default()
    })
}

/// A 7-Zip archive of `entries`, in order.
fn seven_zip_archive(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut writer =
        sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).expect("start a 7-Zip archive");
    for (name, data) in entries {
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file(name),
                Some(data.as_slice()),
            )
            .expect("add a 7-Zip entry");
    }
    writer
        .finish()
        .expect("finish a 7-Zip archive")
        .into_inner()
}

/// Crafted comic archives made with `archive`: a name and the archive.
fn comic_cases(archive: BuildArchive) -> Cases {
    let page = |shade| picture(30, 40, shade, Encoding::Png);
    let named = |names: &[&'static str]| -> Vec<u8> {
        let entries: Vec<(&str, Vec<u8>)> = names
            .iter()
            .enumerate()
            .map(|(number, name)| (*name, page(u8::try_from(number).expect("few pages") * 20)))
            .collect();
        archive(&entries)
    };
    vec![
        ("numbers", named(&["page10.png", "page2.png", "page1x.png"])),
        ("case", named(&["b.png", "A.png", "a.png"])),
        (
            "punctuation",
            named(&["img_1.png", "img 1.png", "img-1.png", "img1.png"]),
        ),
        ("folders", named(&["x/10.png", "x/2.png", "x-1.png"])),
        ("zeros", named(&["p01.png", "p1.jpg"])),
        ("macos", named(&["__MACOSX/._a.png", "notes.txt", "b.png"])),
        ("not_images", named(&["readme.txt"])),
    ]
}

/// A TXTZ holding `package` as `metadata.opf` and `entries`.
fn txtz_book(package: &str, entries: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let mut all = vec![
        ("index.txt", b"Text".to_vec()),
        ("metadata.opf", package.as_bytes().to_vec()),
    ];
    all.extend(entries);
    archive(&all)
}

/// Crafted TXTZ archives: a name and the archive.
fn extz_cases() -> Cases {
    let png = |shade| picture(60, 80, shade, Encoding::Png);
    let package = |metadata: &str, rest: &str| {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Cover test</dc:title>{metadata}</metadata>{rest}</package>"#
        )
    };
    vec![
        (
            "raster",
            txtz_book(
                &package(
                    r#"<meta name="cover" content="c"/>"#,
                    &format!("<manifest>{}</manifest>", item("c", "c.png", "image/png")),
                ),
                vec![("c.png", png(40))],
            ),
        ),
        (
            "guide_item",
            txtz_book(
                &package(
                    "",
                    &format!(
                        r#"<manifest>{}</manifest><guide><reference type="cover" href="g.png"/></guide>"#,
                        item("g", "g.png", "image/png")
                    ),
                ),
                vec![("g.png", png(41))],
            ),
        ),
        (
            "meta_link",
            txtz_book(
                &package(r#"<meta name="cover" content="m.png"/>"#, ""),
                vec![("m.png", png(42))],
            ),
        ),
        (
            "guide_link",
            txtz_book(
                &package(
                    "",
                    r#"<guide><reference type="other.ms-coverimage" href="h.jpeg"/></guide>"#,
                ),
                vec![("h.jpeg", png(43))],
            ),
        ),
        (
            "relpath",
            txtz_book(
                r#"<?xml version="1.0"?><metadata><dc-metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:Title>Legacy</dc:Title></dc-metadata><x-metadata><meta name="cover" content="cover"/></x-metadata><cover-relpath-from-base>cover.png</cover-relpath-from-base></metadata>"#,
                vec![("cover.png", png(44))],
            ),
        ),
        ("none", txtz_book(&package("", ""), Vec::new())),
    ]
}

/// Whether two covers show the same picture: the same bytes, or (for covers converted to JPEG)
/// JPEG images of the same size.
fn same_picture(ours: &[u8], calibre: &[u8]) -> bool {
    let size = |data: &[u8]| {
        image::load_from_memory(data)
            .ok()
            .map(|image| (image.width(), image.height()))
    };
    ours == calibre
        || (Cover::new(ours.to_vec()).format() == Some(ImageFormat::Jpeg)
            && Cover::new(calibre.to_vec()).format() == Some(ImageFormat::Jpeg)
            && size(ours).is_some()
            && size(ours) == size(calibre))
}

/// Compare LoreForge's cover of `path` with Calibre's, noting any difference in `found`;
/// whether Calibre found a cover.
fn compare(path: &Path, read: ReadCover, exact: bool, found: &mut Vec<String>) -> bool {
    let ours = read(path)
        .expect("LoreForge reads the cover")
        .map(Cover::into_data);
    let calibre = calibre_cover(path);
    let matches = match (&ours, &calibre) {
        (Some(ours), Some(calibre)) if exact => ours == calibre,
        (Some(ours), Some(calibre)) => same_picture(ours, calibre),
        (None, None) => true,
        _ => false,
    };
    if !matches {
        let describe = |cover: &Option<Vec<u8>>| {
            cover
                .as_ref()
                .map(|data| (data.len(), Cover::new(data.clone()).format()))
        };
        found.push(format!(
            "{}: ours {:?}, calibre {:?}",
            path.display(),
            describe(&ours),
            describe(&calibre)
        ));
    }
    calibre.is_some()
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn crafted_covers_match_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut found = Vec::new();
    let groups: [(&str, Cases, ReadCover); 7] = [
        ("epub", epub_cases(), epub::read_cover),
        ("fb2", fb2_cases(), fb2::read_cover),
        ("docx", docx_cases(), docx::read_cover),
        ("cbz", comic_cases(archive::<&str>), comic::read_cover),
        ("cbr", comic_cases(rar_archive), comic::read_cover),
        ("cb7", comic_cases(seven_zip_archive), comic::read_cover),
        ("txtz", extz_cases(), extz::read_cover),
    ];
    let mut covers = 0;
    for (extension, cases, read) in groups {
        for (name, data) in cases {
            let path = folder.path().join(format!("{name}.{extension}"));
            std::fs::write(&path, data).expect("write the book");
            covers += usize::from(compare(&path, read, true, &mut found));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
    // 12 EPUB, 4 FB2, 2 DOCX, 6 each of CBZ, CBR and CB7, and 5 TXTZ cases have a cover.
    assert_eq!(covers, 41, "covers Calibre found");
}

/// Crafted PDFs: a name and the file. Each draws shapes and text in the standard fonts on a
/// page whose boxes and rotation `pdftoppm` must honour.
fn pdf_cases() -> Cases {
    let content = "0.8 0.1 0.1 rg 20 20 160 120 re f 0 0 0.6 RG 4 w 30 300 m 270 380 l S \
                   BT /F1 28 Tf 30 200 Td (LoreForge) Tj ET BT /F2 18 Tf 30 160 Td (Cover) Tj ET";
    vec![
        ("letter", one_page_pdf("/MediaBox [0 0 612 792]", content)),
        (
            "fraction",
            one_page_pdf("/MediaBox [0 0 300.3 400.7]", content),
        ),
        (
            "exact",
            one_page_pdf("/MediaBox [0 0 100.8 200.2]", content),
        ),
        (
            "cropped",
            one_page_pdf("/MediaBox [0 0 300 400] /CropBox [10 20 290 380]", content),
        ),
        (
            "rotated",
            one_page_pdf("/MediaBox [0 0 300 400] /Rotate 90", content),
        ),
        (
            "upside_down",
            one_page_pdf("/MediaBox [0 0 300 400] /Rotate 180", content),
        ),
        (
            "offset",
            one_page_pdf("/MediaBox [-50 -50 250 350]", content),
        ),
        ("blank", one_page_pdf("/MediaBox [0 0 300 400]", "")),
    ]
}

/// The mean difference, from 0 to 255 per colour channel, between the pictures `ours` and
/// `calibre`, or `None` if either cannot be decoded or their sizes differ.
fn picture_difference(ours: &[u8], calibre: &[u8]) -> Option<f64> {
    let ours = image::load_from_memory(ours).ok()?.to_rgb8();
    let calibre = image::load_from_memory(calibre).ok()?.to_rgb8();
    if ours.dimensions() != calibre.dimensions() {
        return None;
    }
    let total: u64 = ours
        .as_raw()
        .iter()
        .zip(calibre.as_raw())
        .map(|(left, right)| u64::from(left.abs_diff(*right)))
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let mean = total as f64 / ours.as_raw().len() as f64;
    Some(mean)
}

/// Compare LoreForge's cover of the PDF at `path` with Calibre's, noting in `found` a picture
/// of another size or one that differs too much.
fn compare_pdf(path: &Path, found: &mut Vec<String>) {
    let ours = pdf::read_cover(path)
        .expect("LoreForge draws the cover")
        .map(Cover::into_data)
        .expect("the PDF has a page");
    let calibre = calibre_cover(path).expect("Calibre draws the cover");
    let difference = picture_difference(&ours, &calibre);
    if !difference.is_some_and(|difference| difference <= MAX_PDF_DIFFERENCE) {
        found.push(format!("{}: difference {difference:?}", path.display()));
    }
}

/// How much, on average per colour channel, LoreForge's drawing of a PDF page may differ from
/// Calibre's (different renderers smooth edges and set text differently).
const MAX_PDF_DIFFERENCE: f64 = 8.0;

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB (and LOREFORGE_REAL_BOOKS for real PDFs)"]
fn pdf_covers_match_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut found = Vec::new();
    for (name, data) in pdf_cases() {
        let path = folder.path().join(format!("{name}.pdf"));
        std::fs::write(&path, data).expect("write the book");
        compare_pdf(&path, &mut found);
    }
    if let Some(source) = std::env::var_os("LOREFORGE_REAL_BOOKS") {
        for (number, original) in files_below(Path::new(&source), "pdf").iter().enumerate() {
            let copy = folder.path().join(format!("real{number}.pdf"));
            std::fs::copy(original, &copy).expect("copy the book");
            compare_pdf(&copy, &mut found);
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// Crafted EPUBs whose first page Calibre draws: a name and the book.
fn drawn_page_cases() -> Cases {
    let xhtml = |head: &str, body: &str| {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Title</title>{head}</head><body>{body}</body></html>"#
        )
        .into_bytes()
    };
    let one_page = |href: &str, kind: &str, extra: Vec<(&'static str, Vec<u8>)>| {
        epub_book(
            "2.0",
            ["", &item("p", href, kind), r#"<itemref idref="p"/>"#],
            extra,
        )
    };
    let title = xhtml(
        r#"<link rel="stylesheet" type="text/css" href="../styles/title.css"/>"#,
        r#"<h1 class="t">The Time Machine</h1><p class="a">H. G. Wells</p><img src="../images/mark.png" alt=""/><p>A plain paragraph of body text, long enough to wrap across more than one line of the page.</p>"#,
    );
    let style = b"h1.t { color: #a00; text-align: center; margin-top: 3em }
        p.a { text-align: center; font-style: italic }"
        .to_vec();
    let lines = (0..200).fold(String::new(), |mut lines, line| {
        // `write!` to a `String` cannot fail.
        let _ = write!(lines, "<p>Line {line}</p>");
        lines
    });
    vec![
        (
            "styled_title",
            one_page(
                "text/title.xhtml",
                "application/xhtml+xml",
                vec![
                    ("OEBPS/text/title.xhtml", title),
                    ("OEBPS/styles/title.css", style),
                    ("OEBPS/images/mark.png", picture(120, 40, 50, Encoding::Png)),
                ],
            ),
        ),
        (
            "coloured",
            one_page(
                "p.xhtml",
                "application/xhtml+xml",
                vec![(
                    "OEBPS/p.xhtml",
                    xhtml("", r#"<div style="background: #246; height: 300px"></div>"#),
                )],
            ),
        ),
        (
            "empty",
            one_page(
                "p.xhtml",
                "application/xhtml+xml",
                vec![("OEBPS/p.xhtml", xhtml("", ""))],
            ),
        ),
        (
            "tall",
            one_page(
                "p.xhtml",
                "application/xhtml+xml",
                vec![("OEBPS/p.xhtml", xhtml("", &lines))],
            ),
        ),
        (
            "svg_file",
            one_page(
                "c.svg",
                "image/svg+xml",
                vec![(
                    "OEBPS/c.svg",
                    br##"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200"><rect width="300" height="200" fill="#0a0"/></svg>"##.to_vec(),
                )],
            ),
        ),
        (
            "png_file",
            one_page(
                "c.png",
                "image/png",
                vec![("OEBPS/c.png", picture(300, 400, 60, Encoding::Png))],
            ),
        ),
        (
            "large_png_file",
            one_page(
                "c.png",
                "image/png",
                vec![("OEBPS/c.png", picture(1600, 900, 70, Encoding::Png))],
            ),
        ),
    ]
}

/// How much, on average per colour channel, LoreForge's drawing of a book page may differ from
/// Calibre's (another engine, which sets text in other fonts).
const MAX_PAGE_DIFFERENCE: f64 = 3.0;

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn drawn_first_pages_match_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut found = Vec::new();
    for (name, data) in drawn_page_cases() {
        let path = folder.path().join(format!("{name}.epub"));
        std::fs::write(&path, data).expect("write the book");
        let ours = epub::read_cover(&path)
            .expect("LoreForge reads the cover")
            .map(Cover::into_data);
        let calibre = calibre_cover(&path).expect("Calibre draws the first page");
        let Some(ours) = ours else {
            found.push(format!("{name}: no cover drawn"));
            continue;
        };
        let difference = picture_difference(&ours, &calibre);
        if !difference.is_some_and(|difference| difference <= MAX_PAGE_DIFFERENCE) {
            found.push(format!("{name}: difference {difference:?}"));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// Convert `source` with `ebook-convert` to `target`.
fn convert(source: &Path, target: &Path) {
    let output = Command::new(calibre_tool("ebook-convert"))
        .arg(source)
        .arg(target)
        .output()
        .expect("ebook-convert runs");
    assert!(
        output.status.success(),
        "ebook-convert failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "needs Calibre and real books: set LOREFORGE_CALIBREDB and LOREFORGE_REAL_BOOKS"]
fn real_book_covers_match_calibre() {
    let source = PathBuf::from(
        std::env::var_os("LOREFORGE_REAL_BOOKS").expect("LOREFORGE_REAL_BOOKS names a folder"),
    );
    let folder = tempfile::tempdir().expect("temp dir");
    let mut found = Vec::new();
    let formats: [(&str, ReadCover, bool); 6] = [
        ("mobi", mobi::read_cover, false),
        ("azw3", mobi::read_cover, false),
        ("fb2", fb2::read_cover, true),
        ("docx", docx::read_cover, true),
        ("txtz", extz::read_cover, true),
        ("htmlz", extz::read_cover, true),
    ];
    for (number, original) in files_below(&source, "epub").iter().enumerate() {
        let copy = folder.path().join(format!("real{number}.epub"));
        std::fs::copy(original, &copy).expect("copy the book");
        assert!(
            compare(&copy, epub::read_cover, true, &mut found),
            "{} has a cover",
            original.display()
        );
        for (extension, read, exact) in formats {
            let path = folder.path().join(format!("real{number}.{extension}"));
            convert(&copy, &path);
            // Calibre's DOCX output does not always keep a cover-shaped image.
            let has_cover = compare(&path, read, exact, &mut found);
            assert!(
                has_cover || extension == "docx",
                "{} as {extension} has a cover",
                original.display()
            );
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// Run Calibre's `calibredb` with `args` on the library in `library`.
fn calibredb(library: &Path, args: &[&str]) -> String {
    let output = Command::new(calibre_tool("calibredb"))
        .args(args)
        .arg("--library-path")
        .arg(library)
        .output()
        .expect("calibredb runs");
    assert!(
        output.status.success(),
        "calibredb {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A new library in `folder` holding one book, added by Calibre.
fn library_with_one_book(folder: &Path) -> PathBuf {
    std::fs::create_dir_all(folder).expect("library parent folder");
    let book = folder.join("dune.txt");
    std::fs::write(&book, "It was a dark and stormy night.").expect("write book");
    // Calibre refuses library paths of 75 characters or more, so names are short.
    let library = folder.join("lib");
    let book = book.to_str().expect("UTF-8 temp path");
    calibredb(
        &library,
        &["add", "--title", "Dune", "--authors", "Frank Herbert", book],
    );
    library
}

/// Whether the library's only book is flagged as having a cover.
fn has_cover(library: &Path) -> bool {
    rusqlite::Connection::open(library.join(DATABASE_FILE))
        .and_then(|conn| conn.query_row("SELECT has_cover FROM books", [], |row| row.get(0)))
        .expect("read has_cover")
}

/// A generated cover (a JPEG) and a PNG stored as a library book's cover, by Calibre's
/// `calibredb set_metadata --field cover:` and by LoreForge's `set_cover` (after `to_jpeg`),
/// must leave the same flag and the same picture; a JPEG is stored byte for byte.
#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn library_covers_match_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let generated = CoverDesign::new("Dune")
        .authors(&["Frank Herbert"])
        .series("Dune Chronicles", 1.0)
        .render()
        .expect("cover renders");
    let images = [
        ("generated.jpg", generated.into_data(), true),
        ("drawn.png", picture(300, 420, 40, Encoding::Png), false),
    ];
    for (number, (name, image, is_jpeg)) in images.into_iter().enumerate() {
        let case = folder.path().join(number.to_string());
        std::fs::create_dir_all(&case).expect("case folder");
        let image_path = case.join(name);
        std::fs::write(&image_path, &image).expect("write image");
        let by_calibre = library_with_one_book(&case.join("c"));
        let by_loreforge = library_with_one_book(&case.join("l"));

        let field = format!("cover:{}", image_path.display());
        calibredb(&by_calibre, &["set_metadata", "1", "--field", &field]);
        let mut library =
            CalibreLibrary::open(&by_loreforge, OpenMode::ReadWrite).expect("open library");
        let jpeg = Cover::new(image.clone())
            .to_jpeg()
            .expect("converts to JPEG");
        library.set_cover(BookId::new(1), &jpeg).expect("set cover");
        let book = library.book(BookId::new(1)).expect("book loads");
        let stored = library.cover_path(&book).expect("book has a cover");
        drop(library);

        let calibre_file = by_calibre.join("Frank Herbert/Dune (1)").join(COVER_FILE);
        let calibre_bytes = std::fs::read(&calibre_file).expect("Calibre stored a cover");
        let loreforge_bytes = std::fs::read(&stored).expect("LoreForge stored a cover");
        assert_eq!(
            stored,
            by_loreforge.join("Frank Herbert/Dune (1)").join(COVER_FILE)
        );
        assert_eq!(
            (has_cover(&by_calibre), has_cover(&by_loreforge)),
            (true, true)
        );
        assert_eq!(
            ImageFormat::sniff(&loreforge_bytes),
            Some(ImageFormat::Jpeg)
        );
        if is_jpeg {
            assert_eq!(
                loreforge_bytes, calibre_bytes,
                "{name}: a JPEG is stored as it is"
            );
        } else {
            assert!(
                same_picture(&loreforge_bytes, &calibre_bytes),
                "{name}: same picture"
            );
        }
        assert_check_library_clean(&by_loreforge);

        let mut library =
            CalibreLibrary::open(&by_loreforge, OpenMode::ReadWrite).expect("open library");
        library.remove_cover(BookId::new(1)).expect("remove cover");
        drop(library);
        assert!(!has_cover(&by_loreforge));
        assert!(!stored.exists());
        assert_check_library_clean(&by_loreforge);
    }
}

/// Fail if Calibre's `check_library` reports any problem.
fn assert_check_library_clean(library: &Path) {
    let report = calibredb(library, &["check_library", "--csv"]);
    let problems: Vec<&str> = report
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with("Vacuuming"))
        .collect();
    assert!(
        problems.is_empty(),
        "check_library found problems: {problems:?}"
    );
}
