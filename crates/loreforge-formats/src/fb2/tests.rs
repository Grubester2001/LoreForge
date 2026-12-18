//! Tests of FB2 reading and writing. The expected values are what Calibre's `ebook-meta` reads
//! from the same documents.

use std::io::Write as _;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use super::*;
use crate::Series;

/// Read dates as if today were 18 December 2026.
fn context() -> ReadContext {
    let now: Timestamp = "2026-12-18T12:00:00Z".parse().expect("valid timestamp");
    ReadContext::at(now, TimeZone::UTC)
}

/// A `FictionBook` document with `description` and a one-paragraph body.
fn fb2(description: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<FictionBook \
         xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\">\n {description}\n \
         <body><section><p>Text</p></section></body>\n</FictionBook>\n"
    )
}

/// `text` with `metadata` written into it.
fn rewrite(text: &str, metadata: &BookMetadata) -> Result<String, FormatError> {
    let mut out = Vec::new();
    write::edit(text, metadata)?.write_to(text, &mut out)?;
    Ok(String::from_utf8(out).expect("UTF-8 output"))
}

/// The metadata of the document `bytes`.
fn read_bytes(bytes: &[u8]) -> Result<BookMetadata, FormatError> {
    let document = tree::parse(&decode(bytes))?;
    Ok(read::read(&document, &context()))
}

const FULL: &str = r#"<description><title-info><genre>sf</genre><genre> classic , x</genre><author><first-name>Frank</first-name><middle-name>P.</middle-name><last-name>Herbert</last-name></author><author><nickname>Nick</nickname></author><book-title> Dune  Messiah </book-title><annotation><p>One</p>
<p>Two &amp; <emphasis>three</emphasis></p></annotation><lang>ru</lang><sequence name="Dune" number="1 2"/></title-info><document-info><author><nickname>Doc</nickname></author></document-info><publish-info><publisher> Ace </publisher><year> 2001 </year><isbn>978-0-441-01359-3, 0441013597</isbn></publish-info></description>"#;

fn full_expected() -> BookMetadata {
    BookMetadata {
        title: Some("Dune Messiah".to_owned()),
        authors: vec!["Frank P. Herbert".to_owned(), "Nick".to_owned()],
        tags: vec!["sf".to_owned(), "classic".to_owned(), "x".to_owned()],
        series: Some(Series {
            name: "Dune".to_owned(),
            index: 1.2,
        }),
        publisher: Some("Ace".to_owned()),
        published: Some("2001-12-15T00:00:00Z".parse().expect("valid timestamp")),
        languages: vec!["rus".to_owned()],
        identifiers: [("isbn".to_owned(), "978-0-441-01359-3".to_owned())].into(),
        comments: Some("One\nTwo & three".to_owned()),
        ..BookMetadata::default()
    }
}

#[test]
fn every_field_reads_like_calibre() -> Result<(), FormatError> {
    assert_eq!(read_bytes(fb2(FULL).as_bytes())?, full_expected());
    Ok(())
}

#[test]
fn fallback_sections_read_like_calibre() -> Result<(), FormatError> {
    let description = r#"<description><title-info><author><first-name>A</first-name></author><author><first-name></first-name></author><genre></genre></title-info><src-title-info><author><nickname>Src</nickname></author><genre>srcgenre</genre><book-title>SrcTitle</book-title><annotation>Src note</annotation></src-title-info><publish-info><book-title>PubTitle</book-title><sequence name="PubSeq" number="x"/><year>2001.0</year><isbn>123</isbn></publish-info></description>"#;

    let metadata = read_bytes(fb2(description).as_bytes())?;

    assert_eq!(metadata.title.as_deref(), Some("SrcTitle"));
    assert_eq!(metadata.authors, ["A", "Src"]);
    assert_eq!(metadata.tags, ["srcgenre"]);
    assert_eq!(metadata.comments.as_deref(), Some("Src note"));
    assert_eq!(
        metadata.series,
        Some(Series {
            name: "PubSeq".to_owned(),
            index: 1.0
        })
    );
    assert_eq!(
        metadata.published,
        Some("2001-12-15T00:00:00Z".parse().expect("valid timestamp"))
    );
    assert!(metadata.identifiers.is_empty());
    Ok(())
}

