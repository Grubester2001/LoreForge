use std::collections::BTreeMap;
use std::io::{Cursor, Write as _};

use ::zip::ZipWriter;
use ::zip::write::SimpleFileOptions;
use loreforge_core::library::model::Rating;

use super::*;
use crate::Series;

// The RAR builder shared with the Calibre comparison tests.
#[path = "../../tests/common/rar.rs"]
pub(super) mod rar_builder;

/// A CBZ with two pages and `comment`.
fn cbz(comment: &[u8]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [("001.jpg", b"page one"), ("002.jpg", b"page two")] {
        writer
            .start_file(name, SimpleFileOptions::default())
            .expect("entry");
        writer.write_all(data).expect("data");
    }
    writer
        .set_raw_comment(comment.to_vec().into_boxed_slice())
        .expect("short comment");
    writer.finish().expect("archive").into_inner()
}

/// Every field a comic can hold, plus some it cannot.
fn full() -> BookMetadata {
    BookMetadata {
        title: Some("Watchmen #1".to_owned()),
        title_sort: Some("Watchmen".to_owned()),
        authors: vec!["Alan Moore".to_owned(), "Dave Gibbons".to_owned()],
        author_sort: Some("Moore, Alan".to_owned()),
        tags: vec!["superheroes".to_owned(), "\u{e9}t\u{e9}".to_owned()],
        series: Some(Series {
            name: "Watchmen".to_owned(),
            index: 1.5,
        }),
        publisher: Some("DC".to_owned()),
        published: Some("1986-09-02T10:00:00Z".parse().expect("timestamp")),
        languages: vec!["fra".to_owned(), "eng".to_owned()],
        identifiers: BTreeMap::from([("isbn".to_owned(), "9780930289232".to_owned())]),
        comments: Some("<p>Who watches?</p>".to_owned()),
        rating: Rating::from_half_stars(9),
    }
}

/// What a comic keeps of `metadata`: no sorts or identifiers, one language, and the
/// publication date as the 15th of its month.
fn kept(metadata: &BookMetadata) -> BookMetadata {
    BookMetadata {
        title_sort: None,
        author_sort: None,
        identifiers: BTreeMap::new(),
        languages: metadata.languages.iter().take(1).cloned().collect(),
        published: metadata.published.map(|published| {
            let utc = jiff::tz::TimeZone::UTC;
            let date = utc.to_datetime(published).date();
            let fifteenth = jiff::civil::date(date.year(), date.month(), 15);
            utc.to_timestamp(fifteenth.to_datetime(jiff::civil::Time::midnight()))
                .expect("valid date")
        }),
        ..metadata.clone()
    }
}

/// The pages of the CBZ at `path`.
fn pages(path: &Path) -> Result<Vec<Vec<u8>>, FormatError> {
    let mut archive = ::zip::ZipArchive::new(File::open(path)?)?;
    (0..archive.len())
        .map(|index| {
            let mut data = Vec::new();
            archive.by_index(index)?.read_to_end(&mut data)?;
            Ok(data)
        })
        .collect()
}

#[test]
fn cbz_metadata_is_written_and_read_back() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("issue.cbz");
    std::fs::write(&path, cbz(b""))?;
    assert_eq!(read_metadata(&path)?, BookMetadata::default());
    let before = pages(&path)?;
    let length = std::fs::metadata(&path)?.len();

    for metadata in [full(), BookMetadata::default(), full()] {
        write_metadata(&path, &metadata)?;

        assert_eq!(read_metadata(&path)?, kept(&metadata));
        assert_eq!(pages(&path)?, before);
    }
    write_metadata(&path, &BookMetadata::default())?;
    let cleared = std::fs::metadata(&path)?.len();
    assert!(cleared > length, "the document's bookkeeping stays");
    Ok(())
}

#[test]
fn cbr_metadata_is_read_but_not_written() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("issue.cbr");
    let spec = rar_builder::RarSpec {
        comment: Some(br#"{"ComicBookInfo/1.0": {"title": "From RAR"}}"#.to_vec()),
        ..rar_builder::RarSpec::default()
    };
    for data in [
        rar_builder::build_rar5(&spec),
        rar_builder::build_rar4(&spec),
    ] {
        std::fs::write(&path, &data)?;

        assert_eq!(read_metadata(&path)?.title.as_deref(), Some("From RAR"));
        assert!(matches!(
            write_metadata(&path, &full()),
            Err(FormatError::Unsupported { .. })
        ));
        assert_eq!(std::fs::read(&path)?, data);
    }
    Ok(())
}

#[test]
fn other_files_are_told_apart() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("issue.cb7");
    std::fs::write(&path, b"7z\xbc\xaf\x27\x1c and the rest")?;
    assert_eq!(read_metadata(&path)?, BookMetadata::default());
    assert!(matches!(
        write_metadata(&path, &full()),
        Err(FormatError::Unsupported { .. })
    ));

    std::fs::write(&path, b"plain text")?;
    assert!(matches!(
        read_metadata(&path),
        Err(FormatError::Invalid { .. })
    ));
    Ok(())
}

#[test]
fn cbz_covers_are_the_first_page_and_cbr_covers_are_refused() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("issue.cbz");
    std::fs::write(&path, cbz(b""))?;
    assert_eq!(
        read_cover(&path)?.map(Cover::into_data),
        Some(b"page one".to_vec())
    );

    let rar = folder.path().join("issue.cbr");
    std::fs::write(
        &rar,
        rar_builder::build_rar5(&rar_builder::RarSpec::default()),
    )?;
    assert!(matches!(
        read_cover(&rar),
        Err(FormatError::Unsupported { .. })
    ));
    Ok(())
}
