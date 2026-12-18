//! TXT, HTML, TXTZ and HTMLZ metadata checked against Calibre's `ebook-meta` (opt-in: set
//! `LOREFORGE_CALIBREDB` to `calibredb`; `ebook-meta` and `ebook-convert` are found next to
//! it).
//!
//! As for the other formats, `ebook-meta --to-opf` reports what Calibre read, and LoreForge
//! must read the same: from crafted files, from what LoreForge wrote, and from real EPUBs
//! converted by Calibre.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{calibre_reads, calibre_tool, files_below};
use loreforge_formats::{BookMetadata, Series, extz, html, txt};
use zip::ZipArchive;

mod common;

/// Crafted plain text files: a name and the contents.
const TEXTS: [(&str, &[u8]); 6] = [
    (
        "basic",
        b"The  Title \n\n\n Ann Lee, Bob and Carl \nBody text\n",
    ),
    ("crlf", b"CR Title\r\n\r\n\r\nCR Author\r\nrest\r\n"),
    ("two_blank", b"Title\n\nAuthor\nBody\n"),
    ("five_lines", b"Title\n\n\nAuthor\nmore\n"),
    ("plain", b"Just a paragraph.\n"),
    ("latin1", b"Caf\xe9\n\n\nAuthor\n"),
];

/// Crafted HTML files: a name and the contents.
const DOCUMENTS: [(&str, &[u8]); 12] = [
    (
        "full",
        br#"<!DOCTYPE html><html><head><title> Tag  Title </title>
<!-- TITLE="Comment Title" AUTHOR="Ann Lee &amp; Bob" TAGS="a, b" SERIES="Saga [2.5]" RATING="7" -->
<meta name="DC.title" content="Meta Title"><meta name="author" content="Meta Author">
<meta name="dc:publisher" content=" Pub &amp; Co "><meta name="isbn" content=" 978-0-441-01359-3 ">
<meta name="dc.language" content="fr-FR"><meta name="dc.language" content="German">
<meta name="comments" content="x < y & &quot;z&quot;"><meta name="pubdate" content="2001-02-03">
<meta name="subject" content="ignored because comment has tags">
<meta name="dc.identifier" scheme="Goodreads" content=" 123 "><meta name="dcterms:identifier:ASIN" content="B0X">
<meta name="DC.identifier.doi" content="10.1/x"><meta name="dc.identifier.isbn" content="9780441013593">
</head><body><p>x</p></body></html>"#,
    ),
    (
        "meta_only",
        br#"<html><head><title>T</title><meta name="series" content="S"><meta name="seriesnumber" content="3"><meta name="rating" content="11"><meta name="tags" content="x,y, ,z"></head></html>"#,
    ),
    (
        "series_suffix",
        br#"<html><head><meta name="series" content="A [x] [1.2.3]"><meta name="series_index" content="4"><meta name="rating" content="-3"><meta name="pubdate" content="garbage"></head></html>"#,
    ),
    (
        "outside_root",
        br#"<!-- TITLE="Before" --><!DOCTYPE html><html><head><title>Inside</title></head><body></body></html><!-- AUTHOR="After" -->"#,
    ),
    (
        "blank_comment",
        br#"<html><head><!-- TITLE=" " --><meta name="title" content="FromMeta"></head></html>"#,
    ),
    (
        "script",
        br#"<html><head><script>document.write("<title>Script</title><!-- TITLE='S' -->")</script><title></title><title>Second</title><meta name="dc:creator" content="Calibre, Kovid"></head></html>"#,
    ),
    (
        "identifiers",
        br#"<html><head><meta name="dc.identifier" content="nos"><meta name="dc.identifier" scheme="a:b,c" content="x,y"><meta name="dc.identifier.uuid" content="u1"><meta name="dc.identifier" scheme="ISBN" content="0441013597"><meta name="isbn" content="9780441013593"></head></html>"#,
    ),
    (
        "languages",
        br#"<html><head><meta name="dc.language" content="xx-bogus"><meta name="dcterms.language" content="ru"><meta name="dc.date.issued" content="1965-08-02T05:00:00Z"><meta name="author" content="  "><meta name="author" content="X and Y"></head></html>"#,
    ),
    (
        "koi8",
        b"<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=koi8-r\">\
          <title>\xf0\xd2\xc9\xd7\xc5\xd4</title></head></html>",
    ),
    (
        "cp1252",
        b"<html><head><title>Caf\xe9 \x96 Na\xefve</title></head></html>",
    ),
    (
        "xhtml",
        b"<?xml version='1.0' encoding='utf-8'?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\">\
          <head><meta name=\"dc:creator\" content=\"Jane Roe\"/><title>X\xc3\xa9</title></head>\
          <body/></html>",
    ),
    (
        "entities",
        br#"<html><head><!-- COMMENTS="a &lt;b&gt; &eacute; &#233; &#x41;" PUBLISHER='P&amp;Q' --><title>A &amp; B&nbsp;C</title></head></html>"#,
    ),
];