#[test]
fn odd_values_are_dropped_like_calibre() -> Result<(), FormatError> {
    let bad_year = r"<description><title-info><book-title>Y</book-title></title-info><publish-info><year>2001-05</year></publish-info></description>";
    assert_eq!(read_bytes(fb2(bad_year).as_bytes())?.published, None);

    let unnumbered = r#"<description><title-info><book-title>S</book-title><sequence name="Ser"/><sequence name="Second" number="5"/></title-info></description>"#;
    assert_eq!(
        read_bytes(fb2(unnumbered).as_bytes())?.series,
        Some(Series {
            name: "Ser".to_owned(),
            index: 1.0
        })
    );
    Ok(())
}

#[test]
fn namespaces_are_resolved_like_calibre() -> Result<(), FormatError> {
    let title = |text: &str| read_bytes(text.as_bytes()).map(|metadata| metadata.title);

    let prefixed = r#"<fb:FictionBook xmlns:fb="http://www.gribuser.ru/xml/fictionbook/2.0"><fb:description><fb:title-info><fb:book-title>Prefixed</fb:book-title></fb:title-info></fb:description></fb:FictionBook>"#;
    let version_21 = r#"<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.1"><description><title-info><book-title>FB21</book-title></title-info></description></FictionBook>"#;
    let repaired = r#"<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description xmlns=""><title-info><book-title>Hack</book-title></title-info></description></FictionBook>"#;
    let unqualified = "<FictionBook><description><title-info><book-title>X</book-title></title-info></description></FictionBook>";

    assert_eq!(title(prefixed)?.as_deref(), Some("Prefixed"));
    assert_eq!(title(version_21)?.as_deref(), Some("FB21"));
    assert_eq!(title(repaired)?.as_deref(), Some("Hack"));
    assert_eq!(title(unqualified)?, None);
    Ok(())
}

#[test]
fn encodings_are_detected() -> Result<(), FormatError> {
    let russian =
        "<description><title-info><book-title>Война и мир</book-title></title-info></description>";
    let declared = fb2(russian).replace("utf-8", "windows-1251");
    let (cp1251, _, _) = WINDOWS_1251.encode(&declared);
    let undeclared = fb2(russian).replace(" encoding=\"utf-8\"", "");
    let (undeclared_cp1251, _, _) = WINDOWS_1251.encode(&undeclared);
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend(fb2(russian).encode_utf16().flat_map(u16::to_le_bytes));

    for bytes in [
        &cp1251[..],
        &undeclared_cp1251[..],
        undeclared.as_bytes(),
        &utf16[..],
    ] {
        assert_eq!(read_bytes(bytes)?.title.as_deref(), Some("Война и мир"));
    }
    Ok(())
}

#[test]
fn malformed_documents_are_errors() {
    assert!(matches!(
        read_bytes(b"<FictionBook><description><title-info></description>"),
        Err(FormatError::Xml { .. })
    ));
    assert!(matches!(
        read_bytes(b"no xml"),
        Err(FormatError::Xml { .. })
    ));
}

#[test]
fn written_metadata_reads_back() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("book.fb2");
    std::fs::write(&path, fb2(FULL))?;
    let mut wanted = full_expected();
    wanted.title = Some("Children of Dune".to_owned());
    wanted.authors = vec!["Frank Herbert".to_owned(), "Plato".to_owned()];
    wanted.series = Some(Series {
        name: "Dune".to_owned(),
        index: 3.5,
    });
    wanted.comments = Some("<p>First &amp; best</p><p>Second</p>".to_owned());
    wanted.languages = vec!["deu".to_owned()];

    write_metadata(&path, &wanted)?;
    let read = read_metadata_with(&path, &context())?;

    wanted.comments = Some("First & best\nSecond".to_owned());
    assert_eq!(read, wanted);
    let text = std::fs::read_to_string(&path)?;
    assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<FictionBook"));
    assert!(text.contains("<document-info><author><nickname>Doc</nickname></author>"));
    assert!(text.contains("<lang>de</lang>"));
    assert!(text.ends_with("<body><section><p>Text</p></section></body>\n</FictionBook>\n"));
    Ok(())
}

#[test]
fn clearing_fields_removes_them() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("book.fb2");
    std::fs::write(&path, fb2(FULL))?;

    write_metadata(&path, &BookMetadata::default())?;

    // The author of the FB2 file itself, in `<document-info>`, is Calibre's last fallback and
    // is not book metadata LoreForge writes.
    let expected = BookMetadata {
        authors: vec!["Doc".to_owned()],
        ..BookMetadata::default()
    };
    assert_eq!(read_metadata_with(&path, &context())?, expected);
    Ok(())
}

