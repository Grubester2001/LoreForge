//! Unit tests for HTML metadata; expectations are what Calibre's `ebook-meta` reads from the
//! same documents.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::tz::{TimeZone, offset};
use loreforge_core::library::model::Rating;

use super::*;

/// A context six hours behind UTC, so dates without a zone have a known meaning.
fn context() -> ReadContext {
    ReadContext::at(Timestamp::UNIX_EPOCH, TimeZone::fixed(offset(-6)))
}

/// The metadata of the document `html`.
fn metadata(html: &str) -> BookMetadata {
    read(html.as_bytes(), &context())
}

/// Identifiers from `(scheme, value)` pairs.
fn identifiers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|&(scheme, value)| (scheme.to_owned(), value.to_owned()))
        .collect()
}

#[test]
fn comments_win_over_meta_tags() {
    let read = metadata(concat!(
        "<!DOCTYPE html><html><head><title> Tag  Title </title>\n",
        r#"<!-- TITLE="Comment Title" AUTHOR="Ann Lee &amp; Bob" TAGS="a, b" "#,
        r#"SERIES="Saga [2.5]" RATING="7" -->"#,
        r#"<meta name="DC.title" content="Meta Title"><meta name="author" content="Meta">"#,
        r#"<meta name="dc:publisher" content=" Pub &amp; Co ">"#,
        r#"<meta name="isbn" content=" 978-0-441-01359-3 ">"#,
        r#"<meta name="dc.language" content="fr-FR"><meta name="dc.language" content="German">"#,
        r#"<meta name="comments" content="x < y & &quot;z&quot;">"#,
        r#"<meta name="pubdate" content="2001-02-03">"#,
        r#"<meta name="subject" content="ignored because a comment has tags">"#,
        r#"<meta name="dc.identifier" scheme="Goodreads" content=" 123 ">"#,
        r#"<meta name="dcterms:identifier:ASIN" content="B0X">"#,
        r#"<meta name="DC.identifier.doi" content="10.1/x">"#,
        r#"<meta name="dc.identifier.isbn" content="9780441013593">"#,
        "</head><body><p>x</p></body></html>",
    ));

    assert_eq!(
        read,
        BookMetadata {
            title: Some("Comment Title".to_owned()),
            authors: vec!["Ann Lee".to_owned(), "Bob".to_owned()],
            tags: vec!["a".to_owned(), "b".to_owned()],
            series: Some(Series {
                name: "Saga".to_owned(),
                index: 2.5
            }),
            publisher: Some("Pub & Co".to_owned()),
            published: Some("2001-02-03T06:00:00Z".parse().expect("valid timestamp")),
            languages: vec!["fra".to_owned(), "deu".to_owned()],
            identifiers: identifiers(&[
                ("doi", "10.1/x"),
                ("goodreads", "123"),
                ("isbn", "9780441013593")
            ]),
            comments: Some("x &lt; y &amp; &quot;z&quot;".to_owned()),
            rating: Rating::from_half_stars(7),
            ..BookMetadata::default()
        }
    );
}

#[test]
fn meta_tags_fill_in_without_comments() {
    let read = metadata(concat!(
        r#"<html><head><title>T</title><meta name="series" content="S">"#,
        r#"<meta name="seriesnumber" content="3"><meta name="rating" content="11">"#,
        r#"<meta name="tags" content="x,y, ,z"></head></html>"#,
    ));

    assert_eq!(read.title.as_deref(), Some("T"));
    assert_eq!(
        read.series,
        Some(Series {
            name: "S".to_owned(),
            index: 3.0
        })
    );
    // Calibre reads a rating over ten as none.
    assert_eq!(read.rating, None);
    assert_eq!(read.tags, ["x", "y", "z"]);
}

#[test]
fn series_suffixes_and_bad_values() {
    let read = metadata(concat!(
        r#"<html><head><meta name="series" content="A [x] [1.2.3]">"#,
        r#"<meta name="series_index" content="4"><meta name="rating" content="-3">"#,
        r#"<meta name="pubdate" content="garbage"></head></html>"#,
    ));

    assert_eq!(
        read.series,
        Some(Series {
            name: "A [x]".to_owned(),
            index: 4.0
        })
    );
    assert_eq!((read.rating, read.published), (None, None));
}

