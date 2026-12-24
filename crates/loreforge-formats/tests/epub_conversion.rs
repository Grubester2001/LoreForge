//! EPUBs read into a `Publication` and written back: a crafted EPUB 3 with the features
//! conversion must carry (folders, links needing percent-encoding, a non-linear page, a guide,
//! a cover, an obfuscated font, a navigation document and a missing manifest item).

use std::io::{Cursor, Read, Write};

use loreforge_formats::FormatError;
use loreforge_formats::ReadContext;
use loreforge_formats::convert::{GuideReference, Publication, SpineItem, TocLink};
use loreforge_formats::epub::{read_publication_from, write_publication_to};
use sha1::{Digest, Sha1};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// The crafted book's unique identifier.
const UID: &str = "urn:uuid:0a1b2c3d-4e5f-4061-8293-a4b5c6d7e8f9";

const CONTAINER: &str = r#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;

const PACKAGE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:identifier id="uid">urn:uuid:0a1b2c3d-4e5f-4061-8293-a4b5c6d7e8f9</dc:identifier>
<dc:identifier id="isbn">urn:isbn:9780441013593</dc:identifier>
<dc:title>Dune &amp; Sand</dc:title>
<dc:creator>Frank Herbert</dc:creator>
<dc:language>en</dc:language>
<meta property="dcterms:modified">2020-01-01T00:00:00Z</meta>
</metadata>
<manifest>
<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
<item id="c1" href="Text/chapter%201.xhtml" media-type="application/xhtml+xml"/>
<item id="notes" href="Text/notes.xhtml" media-type="APPLICATION/XHTML+XML"/>
<item id="css" href="Styles/s.css"/>
<item id="cover" href="Images/cover.jpg" media-type="image/jpeg" properties="cover-image"/>
<item id="font" href="Fonts/f.ttf" media-type="font/ttf"/>
<item id="gone" href="Text/missing.xhtml" media-type="application/xhtml+xml"/>
<item id="again" href="Text/notes.xhtml" media-type="application/xhtml+xml"/>
</manifest>
<spine toc="ncx">
<itemref idref="c1"/>
<itemref idref="notes" linear="no"/>
<itemref idref="gone"/>
</spine>
<guide>
<reference type="text" title="Start" href="Text/chapter%201.xhtml#start"/>
<reference type="toc" title="Gone" href="Text/missing.xhtml"/>
</guide>
</package>"#;

const NAV: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Contents</title></head><body>
<nav epub:type="toc"><ol>
<li><a href="Text/chapter%201.xhtml">Chapter   One</a><ol><li><a href="Text/chapter%201.xhtml#s2">Part two</a></li></ol></li>
<li><a href="Text/notes.xhtml">Notes</a></li>
</ol></nav></body></html>"#;

const NCX: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><navMap>
<navPoint id="p1"><navLabel><text>From the NCX</text></navLabel><content src="Text/notes.xhtml"/></navPoint>
</navMap></ncx>"#;

const CHAPTER: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>One</title><link rel="stylesheet" href="../Styles/s.css"/></head>
<body><h1 id="start">One</h1><p>Text.</p><h2 id="s2">Two</h2><p><a href="notes.xhtml">Note</a></p></body></html>"#;

const NOTES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Notes</title></head><body><p>A note.</p></body></html>"#;

const ENCRYPTION: &str = r#"<?xml version="1.0"?>
<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#">
<enc:EncryptedData><enc:EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/>
<enc:CipherData><enc:CipherReference URI="OEBPS/Fonts/f.ttf"/></enc:CipherData></enc:EncryptedData>
</encryption>"#;

/// The font's real contents.
fn font() -> Vec<u8> {
    (0..3000_u32)
        .map(|n| u8::try_from(n % 251).expect("below 251"))
        .collect()
}

/// The font obfuscated with the IDPF algorithm for the book's identifier.
fn obfuscated_font() -> Vec<u8> {
    let key = Sha1::digest(UID.as_bytes());
    let mut data = font();
    for (byte, key_byte) in data.iter_mut().take(1040).zip(key.iter().cycle()) {
        *byte ^= key_byte;
    }
    data
}

/// A ZIP archive of `entries`, `mimetype` stored and the rest deflated.
fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in entries {
        let method = if *name == "mimetype" {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        writer
            .start_file(
                *name,
                SimpleFileOptions::default().compression_method(method),
            )
            .expect("start entry");
        writer.write_all(content).expect("write entry");
    }
    writer.finish().expect("finish archive").into_inner()
}

