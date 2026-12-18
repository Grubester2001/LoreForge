//! MOBI and AZW3 metadata checked against Calibre's `ebook-meta` (opt-in: set
//! `LOREFORGE_CALIBREDB` to `calibredb`; `ebook-meta` and `ebook-convert` are found next to it).
//!
//! As for EPUB, `ebook-meta --to-opf` reports what Calibre read, and LoreForge must read the
//! same. `LOREFORGE_REAL_BOOKS` adds real books: every EPUB in the folder is converted by
//! Calibre to MOBI, AZW3 and a joint MOBI/KF8 file, which are then read and rewritten. The
//! originals are never written.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::mobi::{MobiSpec, build_mobi};
use common::{calibre_reads, calibre_tool, files_below};
use loreforge_formats::{BookMetadata, Series, mobi};

mod common;

fn exth(records: &[(u32, &[u8])]) -> Vec<(u32, Vec<u8>)> {
    records
        .iter()
        .map(|&(kind, content)| (kind, content.to_vec()))
        .collect()
}

/// The file most probe cases start from: German, because Calibre reports English as `en`,
/// which `calibre_reads` takes for its placeholder.
fn base() -> MobiSpec {
    MobiSpec {
        locale: 0x0407,
        ..MobiSpec::default()
    }
}

/// [`base`] with these EXTH records.
fn with(records: &[(u32, &[u8])]) -> MobiSpec {
    MobiSpec {
        exth: Some(exth(records)),
        ..base()
    }
}

/// Probe cases: a name and the file to build.
fn read_cases() -> Vec<(&'static str, MobiSpec)> {
    let mut cases = header_cases();
    cases.extend(exth_cases());
    cases
}

/// Cases about the MOBI header: encodings, locales, a missing EXTH block.
fn header_cases() -> Vec<(&'static str, MobiSpec)> {
    vec![
        (
            "full",
            with(&[
                (100, b"Herbert, Frank"),
                (100, b" Brian Herbert "),
                (101, b"Ace"),
                (103, b" <p>Spice &amp; sand</p> "),
                (104, b"978-0-441-01359-3"),
                (105, b"sf; classic"),
                (106, b"1965-08-01T00:00:00+00:00"),
                (113, b"B00ASIN"),
                (503, b"Dune"),
                (524, b"en-US"),
            ]),
        ),
        ("header_title", with(&[(100, b"Ann Author")])),
        (
            "windows_1252",
            MobiSpec {
                code_page: 1252,
                title: b"Caf\xe9 \x93q\x94 \x81".to_vec(),
                exth: Some(exth(&[(100, b"Jos\xe9"), (105, b"\xe9t\xe9")])),
                ..base()
            },
        ),
        (
            "locale_german",
            MobiSpec {
                locale: 0x0407,
                ..base()
            },
        ),
        (
            "locale_unknown",
            MobiSpec {
                locale: 0,
                ..base()
            },
        ),
        (
            "locale_sorbian",
            MobiSpec {
                locale: 46,
                ..base()
            },
        ),
        (
            "locale_serbian",
            MobiSpec {
                locale: 0x0c1a,
                ..base()
            },
        ),
        (
            "no_exth",
            MobiSpec {
                exth: None,
                ..base()
            },
        ),
        (
            "header_0xe4",
            MobiSpec {
                header_length: 0xe4,
                exth: Some(exth(&[(100, b"Short Header")])),
                ..base()
            },
        ),
    ]
}

