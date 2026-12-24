//! EPUBs rebuilt through a `Publication` checked against Calibre (opt-in: set
//! `LOREFORGE_CALIBREDB` to `calibredb`, whose folder holds `ebook-meta` and `ebook-convert`,
//! and `LOREFORGE_REAL_BOOKS` to a folder of real books, which are only read).
//!
//! Each EPUB is read and written again by LoreForge; Calibre must then read the same metadata
//! from the rebuilt book as from the original and turn both into the same plain text. Plain
//! text books in each paragraph style (and Markdown) are converted to EPUB by LoreForge and by
//! Calibre, and Calibre must turn both EPUBs into the same paragraphs. Real EPUBs converted by
//! Calibre to AZW3, to joint MOBI/KF8 and to old MOBI 6 are read by LoreForge and written as
//! EPUB, and Calibre must turn that EPUB into the same paragraphs as the Kindle book. Real
//! EPUBs Calibre turns into HTML (an HTMLZ archive, unpacked) are read by LoreForge and written
//! as EPUB, and Calibre must turn that EPUB into the same paragraphs as the HTML.

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{calibre_reads, calibre_tool, files_below};
use loreforge_formats::epub::{read_publication, write_publication};
use loreforge_formats::txt::{self, TextOptions};
use loreforge_formats::{html, mobi};

mod common;

/// The plain text Calibre's `ebook-convert` makes of the book at `path`.
fn calibre_text(path: &Path) -> String {
    let text_path = path.with_extension("txt");
    calibre_convert(path, &text_path, &[]);
    std::fs::read_to_string(&text_path).expect("ebook-convert wrote text")
}

#[test]
#[ignore = "needs Calibre and real books: set LOREFORGE_CALIBREDB and LOREFORGE_REAL_BOOKS"]
fn rebuilt_real_epubs_read_and_convert_like_the_originals() {
    let source = PathBuf::from(
        std::env::var_os("LOREFORGE_REAL_BOOKS").expect("LOREFORGE_REAL_BOOKS names a folder"),
    );
    let folder = tempfile::tempdir().expect("temp dir");
    let mut checked = 0;
    for (number, original) in files_below(&source, "epub").into_iter().enumerate() {
        let copy = folder.path().join(format!("real{number}.epub"));
        let rebuilt = folder.path().join(format!("rebuilt{number}.epub"));
        std::fs::copy(&original, &copy).expect("copy EPUB");

        let publication = read_publication(&copy).expect("LoreForge reads the EPUB");
        write_publication(&publication, &rebuilt).expect("LoreForge writes the EPUB");

        assert_eq!(
            calibre_reads(&rebuilt),
            calibre_reads(&copy),
            "metadata of {}",
            original.display()
        );
        assert_eq!(
            calibre_text(&rebuilt),
            calibre_text(&copy),
            "text of {}",
            original.display()
        );
        checked += 1;
    }
    assert!(checked > 0, "no EPUBs below {}", source.display());
}

