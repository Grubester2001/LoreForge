//! EPUBs rebuilt through a `Publication` checked against Calibre (opt-in: set
//! `LOREFORGE_CALIBREDB` to `calibredb`, whose folder holds `ebook-meta` and `ebook-convert`,
//! and `LOREFORGE_REAL_BOOKS` to a folder of real books, which are only read).
//!
//! Each EPUB is read and written again by LoreForge; Calibre must then read the same metadata
//! from the rebuilt book as from the original and turn both into the same plain text.

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{calibre_reads, calibre_tool, files_below};
use loreforge_formats::epub::{read_publication, write_publication};

mod common;

/// The plain text Calibre's `ebook-convert` makes of the book at `path`.
fn calibre_text(path: &Path) -> String {
    let text_path = path.with_extension("txt");
    let output = Command::new(calibre_tool("ebook-convert"))
        .arg(path)
        .arg(&text_path)
        .output()
        .expect("ebook-convert runs");
    assert!(
        output.status.success(),
        "ebook-convert failed on {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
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
