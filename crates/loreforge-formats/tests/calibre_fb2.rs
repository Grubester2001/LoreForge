//! FB2 metadata checked against Calibre's `ebook-meta` (opt-in: set `LOREFORGE_CALIBREDB` to
//! `calibredb`; `ebook-meta` and `ebook-convert` are found next to it).
//!
//! As for the other formats, `ebook-meta --to-opf` reports what Calibre read, and LoreForge
//! must read the same: from crafted documents, from what LoreForge wrote, and from real EPUBs
//! converted to FB2 by Calibre.

use std::collections::BTreeMap;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{calibre_reads, calibre_tool, files_below};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use loreforge_formats::{BookMetadata, Series, fb2};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

mod common;

/// A `FictionBook` document in `encoding` with `description` and a one-paragraph body.
fn document(description: &str, encoding: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"{encoding}\"?>\n<FictionBook \
         xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\">\n {description}\n \
         <body><section><p>Text</p></section></body>\n</FictionBook>\n"
    )
}

/// `text` in Windows-1251.
fn cp1251(text: &str) -> Vec<u8> {
    encoding_rs::WINDOWS_1251.encode(text).0.into_owned()
}

/// A ZIP archive holding `book` as `name`, after an unrelated entry.
fn zipped(name: &str, book: &[u8]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("readme.txt", SimpleFileOptions::default())
        .expect("entry");
    writer.write_all(b"read me").expect("data");
    writer
        .start_file(name, SimpleFileOptions::default())
        .expect("entry");
    writer.write_all(book).expect("data");
    writer.finish().expect("archive").into_inner()
}