/// Convert the book at `source` to `target` with Calibre's `ebook-convert` and `options`.
fn calibre_convert(source: &Path, target: &Path, options: &[&str]) {
    let output = Command::new(calibre_tool("ebook-convert"))
        .arg(source)
        .arg(target)
        .args(options)
        .output()
        .expect("ebook-convert runs");
    assert!(
        output.status.success(),
        "ebook-convert failed on {}: {}",
        source.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "needs Calibre and real books: set LOREFORGE_CALIBREDB and LOREFORGE_REAL_BOOKS"]
fn kindle_books_convert_to_epubs_with_the_same_paragraphs() {
    let source = PathBuf::from(
        std::env::var_os("LOREFORGE_REAL_BOOKS").expect("LOREFORGE_REAL_BOOKS names a folder"),
    );
    let folder = tempfile::tempdir().expect("temp dir");
    let mut checked = 0;
    for (number, original) in files_below(&source, "epub").into_iter().enumerate() {
        let copy = folder.path().join(format!("real{number}.epub"));
        std::fs::copy(&original, &copy).expect("copy EPUB");
        let kindle_books = [
            (format!("kindle{number}.azw3"), &[][..]),
            (
                format!("joint{number}.mobi"),
                &["--mobi-file-type", "both"][..],
            ),
            (
                format!("old{number}.mobi"),
                &["--mobi-file-type", "old"][..],
            ),
        ];
        for (name, options) in kindle_books {
            let kindle = folder.path().join(name);
            let rebuilt = kindle.with_extension("rebuilt.epub");
            calibre_convert(&copy, &kindle, options);

            let publication = mobi::read_publication(&kindle).expect("LoreForge reads the book");
            write_publication(&publication, &rebuilt).expect("LoreForge writes the EPUB");

            assert_eq!(
                paragraphs_of(&calibre_text(&rebuilt)),
                paragraphs_of(&calibre_text(&kindle)),
                "text of {} via {}",
                original.display(),
                kindle.display()
            );
            checked += 1;
        }
    }
    assert!(checked > 0, "no EPUBs below {}", source.display());
}

/// The paragraphs of Calibre's plain text output (separated by blank lines; Calibre writes the
/// system's line breaks), each with its white space collapsed.
fn paragraphs_of(text: &str) -> Vec<String> {
    text.replace("\r\n", "\n")
        .split("\n\n")
        .map(|paragraph| paragraph.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|paragraph| !paragraph.is_empty())
        .collect()
}

/// `text` wrapped at 70 characters.
fn wrap(text: &str) -> String {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().expect("a line");
        if !line.is_empty() && line.len() + 1 + word.len() > 70 {
            lines.push(word.to_owned());
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines.join("\n")
}

/// Plain text books in each style Calibre detects, and one in Markdown: `(name, text)`.
fn text_books() -> Vec<(&'static str, String)> {
    let words = [
        "The", "river", "ran", "past", "old", "stones", "while", "birds", "argued",
    ];
    let paragraphs: Vec<String> = (0..30)
        .map(|number| {
            let count = 25 + (number * 11) % 50;
            let text: Vec<&str> = (0..count)
                .map(|index| words[(index * 5 + number) % words.len()])
                .collect();
            format!(
                "{} \"Quoted,\" said *someone*... it's done.",
                text.join(" ")
            )
        })
        .collect();
    let joined = |separator: &str, shape: &dyn Fn(&String) -> String| {
        paragraphs
            .iter()
            .map(shape)
            .collect::<Vec<_>>()
            .join(separator)
            + "\n"
    };
    let mut chapters = String::from("Chapter 1\n\n");
    for (number, paragraph) in paragraphs.iter().enumerate() {
        // Calibre reads `* * *` as italics around a space; LoreForge keeps it as a scene break.
        if number == 10 {
            chapters.push_str("***\n\n");
        }
        if number == 20 {
            chapters.push_str("CHAPTER TWO\n\n");
        }
        chapters.push_str(&wrap(paragraph));
        chapters.push_str("\n\n");
    }
    let markdown = format!(
        "# Title\n\nSee [one](http://a.org) and [two](http://b.org).\n\n## Part\n\n{}\n\n\
         ## Another\n\n- a list\n- of items\n\n**Bold** and `code` [three](http://c.org).\n",
        paragraphs[..3].join("\n\n")
    );
    vec![
        ("block", joined("\n\n", &|paragraph| wrap(paragraph))),
        ("single", joined("\n", &String::clone)),
        (
            "print",
            joined("\n", &|paragraph| format!("    {}", wrap(paragraph))),
        ),
        ("chapters", chapters),
        ("markdown", markdown),
    ]
}

#[test]
#[ignore = "needs Calibre and real books: set LOREFORGE_CALIBREDB and LOREFORGE_REAL_BOOKS"]
fn html_books_convert_to_epubs_with_the_same_paragraphs() {
    let source = PathBuf::from(
        std::env::var_os("LOREFORGE_REAL_BOOKS").expect("LOREFORGE_REAL_BOOKS names a folder"),
    );
    let folder = tempfile::tempdir().expect("temp dir");
    let mut checked = 0;
    for (number, original) in files_below(&source, "epub").into_iter().enumerate() {
        let copy = folder.path().join(format!("real{number}.epub"));
        std::fs::copy(&original, &copy).expect("copy EPUB");
        let htmlz = folder.path().join(format!("real{number}.htmlz"));
        calibre_convert(&copy, &htmlz, &[]);
        let site = folder.path().join(format!("site{number}"));
        let archive = std::fs::File::open(&htmlz).expect("open HTMLZ");
        zip::ZipArchive::new(archive)
            .expect("read HTMLZ")
            .extract(&site)
            .expect("unpack HTMLZ");
        let index = site.join("index.html");
        let rebuilt = folder.path().join(format!("rebuilt{number}.epub"));

        let publication = html::read_publication(&index).expect("LoreForge reads the HTML");
        write_publication(&publication, &rebuilt).expect("LoreForge writes the EPUB");

        assert_eq!(
            paragraphs_of(&calibre_text(&rebuilt)),
            paragraphs_of(&calibre_text(&index)),
            "text of {} as HTML",
            original.display()
        );
        checked += 1;
    }
    assert!(checked > 0, "no EPUBs below {}", source.display());
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn text_books_convert_to_the_same_paragraphs_as_with_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    for (name, text) in text_books() {
        let source = folder.path().join(format!("{name}.txt"));
        std::fs::write(&source, &text).expect("write text");
        let ours = folder.path().join(format!("{name}-ours.epub"));
        let theirs = folder.path().join(format!("{name}-calibre.epub"));

        let publication =
            txt::read_publication(&source, &TextOptions::default()).expect("LoreForge reads it");
        write_publication(&publication, &ours).expect("LoreForge writes the EPUB");
        let output = Command::new(calibre_tool("ebook-convert"))
            .arg(&source)
            .arg(&theirs)
            .output()
            .expect("ebook-convert runs");
        assert!(output.status.success(), "ebook-convert failed on {name}");

        let (ours, theirs) = (
            paragraphs_of(&calibre_text(&ours)),
            paragraphs_of(&calibre_text(&theirs)),
        );
        let first_difference = ours
            .iter()
            .zip(&theirs)
            .position(|(ours, theirs)| ours != theirs);
        assert!(
            first_difference.is_none() && ours.len() == theirs.len(),
            "{name}: paragraph {first_difference:?} of {} and {}: {:?} / {:?}",
            ours.len(),
            theirs.len(),
            first_difference.map(|at| &ours[at]),
            first_difference.map(|at| &theirs[at]),
        );
    }
}
