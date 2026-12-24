//! Reader cases from the Calibre probes: each expected value is what `ebook-meta --to-opf`
//! reported for the same package (run in US Central time on 2026-12-17).

use jiff::tz::TimeZone;
use loreforge_core::library::model::Rating;

use super::*;
use crate::Series;

fn context() -> ReadContext {
    let zone = TimeZone::get("America/Chicago").expect("time zone database has America/Chicago");
    ReadContext::at("2026-12-17T18:00:00Z".parse().expect("timestamp"), zone)
}

/// Read a package whose `<metadata>` holds `body`.
fn read(version: &str, body: &str) -> BookMetadata {
    let opf = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="{version}" unique-identifier="uid">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
<dc:identifier id="uid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier>
{body}
</metadata><manifest/><spine/></package>"#
    );
    read_metadata(&opf, &context()).expect("valid package")
}

fn utc(text: &str) -> jiff::Timestamp {
    text.parse().expect("timestamp")
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn epub2_dates_are_local_and_prefer_publication_events() {
    let date = |body: &str| read("2.0", body).published;

    assert_eq!(
        date("<dc:date>2012-08-07</dc:date>"),
        Some(utc("2012-08-07T05:00:00Z"))
    );
    assert_eq!(
        date("<dc:date>1965</dc:date>"),
        Some(utc("1965-12-15T06:00:00Z"))
    );
    assert_eq!(
        date(
            r#"<dc:date opf:event="modification">2020-01-01</dc:date><dc:date opf:event="publication">1999-05-06</dc:date>"#
        ),
        Some(utc("1999-05-06T05:00:00Z"))
    );
    assert_eq!(
        date(r#"<dc:date opf:event="modification">2020-01-01</dc:date>"#),
        Some(utc("2020-01-01T06:00:00Z"))
    );
    assert_eq!(
        date("<dc:date>2012-08-07T10:00:00</dc:date>"),
        Some(utc("2012-08-07T15:00:00Z"))
    );
}

#[test]
fn epub3_dates_are_utc() {
    assert_eq!(
        read("3.0", "<dc:date>2001-02-03</dc:date>").published,
        Some(utc("2001-02-03T00:00:00Z"))
    );
    assert_eq!(
        read("3.0", "<dc:date>1965</dc:date>").published,
        Some(utc("1965-12-15T00:00:00Z"))
    );
}

#[test]
fn authors_follow_roles_and_fall_back_to_editors() {
    let roles = read(
        "2.0",
        r#"<dc:creator opf:role="edt" opf:file-as="Ed, Ward">Ward Ed</dc:creator>
           <dc:creator opf:file-as="One, Anna">Anna One</dc:creator>
           <dc:creator opf:role="aut" opf:file-as="Two, Bob">Bob Two</dc:creator>"#,
    );
    let editors = read(
        "2.0",
        r#"<dc:creator opf:role="edt">Ward Ed</dc:creator><dc:creator opf:role="ill">Ill Us</dc:creator>"#,
    );
    let odd_roles = read(
        "2.0",
        r#"<dc:creator opf:role="AUT">Up Case</dc:creator><dc:creator opf:role="">Empty</dc:creator>"#,
    );
    let ampersand = read(
        "2.0",
        "<dc:creator>Herbert, Frank</dc:creator><dc:creator>A &amp; B</dc:creator>",
    );

    assert_eq!(roles.authors, strings(&["Anna One", "Bob Two"]));
    assert_eq!(roles.author_sort.as_deref(), Some("One, Anna"));
    assert_eq!(editors.authors, strings(&["Ward Ed"]));
    assert_eq!(odd_roles.authors, Vec::<String>::new());
    assert_eq!(ampersand.authors, strings(&["Herbert, Frank", "A", "B"]));
    assert_eq!(ampersand.author_sort, None);
}

#[test]
fn epub3_uses_refinements_collections_and_subtitles() {
    let metadata = read(
        "3.0",
        r##"<dc:title id="t1">Main</dc:title><dc:title id="t2">Sub</dc:title>
            <meta refines="#t2" property="title-type">subtitle</meta>
            <meta refines="#t1" property="title-type">main</meta>
            <meta refines="#t1" property="file-as">Main, The</meta>
            <dc:creator id="c1">Anna One</dc:creator>
            <meta refines="#c1" property="role" scheme="marc:relators">aut</meta>
            <meta refines="#c1" property="file-as">One, Anna</meta>
            <dc:creator id="c2">Ward Ed</dc:creator>
            <meta refines="#c2" property="role" scheme="marc:relators">edt</meta>
            <dc:creator id="c3">Bob Two</dc:creator>
            <meta refines="#c3" property="file-as">Two, Bob</meta>
            <dc:identifier>urn:isbn:9780441013593</dc:identifier>
            <dc:identifier>isbn:1234567890</dc:identifier>
            <dc:identifier>goodreads:55</dc:identifier>
            <dc:identifier>AMAZON:B01</dc:identifier>
            <meta property="belongs-to-collection" id="s1">Saga</meta>
            <meta refines="#s1" property="collection-type">series</meta>
            <meta refines="#s1" property="group-position">2</meta>
            <meta name="calibre:series" content="Old"/>
            <meta property="calibre:rating">6</meta>
            <dc:publisher>P1</dc:publisher><dc:publisher>P2</dc:publisher>
            <dc:description>d1</dc:description><dc:description>d2</dc:description>"##,
    );

    assert_eq!(metadata.title.as_deref(), Some("Main: Sub"));
    assert_eq!(metadata.title_sort.as_deref(), Some("Main, The"));
    // A creator with the role `aut` shuts out creators that have no role.
    assert_eq!(metadata.authors, strings(&["Anna One"]));
    assert_eq!(metadata.author_sort.as_deref(), Some("One, Anna"));
    assert_eq!(
        metadata.identifiers.get("isbn").map(String::as_str),
        Some("9780441013593")
    );
    assert_eq!(
        metadata.identifiers.get("goodreads").map(String::as_str),
        Some("55")
    );
    assert_eq!(
        metadata.identifiers.get("amazon").map(String::as_str),
        Some("B01")
    );
    assert_eq!(
        metadata.identifiers.len(),
        3,
        "invalid ISBN and uuid dropped"
    );
    assert_eq!(
        metadata.series,
        Some(Series {
            name: "Saga".to_owned(),
            index: 2.0
        })
    );
    assert_eq!(metadata.rating, Rating::from_half_stars(6));
    assert_eq!(metadata.publisher.as_deref(), Some("P1"));
    assert_eq!(metadata.comments.as_deref(), Some("d1\nd2"));
}

#[test]
fn epub2_takes_the_last_publisher_and_splits_subjects() {
    let metadata = read(
        "2.0",
        r#"<dc:title> Spaced  Title </dc:title><dc:publisher>P1</dc:publisher><dc:publisher>P2</dc:publisher>
           <dc:description>plain text</dc:description><dc:description>second</dc:description>
           <dc:subject>a, b</dc:subject><dc:subject>a</dc:subject><dc:subject> </dc:subject>
           <dc:language>en-US</dc:language><dc:language>fr</dc:language><dc:language>und</dc:language>
           <dc:language>xx-bogus</dc:language>
           <dc:identifier>urn:isbn:978-0-441-01359-3</dc:identifier>
           <dc:identifier opf:scheme="ISBN">1234567890</dc:identifier>
           <dc:identifier opf:scheme="GOODREADS">5</dc:identifier>
           <dc:identifier opf:scheme="goodreads">6</dc:identifier>
           <dc:identifier opf:scheme="calibre">99</dc:identifier>"#,
    );

    assert_eq!(metadata.title.as_deref(), Some("Spaced Title"));
    assert_eq!(metadata.publisher.as_deref(), Some("P2"));
    assert_eq!(metadata.comments.as_deref(), Some("second"));
    assert_eq!(metadata.tags, strings(&["a", "b", "a"]));
    assert_eq!(metadata.languages, strings(&["eng", "fra", "und"]));
    assert_eq!(
        metadata.identifiers.get("isbn").map(String::as_str),
        Some("1234567890")
    );
    assert_eq!(
        metadata.identifiers.get("goodreads").map(String::as_str),
        Some("6")
    );
    assert_eq!(metadata.identifiers.len(), 2);
}

#[test]
fn epub2_reads_isbns_written_without_a_scheme_unless_one_names_its_scheme() {
    let isbn = |identifiers: &str| {
        read("2.0", &format!("<dc:title>T</dc:title>{identifiers}"))
            .identifiers
            .get("isbn")
            .cloned()
    };

    assert_eq!(
        isbn("<dc:identifier id=\"u\"> 9781401962135 </dc:identifier>").as_deref(),
        Some("9781401962135")
    );
    assert_eq!(
        isbn("<dc:identifier>URN:ISBN:978-1-4019-6213-5</dc:identifier>").as_deref(),
        Some("9781401962135")
    );
    assert_eq!(
        isbn("<dc:identifier>1401962130</dc:identifier>").as_deref(),
        Some("1401962130")
    );
    // Other prefixes, and numbers that are not ISBNs, are not read.
    assert_eq!(
        isbn("<dc:identifier>isbn:9781401962135</dc:identifier>"),
        None
    );
    assert_eq!(
        isbn("<dc:identifier>ISBN 9781401962135</dc:identifier>"),
        None
    );
    assert_eq!(isbn("<dc:identifier>1234567890123</dc:identifier>"), None);
    // An identifier naming its scheme as ISBN wins, before or after.
    assert_eq!(
        isbn(
            r#"<dc:identifier>9781401962135</dc:identifier>
               <dc:identifier opf:scheme="ISBN">9780441013593</dc:identifier>"#
        )
        .as_deref(),
        Some("9780441013593")
    );
    // EPUB 3 reads only `isbn:` and `urn:isbn:` text.
    let epub3 = read(
        "3.0",
        "<dc:title>T</dc:title><dc:identifier>9781401962135</dc:identifier>",
    );
    assert!(epub3.identifiers.is_empty());
}

#[test]
fn sorts_series_and_ratings_follow_calibre() {
    let meta_wins = read(
        "2.0",
        r#"<dc:title opf:file-as="Sort Me">First</dc:title><dc:title>Second</dc:title>
           <meta name="calibre:title_sort" content="Meta Sort"/>"#,
    );
    let file_as = read("2.0", r#"<dc:title opf:file-as="Sort Me">First</dc:title>"#);
    let defaults = read(
        "2.0",
        r#"<meta name="calibre:rating" content="7"/><meta name="calibre:series" content="S"/>
           <meta name="calibre:series_index" content="abc"/>"#,
    );
    let capped = read(
        "2.0",
        r#"<meta name="calibre:rating" content="12.5"/><meta name="calibre:series_index" content="3"/>"#,
    );
    let unrated = read("2.0", r#"<meta name="calibre:rating" content="0"/>"#);

    assert_eq!(meta_wins.title.as_deref(), Some("First"));
    assert_eq!(meta_wins.title_sort.as_deref(), Some("Meta Sort"));
    assert_eq!(file_as.title_sort.as_deref(), Some("Sort Me"));
    assert_eq!(
        defaults.series,
        Some(Series {
            name: "S".to_owned(),
            index: 1.0
        })
    );
    assert_eq!(defaults.rating, Rating::from_half_stars(7));
    assert_eq!(capped.rating, Rating::from_half_stars(10));
    assert_eq!(capped.series, None, "an index without a series is ignored");
    assert_eq!(unrated.rating, None);
}

#[test]
fn writing_keeps_unrelated_elements_and_refinements() {
    let opf = r##"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:1</dc:identifier>
    <meta refines="#uid" property="identifier-type">uuid</meta>
    <dc:title id="t">Old</dc:title>
    <meta refines="#t" property="file-as">Old, The</meta>
    <dc:creator id="e">Ed Itor</dc:creator>
    <meta refines="#e" property="role" scheme="marc:relators">edt</meta>
    <meta property="belongs-to-collection" id="lf-series">Shelf</meta>
    <dc:rights>Public domain</dc:rights>
    <meta property="dcterms:modified">2000-01-01T00:00:00Z</meta>
  </metadata>
  <manifest><item id="lf-title" href="x.xhtml" media-type="application/xhtml+xml"/></manifest>
</package>"##;
    let metadata = BookMetadata {
        title: Some("New".to_owned()),
        rating: Rating::from_half_stars(4),
        ..BookMetadata::default()
    };

    let written = write_metadata(
        opf,
        &metadata,
        "2026-12-17T12:00:00Z".parse().expect("time"),
    )
    .expect("valid package");

    assert!(written.contains(r##"<meta refines="#uid" property="identifier-type">uuid</meta>"##));
    assert!(written.contains("Ed Itor") && written.contains(r##"<meta refines="#e""##));
    assert!(written.contains("<dc:rights>Public domain</dc:rights>"));
    assert!(
        written.contains(">Shelf</meta>"),
        "a collection that is not a series stays"
    );
    assert!(!written.contains("Old"), "old title and its sort are gone");
    assert!(
        written.contains(r#"<dc:title id="lf-title-2">New</dc:title>"#),
        "ids stay unique"
    );
    assert!(written.contains("2026-12-17T12:00:00Z") && !written.contains("2000-01-01"));
    assert!(written.contains(r#"prefix="calibre: https://calibre-ebook.com""#));
    // With no authors written, the kept editor stands in as the author, as Calibre reads it.
    let expected = BookMetadata {
        authors: vec!["Ed Itor".to_owned()],
        ..metadata
    };
    assert_eq!(
        read_metadata(&written, &context()).expect("valid"),
        expected
    );
}

#[test]
fn legacy_documents_are_read_and_rewritten() {
    // The OPF 1 layout Calibre puts in TXTZ and HTMLZ archives; it reads neither the
    // capitalised language nor the capitalised identifier.
    let opf = r#"<?xml version='1.0' encoding='utf-8'?>
<metadata>
  <dc-metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:Language>spa</dc:Language>
    <dc:Title>48 Laws</dc:Title>
    <dc:Creator file-as="Greene, Robert" role="aut">Robert Greene</dc:Creator>
    <dc:Identifier scheme="ISBN">0140280197</dc:Identifier>
    <dc:identifier scheme="GOODREADS">5</dc:identifier>
  </dc-metadata>
  <text-formatting>plain</text-formatting>
</metadata>"#;
    let read = read_metadata(opf, &context()).expect("valid legacy document");
    assert_eq!(read.title.as_deref(), Some("48 Laws"));
    assert_eq!(read.authors, ["Robert Greene"]);
    assert_eq!(read.author_sort.as_deref(), Some("Greene, Robert"));
    assert_eq!(read.languages, Vec::<String>::new());
    assert_eq!(
        read.identifiers,
        [("goodreads".to_owned(), "5".to_owned())].into()
    );
    let metadata = BookMetadata {
        title: Some("New".to_owned()),
        series: Some(Series {
            name: "S".to_owned(),
            index: 2.0,
        }),
        identifiers: [("isbn".to_owned(), "9780441013593".to_owned())].into(),
        ..BookMetadata::default()
    };

    let written = write_metadata(opf, &metadata, utc("2026-12-17T12:00:00Z")).expect("valid");

    assert!(written.contains("<text-formatting>plain</text-formatting>"));
    assert!(
        !written.contains("GOODREADS"),
        "an identifier without an id is replaced"
    );
    assert_eq!(
        read_metadata(&written, &context()).expect("valid"),
        metadata
    );
}