/// Probe cases: a name and a description.
const DESCRIPTIONS: &[(&str, &str)] = &[
    (
        "full",
        r#"<description><title-info><genre>sf</genre><genre> classic , x</genre><author><first-name>Frank</first-name><middle-name>P.</middle-name><last-name>Herbert</last-name></author><author><nickname>Nick</nickname></author><book-title> Dune  Messiah </book-title><annotation><p>One</p>
<p>Two &amp; <emphasis>three</emphasis></p></annotation><lang>ru</lang><sequence name="Dune" number="1 2"/></title-info><document-info><author><nickname>Doc</nickname></author></document-info><publish-info><publisher> Ace </publisher><year> 2001 </year><isbn>978-0-441-01359-3, 0441013597</isbn></publish-info></description>"#,
    ),
    (
        "fallbacks",
        r#"<description><title-info><author><first-name>A</first-name></author><author><first-name></first-name></author><genre></genre></title-info><src-title-info><author><nickname>Src</nickname></author><genre>srcgenre</genre><book-title>SrcTitle</book-title><annotation>Src note</annotation></src-title-info><publish-info><book-title>PubTitle</book-title><sequence name="PubSeq" number="x"/><year>2001.0</year><isbn>123</isbn></publish-info></description>"#,
    ),
    (
        "document_author",
        r"<description><title-info><book-title>D</book-title></title-info><document-info><author><first-name>Doc</first-name><last-name>Maker</last-name></author></document-info></description>",
    ),
    (
        "bad_year",
        r"<description><title-info><book-title>Y</book-title></title-info><publish-info><year>2001-05</year></publish-info></description>",
    ),
    (
        "sequences",
        r#"<description><title-info><book-title>S</book-title><sequence name="Ser"/><sequence name="Second" number="5"/></title-info></description>"#,
    ),
    (
        "entities",
        r"<description><title-info><book-title>A&#160;B &amp; C</book-title><author><nickname>Tom and Jerry</nickname></author><lang>English</lang><annotation>  <p>x</p>  </annotation></title-info></description>",
    ),
    (
        "empty_title",
        r"<description><title-info><book-title>  </book-title><genre>a,b, ,c</genre></title-info></description>",
    ),
    ("no_description", r"<body><p>nothing</p></body>"),
];

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn reading_matches_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut cases: Vec<(String, Vec<u8>)> = DESCRIPTIONS
        .iter()
        .map(|&(name, description)| {
            (
                format!("{name}.fb2"),
                document(description, "utf-8").into_bytes(),
            )
        })
        .collect();
    let russian = "<description><title-info><author><first-name>Лев</first-name><last-name>Толстой</last-name></author><book-title>Война и мир</book-title><lang>ru</lang></title-info></description>";
    cases.push((
        "cp1251.fb2".to_owned(),
        cp1251(&document(russian, "windows-1251")),
    ));
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend(
        document(russian, "utf-16")
            .encode_utf16()
            .flat_map(u16::to_le_bytes),
    );
    cases.push(("utf16.fb2".to_owned(), utf16));
    let full = document(DESCRIPTIONS[0].1, "utf-8");
    cases.push((
        "zipped.fb2.zip".to_owned(),
        zipped("book.fb2", full.as_bytes()),
    ));

    let mut mismatches = Vec::new();
    for (name, bytes) in cases {
        let path = folder.path().join(&name);
        std::fs::write(&path, bytes).expect("write FB2");
        let ours = fb2::read_metadata(&path).expect("LoreForge reads the book");
        let calibre = calibre_reads(&path);
        if ours != calibre {
            mismatches.push(format!(
                "{name}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// Every field set, including some FB2 files cannot hold.
fn full_metadata() -> BookMetadata {
    BookMetadata {
        title: Some("Dune: Part One <Special> & More \u{e9}".to_owned()),
        title_sort: Some("Dune Part One".to_owned()),
        authors: vec!["Frank Herbert".to_owned(), "Plato".to_owned()],
        author_sort: Some("Herbert, Frank & Plato".to_owned()),
        tags: vec!["sf".to_owned(), "\u{e9}t\u{e9}".to_owned()],
        series: Some(Series {
            name: "Dune".to_owned(),
            index: 1.5,
        }),
        publisher: Some("Ace & Co".to_owned()),
        published: Some("1965-08-02T05:00:00Z".parse().expect("timestamp")),
        languages: vec!["fra".to_owned(), "eng".to_owned()],
        identifiers: BTreeMap::from([
            ("goodreads".to_owned(), "123".to_owned()),
            ("isbn".to_owned(), "9780441013593".to_owned()),
        ]),
        comments: Some("<p>Spice &amp; <b>sand</b></p><p>Second</p>".to_owned()),
        rating: None,
    }
}

/// What an FB2 file keeps of `metadata`: the publication year (read back on the 15th of the
/// current month), the first language, the ISBN, and comments as text lines.
fn kept(metadata: &BookMetadata) -> BookMetadata {
    let this_month = TimeZone::system().to_datetime(Timestamp::now()).month();
    BookMetadata {
        title: metadata.title.clone(),
        authors: metadata.authors.clone(),
        tags: metadata.tags.clone(),
        series: metadata.series.clone(),
        publisher: metadata.publisher.clone(),
        published: metadata.published.map(|published| {
            let year = TimeZone::UTC.to_datetime(published).year();
            let date = Date::new(year, this_month, 15).expect("valid date");
            TimeZone::UTC
                .to_timestamp(date.to_datetime(jiff::civil::Time::midnight()))
                .expect("valid timestamp")
        }),
        languages: metadata.languages.iter().take(1).cloned().collect(),
        identifiers: metadata
            .identifiers
            .iter()
            .filter(|(scheme, _)| scheme.as_str() == "isbn")
            .map(|(scheme, value)| (scheme.clone(), value.clone()))
            .collect(),
        comments: metadata
            .comments
            .as_ref()
            .map(|_| "Spice & sand\nSecond".to_owned()),
        ..BookMetadata::default()
    }
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn calibre_reads_what_loreforge_writes() {
    let folder = tempfile::tempdir().expect("temp dir");
    let minimal = BookMetadata {
        title: Some("Plain".to_owned()),
        authors: vec!["Nobody Special".to_owned()],
        ..BookMetadata::default()
    };
    let full = document(DESCRIPTIONS[0].1, "utf-8");
    let russian = cp1251(&document(
        "<description><title-info><book-title>Война</book-title></title-info></description>",
        "windows-1251",
    ));
    let starts: [(&str, Vec<u8>); 4] = [
        ("full.fb2", full.clone().into_bytes()),
        ("cp1251.fb2", russian),
        (
            "bare.fb2",
            document(DESCRIPTIONS[7].1, "utf-8").into_bytes(),
        ),
        ("zipped.fb2.zip", zipped("book.fb2", full.as_bytes())),
    ];
    for (start, bytes) in starts {
        for (label, metadata) in [("full", full_metadata()), ("minimal", minimal.clone())] {
            let path = folder.path().join(format!("{label}-{start}"));
            std::fs::write(&path, &bytes).expect("write FB2");

            fb2::write_metadata(&path, &metadata).expect("LoreForge writes the FB2");

            let expected = kept(&metadata);
            assert_eq!(calibre_reads(&path), expected, "{start}, {label}");
            assert_eq!(fb2::read_metadata(&path).expect("reads back"), expected);
        }
    }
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
fn real_books_read_and_rewrite_like_calibre() {
    let source = PathBuf::from(
        std::env::var_os("LOREFORGE_REAL_BOOKS").expect("LOREFORGE_REAL_BOOKS names a folder"),
    );
    let folder = tempfile::tempdir().expect("temp dir");
    let mut mismatches = Vec::new();
    for (number, original) in files_below(&source, "epub").iter().enumerate() {
        let path = folder.path().join(format!("real{number}.fb2"));
        convert(original, &path);
        let name = original.display().to_string();

        let ours = fb2::read_metadata(&path).expect("LoreForge reads the book");
        let calibre = calibre_reads(&path);
        if ours != calibre {
            mismatches.push(format!(
                "{name}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
            continue;
        }

        let mut changed = ours.clone();
        changed.title = Some(format!("{} (edited)", ours.title.as_deref().unwrap_or("")));
        changed.tags.push("edited".to_owned());
        fb2::write_metadata(&path, &changed).expect("LoreForge rewrites the book");
        let rewritten = calibre_reads(&path);
        // Comments are stored one paragraph per line, so lines lose surrounding white space.
        changed.comments = changed.comments.map(|comments| {
            comments
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        });
        if rewritten != changed {
            mismatches.push(format!(
                "rewritten {name}\n  ours:    {changed:?}\n  calibre: {rewritten:?}"
            ));
        }
        assert_eq!(
            fb2::read_metadata(&path).expect("reads back"),
            rewritten,
            "{name}"
        );
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