/// Write each case to `folder` with `extension`, and report every file whose metadata LoreForge
/// (`read`) and Calibre read differently.
fn mismatches(
    folder: &Path,
    extension: &str,
    cases: &[(&str, &[u8])],
    read: fn(&Path) -> Result<BookMetadata, loreforge_formats::FormatError>,
) -> Vec<String> {
    let mut found = Vec::new();
    for (name, contents) in cases {
        let path = folder.join(format!("{name}.{extension}"));
        std::fs::write(&path, contents).expect("write the file");
        let ours = read(&path).expect("LoreForge reads the file");
        let calibre = calibre_reads(&path);
        if ours != calibre {
            found.push(format!(
                "{name}.{extension}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
        }
    }
    found
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn reading_matches_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut found = mismatches(folder.path(), "txt", &TEXTS, txt::read_metadata);
    found.extend(mismatches(
        folder.path(),
        "html",
        &DOCUMENTS,
        html::read_metadata,
    ));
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

/// Every field set, all of which an OPF package keeps.
fn full_metadata() -> BookMetadata {
    BookMetadata {
        title: Some("Dune: Part One <Special> & More \u{e9}".to_owned()),
        title_sort: Some("Dune Part One".to_owned()),
        authors: vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()],
        author_sort: Some("Herbert, Frank & Herbert, Brian".to_owned()),
        tags: vec!["sf".to_owned(), "\u{e9}t\u{e9}".to_owned()],
        series: Some(Series {
            name: "Dune".to_owned(),
            index: 1.5,
        }),
        publisher: Some("Ace & Co".to_owned()),
        published: Some("1965-08-02T05:00:00Z".parse().expect("timestamp")),
        languages: vec!["fra".to_owned(), "eng".to_owned()],
        identifiers: [("isbn".to_owned(), "9780441013593".to_owned())].into(),
        comments: Some("<p>Spice &amp; <b>sand</b></p>".to_owned()),
        rating: loreforge_core::library::model::Rating::from_half_stars(8),
    }
}

/// The real EPUBs in `LOREFORGE_REAL_BOOKS`.
fn real_books() -> Vec<PathBuf> {
    let source = PathBuf::from(
        std::env::var_os("LOREFORGE_REAL_BOOKS").expect("LOREFORGE_REAL_BOOKS names a folder"),
    );
    files_below(&source, "epub")
}

/// The HTML page of the HTMLZ archive at `archive`, written to `target`.
fn extract_page(archive: &Path, target: &Path) {
    let mut archive = ZipArchive::new(std::fs::File::open(archive).expect("open HTMLZ"))
        .expect("HTMLZ is a ZIP archive");
    let mut page = Vec::new();
    archive
        .by_name("index.html")
        .expect("HTMLZ has index.html")
        .read_to_end(&mut page)
        .expect("read index.html");
    std::fs::write(target, page).expect("write the page");
}

#[test]
#[ignore = "needs Calibre and real books: set LOREFORGE_CALIBREDB and LOREFORGE_REAL_BOOKS"]
fn real_books_read_and_rewrite_like_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut found = Vec::new();
    for (number, original) in real_books().iter().enumerate() {
        let name = original.display().to_string();
        let text = folder.path().join(format!("real{number}.txt"));
        convert(original, &text);
        let (ours, calibre) = (
            txt::read_metadata(&text).expect("reads TXT"),
            calibre_reads(&text),
        );
        if ours != calibre {
            found.push(format!(
                "{name} as TXT\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
        }
        for extension in ["txtz", "htmlz"] {
            let path = folder.path().join(format!("real{number}.{extension}"));
            convert(original, &path);
            if extension == "htmlz" {
                let page = folder.path().join(format!("real{number}.html"));
                extract_page(&path, &page);
                let ours = html::read_metadata(&page).expect("reads the HTML page");
                let calibre = calibre_reads(&page);
                if ours != calibre {
                    found.push(format!(
                        "{name} as HTML\n  ours:    {ours:?}\n  calibre: {calibre:?}"
                    ));
                }
            }
            let ours = extz::read_metadata(&path).expect("reads the archive");
            let calibre = calibre_reads(&path);
            if ours != calibre {
                found.push(format!(
                    "{name} as {extension}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
                ));
                continue;
            }
            for wanted in [full_metadata(), BookMetadata::default()] {
                extz::write_metadata(&path, &wanted).expect("LoreForge rewrites the archive");
                let rewritten = calibre_reads(&path);
                if rewritten != wanted {
                    found.push(format!(
                        "rewritten {name} as {extension}\n  ours:    {wanted:?}\n  calibre: {rewritten:?}"
                    ));
                }
                assert_eq!(extz::read_metadata(&path).expect("reads back"), rewritten);
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}