/// Cases about EXTH records.
fn exth_cases() -> Vec<(&'static str, MobiSpec)> {
    vec![
        ("language_name", with(&[(524, b"English")])),
        ("language_bogus", with(&[(524, b"zz")])),
        ("language_three", with(&[(524, b"deu")])),
        ("tags_empty", with(&[(105, b"a;;b; ;a"), (105, b"c; a")])),
        ("sample", with(&[(105, b"x"), (501, b"EBSP")])),
        (
            "title_entities",
            with(&[(503, b"A &eacute; &#150; &#8212; &bogus; &amp;amp; B")]),
        ),
        ("title_spaces", with(&[(503, b"  Spaced   Title  ")])),
        ("title_controls", with(&[(503, b"Bell\x07 Tab\tEnd")])),
        ("title_empty", with(&[(503, b"")])),
        (
            "authors_inverted",
            with(&[
                (100, b"Smith, John"),
                (100, b"Herbert, Frank"),
                (100, b"Plain Name"),
                (100, b"A, B, C"),
                (100, b"Doe ,  Jane"),
            ]),
        ),
        ("author_empty", with(&[(100, b""), (100, b"Real")])),
        ("publisher_unknown", with(&[(101, b"Unknown")])),
        ("isbn_invalid", with(&[(104, b"1234567890")])),
        (
            "isbn_source",
            with(&[(112, b"urn:isbn:9780441013593"), (104, b"0441013597")]),
        ),
        ("isbn_source_only", with(&[(112, b" URN:ISBN:0441013597 ")])),
        ("asin_comma", with(&[(113, b" a,b ")])),
        ("dates_local", with(&[(106, b"2010-06-02 23:00:00-05:00")])),
        ("dates_naive", with(&[(106, b"2011-03-04T05:06:07")])),
        ("dates_year", with(&[(106, b"2011")])),
        (
            "dates_garbage",
            with(&[(106, b"2011-02-03"), (106, b"garbage")]),
        ),
    ]
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn reading_matches_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut mismatches = Vec::new();
    for (name, spec) in read_cases() {
        let path = folder.path().join(format!("{name}.mobi"));
        std::fs::write(&path, build_mobi(&spec)).expect("write MOBI");

        let ours = mobi::read_metadata(&path).expect("LoreForge reads the MOBI");
        let calibre = calibre_reads(&path);

        if ours != calibre {
            mismatches.push(format!(
                "{name}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// Every field set, including some MOBI files cannot hold.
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
        identifiers: BTreeMap::from([
            ("goodreads".to_owned(), "123".to_owned()),
            ("isbn".to_owned(), "9780441013593".to_owned()),
            ("mobi-asin".to_owned(), "B000ASIN00".to_owned()),
        ]),
        comments: Some("<p>Spice &amp; <b>sand</b></p>".to_owned()),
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
        ("plain", MobiSpec::default()),
        (
            "joint",
            MobiSpec {
                kf8: true,
                header_length: 0x108,
                exth: Some(exth(&[(100, b"Old"), (204, b"\0\0\0\xc9"), (524, b"de")])),
                ..MobiSpec::default()
            },
        ),
        (
            "cp1252",
            MobiSpec {
                code_page: 1252,
                header_length: 0xe4,
                exth: None,
                ..MobiSpec::default()
            },
        ),
    ];
    for (start, spec) in starts {
        for (label, metadata) in [("full", full_metadata()), ("minimal", minimal.clone())] {
            let path = folder.path().join(format!("{start}-{label}.mobi"));
            std::fs::write(&path, build_mobi(&spec)).expect("write MOBI");

            mobi::write_metadata(&path, &metadata).expect("LoreForge writes the MOBI");

            let expected = kept(&metadata);
            assert_eq!(calibre_reads(&path), expected, "{start}, {label}");
            assert_eq!(mobi::read_metadata(&path).expect("reads back"), expected);
        }
    }
}

/// Convert `source` with `ebook-convert` to `target`, with extra options.
fn convert(source: &Path, target: &Path, options: &[&str]) {
    let output = Command::new(calibre_tool("ebook-convert"))
        .arg(source)
        .arg(target)
        .args(options)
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
    let originals = files_below(&source, "epub");
    let kinds: [(&str, &[&str]); 3] = [
        ("mobi", &[]),
        ("azw3", &[]),
        ("joint.mobi", &["--mobi-file-type", "both"]),
    ];
    for (number, original) in originals.iter().enumerate() {
        for (extension, options) in kinds {
            let path = folder.path().join(format!("real{number}.{extension}"));
            convert(original, &path, options);
            let name = format!("{} as {extension}", original.display());

            let ours = mobi::read_metadata(&path).expect("LoreForge reads the book");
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
            mobi::write_metadata(&path, &changed).expect("LoreForge rewrites the book");
            let rewritten = calibre_reads(&path);
            // Calibre's own reading inverts "Last, First" names and keeps the sort it implies.
            let expected = BookMetadata {
                author_sort: rewritten.author_sort.clone(),
                ..changed.clone()
            };
            if rewritten != expected {
                mismatches.push(format!(
                    "rewritten {name}\n  ours:    {expected:?}\n  calibre: {rewritten:?}"
                ));
            }
            assert_eq!(
                mobi::read_metadata(&path).expect("reads back"),
                rewritten,
                "{name}"
            );
        }
    }
    assert!(
        !originals.is_empty(),
        "no EPUB files below {}",
        source.display()
    );
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
