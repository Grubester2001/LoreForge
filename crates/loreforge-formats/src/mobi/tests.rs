use std::collections::BTreeMap;

use jiff::tz::TimeZone;

use super::book::{Database, Header, read_u32};
use super::*;
use crate::Series;

// The builder shared with the Calibre comparison tests.
#[path = "../../tests/common/mobi.rs"]
pub(super) mod builder;

use builder::{MobiSpec, build_mobi};

fn context() -> ReadContext {
    ReadContext::at(
        "2026-12-18T12:00:00Z".parse().expect("timestamp"),
        TimeZone::fixed(jiff::tz::offset(-5)),
    )
}

fn exth(records: &[(u32, &str)]) -> Vec<(u32, Vec<u8>)> {
    records
        .iter()
        .map(|&(kind, content)| (kind, content.as_bytes().to_vec()))
        .collect()
}

fn read_spec(spec: &MobiSpec) -> Result<BookMetadata, FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("book.mobi");
    std::fs::write(&path, build_mobi(spec))?;
    read_metadata_with(&path, &context())
}

#[test]
fn exth_records_read_like_calibre() -> Result<(), FormatError> {
    let spec = MobiSpec {
        exth: Some(exth(&[
            (100, "Herbert, Frank"),
            (100, " Brian Herbert "),
            (101, "Ace"),
            (101, "Unknown"),
            (103, " <p>Spice</p> "),
            (104, "978-0-441-01359-3"),
            (105, "sf; classic;  ; sf"),
            (105, "classic;new"),
            (106, "1965-08-01"),
            (113, "B00ASIN"),
            (503, "Dune &amp; More\u{1}"),
            (524, "fr-CA"),
        ])),
        ..MobiSpec::default()
    };

    let metadata = read_spec(&spec)?;

    assert_eq!(
        metadata,
        BookMetadata {
            title: Some("Dune & More".to_owned()),
            authors: vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()],
            author_sort: Some("Herbert, Frank".to_owned()),
            tags: vec!["sf".to_owned(), "classic".to_owned(), "new".to_owned()],
            publisher: None,
            published: Some("1965-08-01T05:00:00Z".parse().expect("timestamp")),
            languages: vec!["fra".to_owned()],
            identifiers: BTreeMap::from([
                ("isbn".to_owned(), "9780441013593".to_owned()),
                ("mobi-asin".to_owned(), "B00ASIN".to_owned()),
            ]),
            comments: Some("<p>Spice</p>".to_owned()),
            ..BookMetadata::default()
        }
    );
    Ok(())
}

#[test]
fn header_title_and_locale_fill_in() -> Result<(), FormatError> {
    let spec = MobiSpec {
        title: b"Caf\xe9".to_vec(),
        code_page: 1252,
        locale: 0x0407,
        exth: Some(exth(&[(112, "urn:ISBN:0441013597")])),
        ..MobiSpec::default()
    };

    let metadata = read_spec(&spec)?;

    assert_eq!(metadata.title.as_deref(), Some("Caf\u{e9}"));
    assert_eq!(metadata.languages, ["deu"]);
    assert_eq!(metadata.identifiers["isbn"], "0441013597");
    Ok(())
}

#[test]
fn books_without_exth_have_only_a_title() -> Result<(), FormatError> {
    let spec = MobiSpec {
        exth: None,
        ..MobiSpec::default()
    };

    let metadata = read_spec(&spec)?;

    assert_eq!(
        metadata,
        BookMetadata {
            title: Some("Test Book".to_owned()),
            ..BookMetadata::default()
        }
    );
    Ok(())
}