#[test]
fn new_elements_follow_the_indentation_and_schema_order() -> Result<(), FormatError> {
    let text = "<?xml version=\"1.0\"?>\n<FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\">\n <description>\n  <title-info>\n   <book-title>Old</book-title>\n   <date>2000</date>\n  </title-info>\n  <document-info>\n   <id>x</id>\n  </document-info>\n </description>\n <body/>\n</FictionBook>";
    let metadata = BookMetadata {
        title: Some("New".to_owned()),
        authors: vec!["Ann Lee".to_owned()],
        publisher: Some("Pub".to_owned()),
        ..BookMetadata::default()
    };

    let written = rewrite(text, &metadata)?;

    let expected = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\">\n <description>\n  <title-info>\n   <author><first-name>Ann</first-name><last-name>Lee</last-name></author>\n   <book-title>New</book-title>\n   <date>2000</date>\n  </title-info>\n  <document-info>\n   <id>x</id>\n  </document-info>\n  <publish-info>\n   <publisher>Pub</publisher>\n  </publish-info>\n </description>\n <body/>\n</FictionBook>";
    assert_eq!(written, expected);
    Ok(())
}

#[test]
fn documents_without_a_description_get_one() -> Result<(), FormatError> {
    let text = r#"<fb:FictionBook xmlns:fb="http://www.gribuser.ru/xml/fictionbook/2.0"><fb:body/></fb:FictionBook>"#;
    let metadata = BookMetadata {
        title: Some("T".to_owned()),
        ..BookMetadata::default()
    };

    let written = rewrite(text, &metadata)?;

    assert_eq!(
        written,
        r#"<?xml version="1.0" encoding="UTF-8"?><fb:FictionBook xmlns:fb="http://www.gribuser.ru/xml/fictionbook/2.0"><fb:description><fb:title-info><fb:book-title>T</fb:book-title></fb:title-info></fb:description><fb:body/></fb:FictionBook>"#
    );
    Ok(())
}

#[test]
fn zipped_books_are_read_and_written_in_place() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("book.fb2.zip");
    let mut writer = ZipWriter::new(std::fs::File::create(&path)?);
    writer.start_file("readme.txt", SimpleFileOptions::default())?;
    writer.write_all(b"not the book")?;
    writer.start_file("Book.FB2", SimpleFileOptions::default())?;
    writer.write_all(fb2(FULL).as_bytes())?;
    writer.finish()?;
    assert_eq!(read_metadata_with(&path, &context())?, full_expected());

    let mut wanted = full_expected();
    wanted.title = Some("Zipped".to_owned());
    write_metadata(&path, &wanted)?;

    assert_eq!(read_metadata_with(&path, &context())?, wanted);
    let mut archive = ZipArchive::new(std::fs::File::open(&path)?)?;
    let names: Vec<_> = archive.file_names_raw().map(<[u8]>::to_vec).collect();
    assert_eq!(names, [b"readme.txt".to_vec(), b"Book.FB2".to_vec()]);
    let mut readme = String::new();
    archive.by_name("readme.txt")?.read_to_string(&mut readme)?;
    assert_eq!(readme, "not the book");
    Ok(())
}

#[test]
fn html_comments_become_lines() {
    assert_eq!(
        write::comment_lines("<div>A&nbsp;b<br/>c</div><p class='x'>d & e</p>"),
        "\nA\u{a0}b\nc\n\nd & e\n"
    );
    assert_eq!(write::comment_lines("plain &amp; text"), "plain &amp; text");
}

#[test]
fn descriptions_past_the_first_read_are_found() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let big_body = "<p>words</p>".repeat(20_000);
    let late_description = format!(
        "<FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\"><stylesheet>{}\
         </stylesheet><description><title-info><book-title>Late</book-title></title-info>\
         </description><body>{big_body}</body></FictionBook>",
        "x".repeat(100_000)
    );
    let early_description = fb2(FULL).replace("<p>Text</p>", &big_body);

    for (name, text, title) in [
        ("late.fb2", late_description, "Late"),
        ("early.fb2", early_description, "Dune Messiah"),
    ] {
        let path = folder.path().join(name);
        std::fs::write(&path, text)?;
        let metadata = read_metadata_with(&path, &context())?;
        assert_eq!(metadata.title.as_deref(), Some(title));
    }
    Ok(())
}