/// The crafted EPUB 3, with `encryption` as its `META-INF/encryption.xml`.
fn crafted_epub(encryption: &str) -> Vec<u8> {
    let font = obfuscated_font();
    zip_of(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("META-INF/encryption.xml", encryption.as_bytes()),
        ("OEBPS/content.opf", PACKAGE.as_bytes()),
        ("OEBPS/nav.xhtml", NAV.as_bytes()),
        ("OEBPS/toc.ncx", NCX.as_bytes()),
        ("OEBPS/Text/chapter 1.xhtml", CHAPTER.as_bytes()),
        ("OEBPS/Text/notes.xhtml", NOTES.as_bytes()),
        ("OEBPS/Styles/s.css", b"p { margin: 0 }"),
        (
            "OEBPS/Images/cover.jpg",
            b"\xFF\xD8\xFF\xE0 not a real JPEG",
        ),
        ("OEBPS/Fonts/f.ttf", &font),
    ])
}

fn read(bytes: &[u8]) -> Result<Publication, FormatError> {
    read_publication_from(bytes, &ReadContext::now())
}

fn write(publication: &Publication) -> Result<Vec<u8>, FormatError> {
    let mut target = Cursor::new(Vec::new());
    write_publication_to(publication, &mut target)?;
    Ok(target.into_inner())
}

#[test]
fn an_epub_is_read_into_a_publication() -> Result<(), FormatError> {
    let publication = read(&crafted_epub(ENCRYPTION))?;

    let resources: Vec<(&str, &str)> = publication
        .resources
        .iter()
        .map(|resource| (resource.path.as_str(), resource.media_type.as_str()))
        .collect();
    // The NCX and the missing page are left out; the repeated page is kept once; a missing
    // media type is guessed and one in capitals is lowered.
    assert_eq!(
        resources,
        [
            ("OEBPS/nav.xhtml", "application/xhtml+xml"),
            ("OEBPS/Text/chapter 1.xhtml", "application/xhtml+xml"),
            ("OEBPS/Text/notes.xhtml", "application/xhtml+xml"),
            ("OEBPS/Styles/s.css", "text/css"),
            ("OEBPS/Images/cover.jpg", "image/jpeg"),
            ("OEBPS/Fonts/f.ttf", "font/ttf"),
        ]
    );
    assert_eq!(
        publication
            .resource("OEBPS/Fonts/f.ttf")
            .map(|font| &font.data),
        Some(&font()),
        "the obfuscated font is restored"
    );
    assert_eq!(
        publication.spine,
        [
            SpineItem {
                path: "OEBPS/Text/chapter 1.xhtml".to_owned(),
                linear: true,
            },
            SpineItem {
                path: "OEBPS/Text/notes.xhtml".to_owned(),
                linear: false,
            },
        ]
    );
    // The navigation document wins over the NCX.
    assert_eq!(
        publication.toc,
        [
            toc_link("Chapter One", 0, "OEBPS/Text/chapter 1.xhtml", None),
            toc_link("Part two", 1, "OEBPS/Text/chapter 1.xhtml", Some("s2")),
            toc_link("Notes", 0, "OEBPS/Text/notes.xhtml", None),
        ]
    );
    assert_eq!(
        publication.guide,
        [GuideReference {
            kind: "text".to_owned(),
            title: "Start".to_owned(),
            path: "OEBPS/Text/chapter 1.xhtml".to_owned(),
            fragment: Some("start".to_owned()),
        }]
    );
    assert_eq!(publication.cover.as_deref(), Some("OEBPS/Images/cover.jpg"));
    assert_eq!(publication.unique_identifier.as_deref(), Some(UID));
    assert_eq!(publication.metadata.title.as_deref(), Some("Dune & Sand"));
    assert_eq!(publication.metadata.authors, ["Frank Herbert"]);
    Ok(())
}

fn toc_link(title: &str, depth: usize, path: &str, fragment: Option<&str>) -> TocLink {
    TocLink {
        title: title.to_owned(),
        depth,
        path: path.to_owned(),
        fragment: fragment.map(str::to_owned),
    }
}

#[test]
fn a_written_publication_reads_back_the_same() -> Result<(), FormatError> {
    let publication = read(&crafted_epub(ENCRYPTION))?;

    let written = write(&publication)?;
    let again = read(&written)?;

    assert_eq!(again, publication);
    Ok(())
}

