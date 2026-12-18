//! EPUB metadata checked against Calibre's `ebook-meta` (opt-in: set `LOREFORGE_CALIBREDB` to
//! `calibredb`; `ebook-meta` is found next to it).
//!
//! `ebook-meta --to-opf` writes what Calibre read from a book as a plain OPF, which LoreForge's
//! reader then parses, so both sides are compared field by field. Calibre fills in placeholders
//! for missing values (author "Unknown", language `en`, the file name as title); those are
//! treated as "not set".
//!
//! `LOREFORGE_REAL_BOOKS` additionally names a folder of real books whose EPUBs are checked on
//! temporary copies; the originals are never written.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use loreforge_core::library::model::Rating;
use loreforge_formats::opf::{ReadContext, read_metadata};
use loreforge_formats::{BookMetadata, Series, epub};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// A Calibre program next to `calibredb`, e.g. `ebook-meta`.
fn calibre_tool(name: &str) -> PathBuf {
    let calibredb = PathBuf::from(
        std::env::var_os("LOREFORGE_CALIBREDB").expect("LOREFORGE_CALIBREDB points at calibredb"),
    );
    let mut tool = calibredb.with_file_name(name);
    if let Some(extension) = calibredb.extension() {
        tool.set_extension(extension);
    }
    tool
}

/// What Calibre reads from the book at `path`, placeholders removed.
fn calibre_reads(path: &Path) -> BookMetadata {
    let opf_path = path.with_extension("calibre.opf");
    let output = Command::new(calibre_tool("ebook-meta"))
        .arg(path)
        .arg("--to-opf")
        .arg(&opf_path)
        .output()
        .expect("ebook-meta runs");
    assert!(
        output.status.success(),
        "ebook-meta failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let opf = std::fs::read_to_string(&opf_path).expect("ebook-meta wrote an OPF");
    // Calibre writes real languages as three-letter codes; a lone `en` is its placeholder.
    let opf: String = opf
        .lines()
        .filter(|line| {
            let line = line.trim();
            line != "<dc:language>en</dc:language>"
                && !line.ends_with("opf:file-as=\"Unknown\">Unknown</dc:creator>")
        })
        .map(|line| line.replace(" opf:file-as=\"Unknown\"", "") + "\n")
        .collect();
    let mut metadata = read_metadata(&opf, &ReadContext::now()).expect("Calibre's OPF parses");
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned());
    if metadata.title == stem {
        metadata.title = None;
    }
    metadata
}

/// Write an EPUB at `path` whose package has `version` and `metadata` as its metadata body.
fn build_epub(path: &Path, version: &str, metadata: &str) {
    let prefix = if version.starts_with('3') {
        r#" prefix="calibre: https://calibre-ebook.com""#
    } else {
        ""
    };
    let opf = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="{version}" unique-identifier="uid"{prefix}>
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
<dc:identifier id="uid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier>
{metadata}
</metadata>
<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
<spine><itemref idref="t"/></spine>
</package>"#
    );
    let mut writer = ZipWriter::new(std::fs::File::create(path).expect("create EPUB"));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let entries: [(&str, &str, SimpleFileOptions); 4] = [
        ("mimetype", "application/epub+zip", stored),
        (
            "META-INF/container.xml",
            r#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/c.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            SimpleFileOptions::default(),
        ),
        ("OEBPS/c.opf", &opf, SimpleFileOptions::default()),
        (
            "OEBPS/t.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>x</title></head><body><p>x</p></body></html>"#,
            SimpleFileOptions::default(),
        ),
    ];
    for (name, content, options) in entries {
        writer.start_file(name, options).expect("start entry");
        writer.write_all(content.as_bytes()).expect("write entry");
    }
    writer.finish().expect("finish EPUB");
}