#[test]
fn comments_outside_the_root_and_markup_in_scripts_are_ignored() {
    let outside = metadata(concat!(
        r#"<!-- TITLE="Before" --><!DOCTYPE html><html><head><title>Inside</title></head>"#,
        r#"<body></body></html><!-- AUTHOR="After" -->"#,
    ));
    assert_eq!(outside.title.as_deref(), Some("Inside"));
    assert_eq!(outside.authors, Vec::<String>::new());

    let scripted = metadata(concat!(
        r#"<html><head><script>document.write("<title>Script</title><!-- TITLE='S' -->")"#,
        r#"</script><title></title><title>Second</title>"#,
        r#"<meta name="dc:creator" content="Calibre, Kovid"></head></html>"#,
    ));
    assert_eq!(scripted.title.as_deref(), Some("Second"));
    assert_eq!(scripted.authors, ["Calibre, Kovid"]);
}

#[test]
fn a_blank_comment_value_still_hides_meta_tags() {
    let read = metadata(r#"<html><head><!-- TITLE=" " --><meta name="title" content="M"></head>"#);

    assert_eq!(read.title, None);
}

#[test]
fn identifiers_are_cleaned_and_later_schemes_override_the_isbn() {
    let read = metadata(concat!(
        r#"<html><head><meta name="dc.identifier" content="nos">"#,
        r#"<meta name="dc.identifier" scheme="a:b,c" content="x,y">"#,
        r#"<meta name="dc.identifier.uuid" content="u1">"#,
        r#"<meta name="dc.identifier" scheme="ISBN" content="0441013597">"#,
        r#"<meta name="isbn" content="9780441013593"></head></html>"#,
    ));

    assert_eq!(
        read.identifiers,
        identifiers(&[("abc", "x|y"), ("isbn", "0441013597")])
    );
}

#[test]
fn languages_dates_and_authors() {
    let read = metadata(concat!(
        r#"<html><head><meta name="dc.language" content="xx-bogus">"#,
        r#"<meta name="dcterms.language" content="ru">"#,
        r#"<meta name="dc.date.issued" content="1965-08-02T05:00:00Z">"#,
        r#"<meta name="author" content="  "><meta name="author" content="X and Y"></head></html>"#,
    ));

    assert_eq!(read.languages, ["rus"]);
    assert_eq!(read.published, "1965-08-02T05:00:00Z".parse().ok());
    assert_eq!(read.authors, ["X", "Y"]);
}

#[test]
fn encodings_come_from_declarations_or_fall_back_to_windows_1252() {
    let mut koi8 = br#"<html><head><meta http-equiv="Content-Type" "#.to_vec();
    koi8.extend_from_slice(br#"content="text/html; charset=koi8-r"><title>"#);
    // "Privet" in KOI8-R.
    koi8.extend_from_slice(&[0xf0, 0xd2, 0xc9, 0xd7, 0xc5, 0xd4]);
    koi8.extend_from_slice(b"</title></head></html>");
    assert_eq!(
        read(&koi8, &context()).title.as_deref(),
        Some("\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}")
    );

    let cp1252 = b"<html><head><title>Caf\xe9 \x96 Na\xefve</title></head></html>";
    assert_eq!(
        read(cp1252, &context()).title.as_deref(),
        Some("Caf\u{e9} \u{2013} Na\u{ef}ve")
    );

    let bom = b"\xef\xbb\xbf<title>\xc3\xa9t\xc3\xa9</title>";
    assert_eq!(
        read(bom, &context()).title.as_deref(),
        Some("\u{e9}t\u{e9}")
    );
}

#[test]
fn a_document_without_metadata_reads_empty() {
    assert_eq!(metadata("<p>Just text</p>"), BookMetadata::default());
    assert_eq!(metadata(""), BookMetadata::default());
}