#[test]
fn written_epubs_start_with_an_uncompressed_mimetype_and_keep_no_encryption()
-> Result<(), FormatError> {
    let written = write(&read(&crafted_epub(ENCRYPTION))?)?;

    let mut archive = ZipArchive::new(Cursor::new(&written))?;
    let mut mimetype = String::new();
    {
        let mut first = archive.by_index(0)?;
        assert_eq!(first.name()?, "mimetype");
        assert_eq!(first.compression(), CompressionMethod::Stored);
        first.read_to_string(&mut mimetype)?;
    }
    assert_eq!(mimetype, "application/epub+zip");
    // `mimetype` must start at byte 38 of the file, right after its local header, for readers
    // that recognize EPUBs by their first bytes.
    assert_eq!(&written[30..38], b"mimetype");
    assert!(archive.by_name("META-INF/encryption.xml").is_err());
    assert!(archive.by_name("content.opf").is_ok());
    assert!(archive.by_name("toc.ncx").is_ok());
    // Already compressed pictures are stored, text is deflated.
    assert_eq!(
        archive.by_name("OEBPS/Images/cover.jpg")?.compression(),
        CompressionMethod::Stored
    );
    assert_eq!(
        archive.by_name("OEBPS/Text/chapter 1.xhtml")?.compression(),
        CompressionMethod::Deflated
    );
    Ok(())
}

#[test]
fn the_written_package_links_its_parts() -> Result<(), FormatError> {
    let written = write(&read(&crafted_epub(ENCRYPTION))?)?;

    let mut archive = ZipArchive::new(Cursor::new(&written))?;
    let mut package = String::new();
    archive
        .by_name("content.opf")?
        .read_to_string(&mut package)?;

    assert!(package.contains(r#"<dc:identifier id="uuid_id" opf:scheme="uuid">"#));
    assert!(package.contains(r#"href="OEBPS/Text/chapter%201.xhtml""#));
    assert!(package.contains(r#"<itemref idref="id3" linear="no"/>"#));
    assert!(package.contains(r#"<meta name="cover" content="id5"/>"#));
    assert!(package.contains(
        r#"<reference type="text" title="Start" href="OEBPS/Text/chapter%201.xhtml#start"/>"#
    ));
    Ok(())
}

#[test]
fn a_book_without_an_identifier_gets_the_same_one_each_time() -> Result<(), FormatError> {
    let mut publication = read(&crafted_epub(ENCRYPTION))?;
    publication.unique_identifier = None;

    let first = read(&write(&publication)?)?;
    let second = read(&write(&publication)?)?;

    assert!(first.unique_identifier.is_some());
    assert_eq!(first.unique_identifier, second.unique_identifier);
    Ok(())
}

#[test]
fn an_identifier_that_is_not_a_uuid_is_replaced_by_one() -> Result<(), FormatError> {
    let mut publication = read(&crafted_epub(ENCRYPTION))?;
    publication.unique_identifier = Some("9781401962135".to_owned());

    let again = read(&write(&publication)?)?;

    let uid = again.unique_identifier.expect("an identifier");
    assert_eq!(uid.len(), 36, "{uid} is a UUID");
    // Calibre would read a bare ISBN in an EPUB 2 identifier as the book's ISBN.
    assert_eq!(again.metadata, publication.metadata);
    Ok(())
}

#[test]
fn books_protected_by_drm_are_refused() {
    let drm = ENCRYPTION.replace(
        "http://www.idpf.org/2008/embedding",
        "http://www.w3.org/2001/04/xmlenc#aes128-cbc",
    );

    let result = read(&crafted_epub(&drm));

    assert!(matches!(result, Err(FormatError::Encrypted { .. })));
}

#[test]
fn resources_named_like_the_container_are_refused() -> Result<(), FormatError> {
    let mut publication = read(&crafted_epub(ENCRYPTION))?;
    publication.resources[0].path = "META-INF/x.xhtml".to_owned();

    let result = write(&publication);

    assert!(matches!(result, Err(FormatError::Invalid { .. })));
    Ok(())
}

#[cfg(feature = "render")]
#[test]
fn the_reader_opens_a_written_book() -> Result<(), FormatError> {
    let written = write(&read(&crafted_epub(ENCRYPTION))?)?;

    let mut book = loreforge_formats::epub::Book::from_reader(Cursor::new(written))?;

    assert_eq!(
        book.spine(),
        ["OEBPS/Text/chapter 1.xhtml", "OEBPS/Text/notes.xhtml"]
    );
    let titles: Vec<String> = book
        .table_of_contents()
        .into_iter()
        .map(|entry| entry.title)
        .collect();
    assert_eq!(titles, ["Chapter One", "Part two", "Notes"]);
    Ok(())
}
