//! DOCX metadata checked against Calibre's `ebook-meta` (opt-in: set `LOREFORGE_CALIBREDB` to
//! `calibredb`; `ebook-meta` and `ebook-convert` are found next to it).
//!
//! As for the other formats, `ebook-meta --to-opf` reports what Calibre read, and LoreForge
//! must read the same: from crafted packages, from what LoreForge wrote, and from real EPUBs
//! converted to DOCX by Calibre.

use std::path::{Path, PathBuf};
use std::process::Command;

use common::docx::{DocxSpec, build_docx};
use common::{calibre_reads, calibre_tool, files_below};
use loreforge_formats::{BookMetadata, Series, docx};

mod common;

/// Probe cases: a name and a package.
fn cases() -> Vec<(&'static str, DocxSpec)> {
    let core = |children: &str| DocxSpec {
        core: Some(children.to_owned()),
        ..DocxSpec::default()
    };
    vec![
        (
            "full",
            DocxSpec {
                app: Some("<Company> Ace  Books </Company>".to_owned()),
                style_language: Some("es-ES".to_owned()),
                ..core(
                    "<dc:title>  Dune   Messiah </dc:title><dc:subject>sub, one</dc:subject>\
                     <dc:subject> two </dc:subject><cp:keywords>k1; k2\u{ff0c}k3 , ,k4\
                     </cp:keywords><cp:keywords>k5</cp:keywords><dc:creator>Frank Herbert \
                     &amp; Brian Herbert</dc:creator><dc:creator>Tom and Jerry</dc:creator>\
                     <dc:description>Line one_x000d_\nLine <b>two</b> tail</dc:description>\
                     <dc:language>fr-FR</dc:language><dc:language>xx</dc:language>\
                     <dc:language>de</dc:language><cp:category>cat</cp:category>",
                )
            },
        ),
        (
            "style_language",
            DocxSpec {
                style_language: Some("de-DE".to_owned()),
                ..core("<dc:title>S</dc:title>")
            },
        ),
        (
            "bad_style_language",
            DocxSpec {
                style_language: Some("zz-ZZ".to_owned()),
                ..core("<dc:title>S2</dc:title><dc:language>  </dc:language>")
            },
        ),
        (
            "custom_path",
            DocxSpec {
                core_path: "meta/props.xml".to_owned(),
                ..core("<dc:title>Custom</dc:title>")
            },
        ),
        (
            "no_relationship",
            DocxSpec {
                core_relationship: false,
                ..core("<dc:title>NoRel</dc:title>")
            },
        ),
        (
            "strict",
            DocxSpec {
                strict: true,
                app: Some("<Company>P</Company>".to_owned()),
                ..core("<dc:title>Strict</dc:title><dc:language>it</dc:language>")
            },
        ),
        (
            "strict_style",
            DocxSpec {
                strict: true,
                style_language: Some("pt-BR".to_owned()),
                ..core("<dc:title>Strict2</dc:title>")
            },
        ),
        (
            "empty",
            DocxSpec {
                app: Some("<Company/>".to_owned()),
                ..core(
                    "<dc:title>   </dc:title><dc:creator> </dc:creator>\
                     <dc:description>  </dc:description>",
                )
            },
        ),
        (
            "nested_title",
            core("<dc:title><x>inner</x>tail</dc:title><dc:creator>Herbert, Frank</dc:creator>"),
        ),
        (
            "names",
            core(
                "<dc:title>T</dc:title><dc:creator>Dr. Martin Luther King Jr.</dc:creator>\
                 <dc:creator>J. R. R. Tolkien</dc:creator><dc:language>English</dc:language>",
            ),
        ),
        (
            "no_core",
            DocxSpec {
                core: None,
                ..DocxSpec::default()
            },
        ),
    ]
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn reading_matches_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut mismatches = Vec::new();
    for (name, spec) in cases() {
        let path = folder.path().join(format!("{name}.docx"));
        std::fs::write(&path, build_docx(&spec)).expect("write DOCX");
        let ours = docx::read_metadata(&path).expect("LoreForge reads the DOCX");
        let calibre = calibre_reads(&path);
        if ours != calibre {
            mismatches.push(format!(
                "{name}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// Every field set, including some DOCX files cannot hold.
fn full_metadata() -> BookMetadata {
    BookMetadata {
        title: Some("Dune: Part One <Special> & More \u{e9}".to_owned()),
        title_sort: Some("Dune Part One".to_owned()),
        authors: vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()],
        author_sort: Some("Herbert, Frank & Herbert, Brian".to_owned()),
        tags: vec![
            "sf".to_owned(),
            "\u{e9}t\u{e9}".to_owned(),
            "a; b".to_owned(),
        ],
        series: Some(Series {
            name: "Dune".to_owned(),
            index: 1.5,
        }),
        publisher: Some("Ace & Co".to_owned()),
        published: Some("1965-08-02T05:00:00Z".parse().expect("timestamp")),
        languages: vec!["fra".to_owned(), "eng".to_owned()],
        identifiers: [("isbn".to_owned(), "9780441013593".to_owned())].into(),
        comments: Some("<p>Spice &amp; <b>sand</b></p>".to_owned()),
        rating: None,
    }
}

/// What a DOCX keeps of `metadata`. The author sort is the one Calibre makes from the authors.
fn kept(metadata: &BookMetadata) -> BookMetadata {
    BookMetadata {
        title: metadata.title.clone(),
        authors: metadata.authors.clone(),
        author_sort: metadata.author_sort.clone(),
        tags: metadata
            .tags
            .iter()
            .map(|tag| tag.replace([',', ';'], "_"))
            .collect(),
        publisher: metadata.publisher.clone(),
        languages: metadata.languages.iter().take(1).cloned().collect(),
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
        authors: vec!["Nobody Special".to_owned()],
        author_sort: Some("Special, Nobody".to_owned()),
        ..BookMetadata::default()
    };
    let starts = cases()
        .into_iter()
        .filter(|(name, _)| matches!(*name, "full" | "strict" | "no_relationship" | "no_core"));
    for (start, spec) in starts {
        for (label, metadata) in [("full", full_metadata()), ("minimal", minimal.clone())] {
            let path = folder.path().join(format!("{start}-{label}.docx"));
            std::fs::write(&path, build_docx(&spec)).expect("write DOCX");

            docx::write_metadata(&path, &metadata).expect("LoreForge writes the DOCX");

            let mut expected = kept(&metadata);
            // A document's default language stands in when the properties name none.
            if expected.languages.is_empty() && start == "full" {
                expected.languages = vec!["spa".to_owned()];
            }
            assert_eq!(calibre_reads(&path), expected, "{start}, {label}");
            assert_eq!(docx::read_metadata(&path).expect("reads back"), expected);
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
        let path = folder.path().join(format!("real{number}.docx"));
        convert(original, &path);
        let name = original.display().to_string();

        let ours = docx::read_metadata(&path).expect("LoreForge reads the book");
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
        docx::write_metadata(&path, &changed).expect("LoreForge rewrites the book");
        let rewritten = calibre_reads(&path);
        if rewritten != changed {
            mismatches.push(format!(
                "rewritten {name}\n  ours:    {changed:?}\n  calibre: {rewritten:?}"
            ));
        }
        assert_eq!(
            docx::read_metadata(&path).expect("reads back"),
            rewritten,
            "{name}"
        );
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