/// Every field a MOBI file can hold, plus some it cannot.
fn full() -> BookMetadata {
    BookMetadata {
        title: Some("Dune \u{e9}t\u{e9} \u{2014} One".to_owned()),
        title_sort: Some("Dune".to_owned()),
        authors: vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()],
        author_sort: Some("Herbert, Frank".to_owned()),
        tags: vec!["sf".to_owned(), "classic".to_owned()],
        series: Some(Series {
            name: "Dune".to_owned(),
            index: 1.0,
        }),
        publisher: Some("Ace".to_owned()),
        published: Some("1965-08-02T05:00:00Z".parse().expect("timestamp")),
        languages: vec!["eng".to_owned(), "fra".to_owned()],
        identifiers: BTreeMap::from([
            ("goodreads".to_owned(), "1".to_owned()),
            ("isbn".to_owned(), "9780441013593".to_owned()),
            ("mobi-asin".to_owned(), "B00ASIN".to_owned()),
        ]),
        comments: Some("<p>Spice</p>".to_owned()),
        rating: None,
    }
}

/// What a MOBI file keeps of `metadata`.
fn kept(metadata: &BookMetadata) -> BookMetadata {
    BookMetadata {
        title: metadata.title.clone(),
        authors: metadata.authors.clone(),
        tags: metadata.tags.clone(),
        publisher: metadata.publisher.clone(),
        published: metadata.published,
        languages: metadata.languages.iter().take(1).cloned().collect(),
        identifiers: metadata
            .identifiers
            .iter()
            .filter(|(scheme, _)| matches!(scheme.as_str(), "isbn" | "mobi-asin"))
            .map(|(scheme, value)| (scheme.clone(), value.clone()))
            .collect(),
        comments: metadata.comments.clone(),
        ..BookMetadata::default()
    }
}

/// Every record of the file at `path` except the header records.
fn other_records(path: &Path) -> Result<Vec<Vec<u8>>, FormatError> {
    let mut database = Database::open(path)?;
    let record0 = database.record(0)?;
    let kf8 = Header::parse(&record0).kf8_header();
    (1..database.offsets.len())
        .filter(|&index| Some(index) != kf8)
        .map(|index| database.record(index))
        .collect()
}

#[test]
fn written_metadata_reads_back_and_other_records_survive() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let minimal = BookMetadata {
        title: Some("Plain".to_owned()),
        ..BookMetadata::default()
    };
    for (kf8, header_length) in [(false, 0xe8), (true, 0x108), (false, 0xe4)] {
        for metadata in [full(), minimal.clone()] {
            let path = folder.path().join("book.azw3");
            let spec = MobiSpec {
                kf8,
                header_length,
                text_records: 3,
                exth: Some(exth(&[
                    (100, "Old Author"),
                    (201, "\0\0\0\0"),
                    (112, "urn:isbn:0441013597"),
                ])),
                ..MobiSpec::default()
            };
            std::fs::write(&path, build_mobi(&spec))?;
            let before = other_records(&path)?;

            write_metadata(&path, &metadata)?;

            assert_eq!(read_metadata_with(&path, &context())?, kept(&metadata));
            assert_eq!(other_records(&path)?, before);
            let mut database = Database::open(&path)?;
            let record0 = database.record(0)?;
            let header = Header::parse(&record0);
            let cover = header
                .exth
                .iter()
                .flatten()
                .find(|record| record.kind == 201);
            assert!(cover.is_some(), "unmanaged records are kept");
            assert_eq!(header.mobi_length, 0xe8.max(header_length as usize));
            if kf8 {
                let index = header.kf8_header().expect("boundary kept");
                let kf8_record = database.record(index)?;
                let kf8_header = Header::parse(&kf8_record);
                assert_eq!(read_u32(&kf8_record, 36), Some(8));
                assert_eq!(read::read(&kf8_header, &context()), kept(&metadata));
            }
            assert!(!folder.path().join("book.azw3.loreforge-tmp").exists());
        }
    }
    Ok(())
}