/// Package metadata probed against Calibre: `(name, version, <metadata> body)`.
const READ_CASES: &[(&str, &str, &str)] = &[
    (
        "date_only",
        "2.0",
        "<dc:title>A</dc:title><dc:date>2012-08-07</dc:date>",
    ),
    (
        "date_year",
        "2.0",
        "<dc:title>A</dc:title><dc:date>1965</dc:date>",
    ),
    (
        "date_month",
        "2.0",
        "<dc:title>A</dc:title><dc:date>1965-08</dc:date>",
    ),
    (
        "date_events",
        "2.0",
        r#"<dc:title>A</dc:title><dc:date opf:event="modification">2020-01-01</dc:date><dc:date opf:event="publication">1999-05-06</dc:date>"#,
    ),
    (
        "date_offset",
        "2.0",
        "<dc:title>A</dc:title><dc:date>2012-08-07T23:30:00-05:00</dc:date>",
    ),
    (
        "date_naive",
        "2.0",
        "<dc:title>A</dc:title><dc:date>2012-08-07T10:00:00</dc:date>",
    ),
    (
        "date_modified_only",
        "2.0",
        r#"<dc:title>A</dc:title><dc:date opf:event="modification">2020-01-01</dc:date>"#,
    ),
    (
        "authors_roles",
        "2.0",
        r#"<dc:title>A</dc:title><dc:creator opf:role="edt" opf:file-as="Ed, Ward">Ward Ed</dc:creator><dc:creator opf:file-as="One, Anna">Anna One</dc:creator><dc:creator opf:role="aut" opf:file-as="Two, Bob">Bob Two</dc:creator>"#,
    ),
    (
        "authors_editors",
        "2.0",
        r#"<dc:title>A</dc:title><dc:creator opf:role="edt">Ward Ed</dc:creator><dc:creator opf:role="ill">Ill Us</dc:creator>"#,
    ),
    (
        "authors_split",
        "2.0",
        "<dc:title>A</dc:title><dc:creator>Herbert, Frank</dc:creator><dc:creator>A &amp; B</dc:creator>",
    ),
    (
        "authors_odd_roles",
        "2.0",
        r#"<dc:title>A</dc:title><dc:creator opf:role="AUT">Up Case</dc:creator><dc:creator opf:role="">Empty Role</dc:creator>"#,
    ),
    (
        "languages",
        "2.0",
        "<dc:title>A</dc:title><dc:language>en-US</dc:language><dc:language>fr</dc:language><dc:language>und</dc:language><dc:language>deu</dc:language><dc:language>xx-bogus</dc:language>",
    ),
    (
        "identifiers",
        "2.0",
        r#"<dc:title>A</dc:title><dc:identifier>urn:isbn:978-0-441-01359-3</dc:identifier><dc:identifier opf:scheme="AMAZON">B00X</dc:identifier><dc:identifier opf:scheme="isbn">0441013597</dc:identifier><dc:identifier>doi:10.1/x</dc:identifier><dc:identifier opf:scheme="GOODREADS">5</dc:identifier><dc:identifier opf:scheme="goodreads">6</dc:identifier>"#,
    ),
    (
        "titles",
        "2.0",
        r#"<dc:title opf:file-as="Sort Me">First</dc:title><dc:title>Second</dc:title><meta name="calibre:title_sort" content="Meta Sort"/>"#,
    ),
    (
        "title_file_as",
        "2.0",
        r#"<dc:title opf:file-as="Sort Me">First</dc:title>"#,
    ),
    (
        "rating_series",
        "2.0",
        r#"<dc:title>A</dc:title><meta name="calibre:rating" content="7"/><meta name="calibre:series" content="S"/><meta name="calibre:series_index" content="2.25"/>"#,
    ),
    (
        "bad_index",
        "2.0",
        r#"<dc:title>A</dc:title><meta name="calibre:series" content="S"/><meta name="calibre:series_index" content="abc"/>"#,
    ),
    (
        "many",
        "2.0",
        "<dc:title> Spaced  Title </dc:title><dc:publisher>P1</dc:publisher><dc:publisher>P2</dc:publisher><dc:description>plain text</dc:description><dc:description>second</dc:description><dc:subject>a, b</dc:subject><dc:subject>c</dc:subject><dc:subject> </dc:subject>",
    ),
    (
        "epub3_full",
        "3.0",
        r##"<dc:title id="t1">Main</dc:title><dc:title id="t2">Sub</dc:title><meta refines="#t2" property="title-type">subtitle</meta><meta refines="#t1" property="title-type">main</meta><meta refines="#t1" property="file-as">Main, The</meta><dc:creator id="c1">Anna One</dc:creator><meta refines="#c1" property="role" scheme="marc:relators">aut</meta><meta refines="#c1" property="file-as">One, Anna</meta><dc:creator id="c2">Ward Ed</dc:creator><meta refines="#c2" property="role" scheme="marc:relators">edt</meta><dc:creator id="c3">Bob Two</dc:creator><meta refines="#c3" property="file-as">Two, Bob</meta><dc:identifier>urn:isbn:9780441013593</dc:identifier><dc:identifier>isbn:1234567890</dc:identifier><dc:identifier>goodreads:55</dc:identifier><dc:identifier>AMAZON:B01</dc:identifier><meta property="belongs-to-collection" id="s1">Saga</meta><meta refines="#s1" property="collection-type">series</meta><meta refines="#s1" property="group-position">2</meta><meta property="calibre:rating">6</meta><dc:date>2001-02-03</dc:date><dc:language>pt-BR</dc:language>"##,
    ),
    (
        "epub3_collections",
        "3.0",
        r##"<dc:title>Main</dc:title><meta property="belongs-to-collection" id="s1">NotSeries</meta><meta property="belongs-to-collection" id="s2">Ser2</meta><meta refines="#s2" property="collection-type">series</meta><meta name="calibre:series" content="Old"/><meta name="calibre:series_index" content="4"/>"##,
    ),
    (
        "epub3_legacy",
        "3.0",
        r#"<dc:title>T</dc:title><meta name="calibre:title_sort" content="Legacy Sort"/><meta name="calibre:series" content="Old"/><dc:date>1965</dc:date><dc:date>2012-08-07T10:00:00</dc:date>"#,
    ),
    (
        "epub3_multi",
        "3.0",
        "<dc:title>T</dc:title><dc:publisher>P1</dc:publisher><dc:publisher>P2</dc:publisher><dc:description>d1</dc:description><dc:description>d2</dc:description><dc:subject>x, y</dc:subject>",
    ),
    (
        "epub3_editor",
        "3.0",
        r##"<dc:title>T</dc:title><dc:creator id="c1">Ed Itor</dc:creator><meta refines="#c1" property="role" scheme="marc:relators">edt</meta>"##,
    ),
    (
        "epub3_contributor",
        "3.0",
        "<dc:title>T</dc:title><dc:contributor>Con Trib</dc:contributor><dc:creator>Real One</dc:creator>",
    ),
    (
        "epub3_odd_roles",
        "3.0",
        r##"<dc:title>T</dc:title><dc:creator id="c1">Up Case</dc:creator><meta refines="#c1" property="role" scheme="marc:relators">AUT</meta><dc:creator opf:role="aut">Attr Role</dc:creator><dc:creator>No Role</dc:creator><dc:creator>No Role</dc:creator>"##,
    ),
    (
        "epub3_attribute_roles",
        "3.0",
        r#"<dc:title>T</dc:title><dc:creator opf:role="AUT">Up Attr</dc:creator><dc:creator opf:role="EDT">Ed Attr</dc:creator>"#,
    ),
    (
        "epub3_editor_case",
        "3.0",
        r#"<dc:title>T</dc:title><dc:creator opf:role="EDT">Ed Attr</dc:creator><dc:creator opf:role="ill">Ill Us</dc:creator>"#,
    ),
    (
        "epub3_unroled_twice",
        "3.0",
        "<dc:title>T</dc:title><dc:creator>No Role</dc:creator><dc:creator>No Role</dc:creator>",
    ),
    (
        "epub3_duplicate_sorts",
        "3.0",
        r##"<dc:title>T</dc:title><dc:creator id="a">Same Name</dc:creator><meta refines="#a" property="file-as">Name, Same</meta><dc:creator id="b">Same Name</dc:creator><meta refines="#b" property="file-as">Other Sort</meta><dc:creator id="c">X &amp; Same Name</dc:creator><dc:creator id="d">Y</dc:creator><meta refines="#d" property="file-as">Name, Same</meta>"##,
    ),
    (
        "epub2_duplicates",
        "2.0",
        "<dc:title>T</dc:title><dc:creator>No Role</dc:creator><dc:creator>No Role</dc:creator><dc:creator>A &amp; No Role</dc:creator>",
    ),
    (
        "untitled",
        "2.0",
        "<dc:title></dc:title><dc:creator>Someone</dc:creator>",
    ),
];

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn reading_matches_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut mismatches = Vec::new();
    for (name, version, body) in READ_CASES {
        let path = folder.path().join(format!("{name}.epub"));
        build_epub(&path, version, body);

        let ours = epub::read_metadata(&path).expect("LoreForge reads the EPUB");
        let calibre = calibre_reads(&path);

        if ours != calibre {
            mismatches.push(format!(
                "{name}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// Every field set, with values that survive Calibre's reading unchanged.
fn full_metadata() -> BookMetadata {
    BookMetadata {
        title: Some("Dune: Part, One <Special> & More".to_owned()),
        title_sort: Some("Dune Part One".to_owned()),
        authors: vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()],
        author_sort: Some("Herbert, Frank & Herbert, Brian".to_owned()),
        tags: vec!["sf".to_owned(), "classic".to_owned(), "été".to_owned()],
        series: Some(Series {
            name: "Dune".to_owned(),
            index: 1.5,
        }),
        publisher: Some("Ace & Co".to_owned()),
        published: Some("1965-08-02T05:00:00Z".parse().expect("timestamp")),
        languages: vec!["eng".to_owned(), "fra".to_owned()],
        identifiers: BTreeMap::from([
            ("goodreads".to_owned(), "123".to_owned()),
            ("isbn".to_owned(), "9780441013593".to_owned()),
        ]),
        comments: Some("<p>Spice &amp; <b>sand</b></p>".to_owned()),
        rating: Rating::from_half_stars(8),
    }
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn calibre_reads_what_loreforge_writes() {
    let folder = tempfile::tempdir().expect("temp dir");
    let text = folder.path().join("book.txt");
    std::fs::write(&text, "Chapter one\n\nSome text.\n").expect("write text");
    let minimal = BookMetadata {
        title: Some("Plain".to_owned()),
        authors: vec!["Nobody".to_owned()],
        ..BookMetadata::default()
    };
    for version in ["2", "3"] {
        let made_by_calibre = folder.path().join(format!("calibre{version}.epub"));
        let output = Command::new(calibre_tool("ebook-convert"))
            .arg(&text)
            .arg(&made_by_calibre)
            .args(["--epub-version", version])
            .output()
            .expect("ebook-convert runs");
        assert!(output.status.success(), "ebook-convert failed");
        for (label, metadata) in [("full", full_metadata()), ("minimal", minimal.clone())] {
            let path = folder.path().join(format!("epub{version}-{label}.epub"));
            std::fs::copy(&made_by_calibre, &path).expect("copy EPUB");

            epub::write_metadata(&path, &metadata).expect("LoreForge writes the EPUB");

            assert_eq!(calibre_reads(&path), metadata, "EPUB {version}, {label}");
            assert_eq!(epub::read_metadata(&path).expect("reads back"), metadata);
        }
    }
}

#[test]
#[ignore = "needs Calibre and real books: set LOREFORGE_CALIBREDB and LOREFORGE_REAL_BOOKS"]
fn real_epubs_read_and_rewrite_like_calibre() {
    let source = PathBuf::from(
        std::env::var_os("LOREFORGE_REAL_BOOKS").expect("LOREFORGE_REAL_BOOKS names a folder"),
    );
    let folder = tempfile::tempdir().expect("temp dir");
    let mut checked = 0;
    for (number, original) in epubs_below(&source).into_iter().enumerate() {
        let path = folder.path().join(format!("real{number}.epub"));
        std::fs::copy(&original, &path).expect("copy EPUB");

        let ours = epub::read_metadata(&path).expect("LoreForge reads the EPUB");
        assert_eq!(ours, calibre_reads(&path), "{}", original.display());

        epub::write_metadata(&path, &ours).expect("LoreForge rewrites the EPUB");
        assert_eq!(
            calibre_reads(&path),
            ours,
            "rewritten {}",
            original.display()
        );
        assert_eq!(epub::read_metadata(&path).expect("reads back"), ours);
        checked += 1;
    }
    assert!(checked > 0, "no EPUB files below {}", source.display());
}

/// Every `.epub` file below `folder`, sorted.
fn epubs_below(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in std::fs::read_dir(&current).expect("list folder") {
            let path = entry.expect("folder entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("epub"))
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}
