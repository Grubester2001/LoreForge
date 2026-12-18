//! Comic metadata (CBZ and CBR) checked against Calibre's `ebook-meta` (opt-in: set
//! `LOREFORGE_CALIBREDB` to `calibredb`; `ebook-meta` is found next to it).
//!
//! As for the other formats, `ebook-meta --to-opf` reports what Calibre read, and LoreForge
//! must read the same. RAR archives are built here with stored comments, since no RAR tool is
//! assumed to be installed.

use std::collections::BTreeMap;
use std::io::{Cursor, Write as _};
use std::path::Path;

use common::calibre_reads;
use common::rar::{RarSpec, build_rar4, build_rar5};
use loreforge_core::library::model::Rating;
use loreforge_formats::{BookMetadata, Series, comic};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

mod common;

/// A CBZ with one page and `comment`.
fn cbz(comment: &[u8]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("001.jpg", SimpleFileOptions::default())
        .expect("entry");
    writer.write_all(b"\xff\xd8\xff\xd9").expect("data");
    writer
        .set_raw_comment(comment.to_vec().into_boxed_slice())
        .expect("short comment");
    writer.finish().expect("archive").into_inner()
}

/// Probe cases: a name and a `ComicBookInfo` comment.
const COMMENTS: &[(&str, &str)] = &[
    (
        "full",
        r#"{"appID": "x", "ComicBookInfo/1.0": {"title": " Watch  men ", "series": " S ",
            "volume": 3, "issue": "7", "publisher": " P ", "publicationYear": 1986,
            "publicationMonth": 9, "language": "French", "rating": 4.5,
            "tags": ["b", "a", "b", " c ", "d, e"],
            "credits": [{"person": "Moore, Alan", "role": "Writer"},
                        {"person": "Dave Gibbons", "role": "Artist"},
                        {"person": "X", "role": "Colorist"},
                        {"person": "A, B, C", "role": "Creator", "primary": true}],
            "comments": " <p>c</p> "}}"#,
    ),
    (
        "year_only",
        r#"{"ComicBookInfo/1.0": {"publicationYear": 2001, "series": "S"}}"#,
    ),
    (
        "issue_only",
        r#"{"ComicBookInfo/1.0": {"series": "S", "issue": "12.5"}}"#,
    ),
    (
        "volume_null",
        r#"{"ComicBookInfo/1.0": {"series": "S", "volume": null, "issue": 4}}"#,
    ),
    (
        "bad_index",
        r#"{"ComicBookInfo/1.0": {"series": "S", "volume": "abc"}}"#,
    ),
    (
        "blank_series",
        r#"{"ComicBookInfo/1.0": {"series": "  ", "volume": 2, "title": "T"}}"#,
    ),
    (
        "rating_big",
        r#"{"ComicBookInfo/1.0": {"rating": 11, "title": "R"}}"#,
    ),
    (
        "rating_low",
        r#"{"ComicBookInfo/1.0": {"rating": 0.4, "title": "R"}}"#,
    ),
    (
        "rating_str",
        r#"{"ComicBookInfo/1.0": {"rating": "4", "title": "R"}}"#,
    ),
    (
        "title_null",
        r#"{"ComicBookInfo/1.0": {"title": null, "publisher": "P"}}"#,
    ),
    ("lang_code", r#"{"ComicBookInfo/1.0": {"language": "de"}}"#),
    (
        "lang_number",
        r#"{"ComicBookInfo/1.0": {"language": 5, "title": "T"}}"#,
    ),
    (
        "lang_empty",
        r#"{"ComicBookInfo/1.0": {"language": "", "title": "T"}}"#,
    ),
    (
        "month_bad",
        r#"{"ComicBookInfo/1.0": {"publicationYear": 2001, "publicationMonth": 13, "title": "T"}}"#,
    ),
    (
        "year_text",
        r#"{"ComicBookInfo/1.0": {"publicationYear": "2001", "title": "T"}}"#,
    ),
    (
        "second_key",
        r#"{"other": 1, "ComicBookInfoX": {"title": "first"}, "ComicBookInfo/1.0": {"title": "second"}}"#,
    ),
    ("not_object", r#"{"ComicBookInfo/1.0": ["T"]}"#),
    (
        "credits_object",
        r#"{"ComicBookInfo/1.0": {"credits": {}, "title": "T"}}"#,
    ),
    (
        "credits_bad",
        r#"{"ComicBookInfo/1.0": {"credits": ["Writer"], "title": "T"}}"#,
    ),
    (
        "person_number",
        r#"{"ComicBookInfo/1.0": {"credits": [{"person": 5, "role": "Writer"}], "title": "T"}}"#,
    ),
    (
        "tags_text",
        r#"{"ComicBookInfo/1.0": {"tags": "abc", "title": "T"}}"#,
    ),
    (
        "tags_object",
        r#"{"ComicBookInfo/1.0": {"tags": {"x": 1, "y": 2}, "title": "T"}}"#,
    ),
    (
        "tags_number",
        r#"{"ComicBookInfo/1.0": {"tags": 5, "title": "T"}}"#,
    ),
    (
        "tags_mixed",
        r#"{"ComicBookInfo/1.0": {"tags": ["a", 5, null], "title": "T"}}"#,
    ),
    (
        "comments_number",
        r#"{"ComicBookInfo/1.0": {"comments": 5, "title": "T"}}"#,
    ),
    ("not_json", "just a comment"),
    (
        "bom",
        "\u{feff}{\"ComicBookInfo/1.0\": {\"title\": \"BOM\"}}",
    ),
];

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn reading_matches_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut mismatches = Vec::new();
    let mut check = |path: &Path, name: String| {
        let ours = comic::read_metadata(path).expect("LoreForge reads the comic");
        let calibre = calibre_reads(path);
        if ours != calibre {
            mismatches.push(format!(
                "{name}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
        }
    };
    for &(name, comment) in COMMENTS {
        let path = folder.path().join(format!("{name}.cbz"));
        std::fs::write(&path, cbz(comment.as_bytes())).expect("write CBZ");
        check(&path, name.to_owned());
    }
    let comment = COMMENTS[0].1.as_bytes().to_vec();
    let rar_cases = [
        (
            "rar5",
            RarSpec {
                comment: Some(comment.clone()),
                ..RarSpec::default()
            },
            true,
        ),
        (
            "rar4",
            RarSpec {
                comment: Some(comment.clone()),
                ..RarSpec::default()
            },
            false,
        ),
        (
            "rar4_unicode",
            RarSpec {
                comment: Some(comment.clone()),
                unicode: true,
                ..RarSpec::default()
            },
            false,
        ),
        (
            "rar4_old",
            RarSpec {
                comment: Some(comment.clone()),
                old_style: true,
                ..RarSpec::default()
            },
            false,
        ),
        ("rar5_none", RarSpec::default(), true),
    ];
    for (name, spec, rar5) in rar_cases {
        let path = folder.path().join(format!("{name}.cbr"));
        let data = if rar5 {
            build_rar5(&spec)
        } else {
            build_rar4(&spec)
        };
        std::fs::write(&path, data).expect("write CBR");
        check(&path, name.to_owned());
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// Every field set, including some comics cannot hold.
fn full_metadata() -> BookMetadata {
    BookMetadata {
        title: Some("Watchmen #1: <Special> & More \u{e9}".to_owned()),
        title_sort: Some("Watchmen".to_owned()),
        authors: vec!["Alan Moore".to_owned(), "Dave Gibbons".to_owned()],
        author_sort: Some("Moore, Alan & Gibbons, Dave".to_owned()),
        tags: vec!["superheroes".to_owned(), "\u{e9}t\u{e9}".to_owned()],
        series: Some(Series {
            name: "Watchmen".to_owned(),
            index: 1.5,
        }),
        publisher: Some("DC & Co".to_owned()),
        published: Some("1986-09-15T00:00:00Z".parse().expect("timestamp")),
        languages: vec!["fra".to_owned(), "eng".to_owned()],
        identifiers: BTreeMap::from([("isbn".to_owned(), "9780930289232".to_owned())]),
        comments: Some("<p>Who &amp; <b>watches</b>?</p>".to_owned()),
        rating: Rating::from_half_stars(9),
    }
}

/// What a comic keeps of `metadata` (whose date is already the 15th at midnight UTC).
fn kept(metadata: &BookMetadata) -> BookMetadata {
    BookMetadata {
        title_sort: None,
        author_sort: None,
        identifiers: BTreeMap::new(),
        languages: metadata.languages.iter().take(1).cloned().collect(),
        ..metadata.clone()
    }
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn calibre_reads_what_loreforge_writes() {
    let folder = tempfile::tempdir().expect("temp dir");
    let minimal = BookMetadata {
        title: Some("Plain".to_owned()),
        authors: vec!["Nobody".to_owned()],
        ..BookMetadata::default()
    };
    let starts = [
        ("bare", ""),
        (
            "existing",
            r#"{"appID": "Other", "ComicBookInfo/1.0": {"title": "Old", "issue": "7",
            "credits": [{"person": "Old Artist", "role": "Artist"},
                        {"person": "Inker", "role": "Inker"}], "genre": "x"}}"#,
        ),
        ("text", "a plain comment"),
    ];
    for (start, comment) in starts {
        for (label, metadata) in [("full", full_metadata()), ("minimal", minimal.clone())] {
            let path = folder.path().join(format!("{start}-{label}.cbz"));
            std::fs::write(&path, cbz(comment.as_bytes())).expect("write CBZ");

            comic::write_metadata(&path, &metadata).expect("LoreForge writes the CBZ");

            let expected = kept(&metadata);
            assert_eq!(calibre_reads(&path), expected, "{start}, {label}");
            assert_eq!(comic::read_metadata(&path).expect("reads back"), expected);
        }
    }
}
