use std::collections::BTreeMap;
use std::io::{Cursor, Write as _};

use ::zip::ZipWriter;
use ::zip::write::SimpleFileOptions;
use loreforge_core::library::model::Rating;

use super::*;
use crate::Series;
use crate::paged::PagedBook as _;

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

/// A CB7 holding `entries` in order, each a name and its data (`None` for a folder).
fn cb7(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    let mut writer =
        sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).expect("start a 7-Zip archive");
    for &(name, data) in entries {
        let entry = match data {
            Some(_) => sevenz_rust2::ArchiveEntry::new_file(name),
            None => sevenz_rust2::ArchiveEntry::new_directory(name),
        };
        writer
            .push_archive_entry(entry, data)
            .expect("add a 7-Zip entry");
    }
    writer
        .finish()
        .expect("finish a 7-Zip archive")
        .into_inner()
}

/// The pages of `files`, `(name, data)`, as a stored RAR 5 archive.
fn cbr(files: &[(&str, &[u8])]) -> Vec<u8> {
    rar_builder::build_rar5(&rar_builder::RarSpec {
        files: files
            .iter()
            .map(|&(name, data)| (name.to_owned(), data.to_vec()))
            .collect(),
        ..rar_builder::RarSpec::default()
    })
}

#[test]
fn cbz_covers_are_the_first_page() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("issue.cbz");
    std::fs::write(&path, cbz(b""))?;
    assert_eq!(
        read_cover(&path)?.map(Cover::into_data),
        Some(b"page one".to_vec())
    );
    Ok(())
}

#[test]
fn cbr_covers_are_the_first_page_in_natural_order() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("issue.cbr");
    std::fs::write(
        &path,
        cbr(&[
            ("__MACOSX/._001.png", b"resource"),
            ("notes.txt", b"text"),
            ("page10.png", b"ten"),
            ("page2.png", b"two"),
        ]),
    )?;
    assert_eq!(
        read_cover(&path)?.map(Cover::into_data),
        Some(b"two".to_vec())
    );

    let rar4 = rar_builder::build_rar4(&rar_builder::RarSpec::default());
    std::fs::write(&path, rar4)?;
    assert_eq!(
        read_cover(&path)?.map(Cover::into_data),
        Some(b"\xff\xd8\xff\xd9".to_vec())
    );

    std::fs::write(&path, cbr(&[("notes.txt", b"text")]))?;
    assert_eq!(read_cover(&path)?, None);
    Ok(())
}

#[test]
fn damaged_cbr_archives_are_reported() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("issue.cbr");
    let mut data = cbr(&[("page.png", b"page")]);
    // Change the page (stored after its name) so its checksum no longer matches.
    let page = data
        .windows(4)
        .rposition(|window| window == b"page")
        .expect("the page is stored as is");
    data[page] = b'P';
    std::fs::write(&path, data)?;
    assert!(matches!(
        read_cover(&path),
        Err(FormatError::Archive { format: "CBR", .. })
    ));
    Ok(())
}

#[test]
fn cb7_covers_are_the_first_image_in_the_archive() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("issue.cb7");
    std::fs::write(
        &path,
        cb7(&[
            ("cover.png", None),
            ("notes.txt", Some(b"text")),
            ("__MACOSX/page10.PNG", Some(b"ten")),
            ("page2.png", Some(b"two")),
        ]),
    )?;
    assert_eq!(
        read_cover(&path)?.map(Cover::into_data),
        Some(b"ten".to_vec())
    );

    std::fs::write(&path, cb7(&[("notes.txt", Some(b"text"))]))?;
    assert_eq!(read_cover(&path)?, None);

    std::fs::write(&path, b"7z\xbc\xaf\x27\x1c and the rest")?;
    assert!(matches!(
        read_cover(&path),
        Err(FormatError::Archive { format: "CB7", .. })
    ));
    Ok(())
}

/// A PNG `width` by `height` pixels of one `colour`.
fn png(width: u32, height: u32, colour: [u8; 3]) -> Vec<u8> {
    let mut data = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(width, height, image::Rgb(colour))
        .write_to(&mut data, image::ImageFormat::Png)
        .expect("encode a PNG");
    data.into_inner()
}

/// The pages of a comic in reading order, each told by its colour's red value, drawn 10 pixels
/// wide, with their heights.
fn read_pages(comic: &mut Comic) -> Result<Vec<(u8, u32)>, FormatError> {
    (0..comic.page_count())
        .map(|index| {
            let page = comic.draw_page(index, 10)?;
            Ok((page.get_pixel(0, 0).0[0], page.height()))
        })
        .collect()
}

#[test]
fn comics_are_read_in_natural_page_order_from_every_archive() -> Result<(), FormatError> {
    let (one, two, ten) = (
        png(20, 40, [1, 0, 0]),
        png(20, 20, [2, 0, 0]),
        png(5, 5, [10, 0, 0]),
    );
    let files: [(&str, &[u8]); 5] = [
        ("page10.png", &ten),
        ("notes.txt", b"text"),
        ("__MACOSX/._page1.png", b"resource"),
        ("Page2.PNG", &two),
        ("page1.png", &one),
    ];
    // Each page is 10 pixels wide, keeping its shape.
    let expected = [(1, 20), (2, 10), (10, 10)];
    let folder = tempfile::tempdir()?;

    let path = folder.path().join("issue.cbz");
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        writer
            .start_file(name, SimpleFileOptions::default())
            .expect("entry");
        writer.write_all(data).expect("data");
    }
    std::fs::write(&path, writer.finish().expect("archive").into_inner())?;
    assert_eq!(read_pages(&mut Comic::open(&path)?)?, expected, "CBZ");

    let path = folder.path().join("issue.cbr");
    std::fs::write(&path, cbr(&files))?;
    assert_eq!(read_pages(&mut Comic::open(&path)?)?, expected, "CBR");

    let path = folder.path().join("issue.cb7");
    let entries: Vec<(&str, Option<&[u8]>)> = files
        .iter()
        .map(|&(name, data)| (name, Some(data)))
        .collect();
    std::fs::write(&path, cb7(&entries))?;
    assert_eq!(read_pages(&mut Comic::open(&path)?)?, expected, "CB7");
    Ok(())
}

#[test]
fn missing_and_undecodable_comic_pages_are_reported() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("issue.cbz");
    // `cbz` holds two pages whose data is not a picture.
    std::fs::write(&path, cbz(b""))?;
    let mut comic = Comic::open(&path)?;

    assert_eq!(comic.page_count(), 2);
    assert!(matches!(comic.draw_page(0, 10), Err(FormatError::Image(_))));
    assert!(matches!(
        comic.draw_page(2, 10),
        Err(FormatError::Invalid {
            format: "comic",
            ..
        })
    ));
    Ok(())
}