#[test]
fn windows_1252_books_get_windows_1252_text() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("book.mobi");
    let spec = MobiSpec {
        code_page: 1252,
        ..MobiSpec::default()
    };
    std::fs::write(&path, build_mobi(&spec))?;
    let metadata = BookMetadata {
        title: Some("Caf\u{e9} \u{3042}".to_owned()),
        ..BookMetadata::default()
    };

    write_metadata(&path, &metadata)?;

    let read = read_metadata(&path)?;
    assert_eq!(read.title.as_deref(), Some("Caf\u{e9} ?"));
    Ok(())
}

#[test]
fn locked_and_unsuitable_files_are_refused() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("book.mobi");
    let mut data = build_mobi(&MobiSpec::default());
    let record0 = usize::try_from(read_u32(&data, 78).expect("record list")).expect("small");
    // Encryption type 2 in the PalmDOC header.
    data[record0 + 13] = 2;
    std::fs::write(&path, &data)?;
    assert!(read_metadata(&path).is_ok());
    assert!(matches!(
        write_metadata(&path, &full()),
        Err(FormatError::Encrypted { .. })
    ));
    assert_eq!(std::fs::read(&path)?, data, "the file is untouched");

    data[60..68].copy_from_slice(b"TEXtREAd");
    std::fs::write(&path, &data)?;
    assert!(matches!(
        write_metadata(&path, &full()),
        Err(FormatError::Invalid { .. })
    ));

    std::fs::write(&path, b"not a book at all, just some bytes of text")?;
    assert!(matches!(
        read_metadata(&path),
        Err(FormatError::Invalid { .. })
    ));
    Ok(())
}

/// The cover of a book built from `spec`.
fn cover_of(spec: &MobiSpec) -> Result<Option<Vec<u8>>, FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("book.mobi");
    std::fs::write(&path, build_mobi(spec))?;
    Ok(read_cover(&path)?.map(crate::cover::Cover::into_data))
}

/// A small JPEG, which Calibre keeps as it is.
fn jpeg(shade: u8) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(8, 8, image::Rgb([shade, 0, 0]));
    let mut out = Vec::new();
    image
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new(&mut out))
        .expect("encodes");
    out
}

#[test]
fn covers_follow_the_exth_offset_else_the_first_image() -> Result<(), FormatError> {
    let images = vec![jpeg(10), jpeg(200)];
    let with_offset = MobiSpec {
        exth: Some(vec![(201, 1_u32.to_be_bytes().to_vec())]),
        images: images.clone(),
        ..MobiSpec::default()
    };
    assert_eq!(cover_of(&with_offset)?, Some(images[1].clone()));
    let no_offset = MobiSpec {
        exth: Some(vec![(201, u32::MAX.to_be_bytes().to_vec())]),
        images: images.clone(),
        ..MobiSpec::default()
    };
    assert_eq!(cover_of(&no_offset)?, Some(images[0].clone()));
    Ok(())
}

#[test]
fn other_records_and_missing_images_give_no_cover() -> Result<(), FormatError> {
    let not_an_image = MobiSpec {
        images: vec![b"plain data".to_vec()],
        ..MobiSpec::default()
    };
    assert_eq!(cover_of(&not_an_image)?, None);
    assert_eq!(cover_of(&MobiSpec::default())?, None);
    let past_the_end = MobiSpec {
        exth: Some(vec![(201, 5_u32.to_be_bytes().to_vec())]),
        images: vec![jpeg(1)],
        ..MobiSpec::default()
    };
    assert_eq!(cover_of(&past_the_end)?, None);
    Ok(())
}

#[test]
fn png_covers_become_jpeg() -> Result<(), FormatError> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 6))
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("encodes");
    let spec = MobiSpec {
        images: vec![png.into_inner()],
        ..MobiSpec::default()
    };
    let cover = cover_of(&spec)?.expect("a cover");
    assert_eq!(
        crate::cover::ImageFormat::sniff(&cover),
        Some(crate::cover::ImageFormat::Jpeg)
    );
    Ok(())
}
