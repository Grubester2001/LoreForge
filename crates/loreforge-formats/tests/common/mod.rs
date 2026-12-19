//! Helpers shared by the tests that compare LoreForge with a real Calibre installation.
//!
//! Each test binary includes this module with `mod common;`, so not every helper is used by
//! every binary.
#![allow(dead_code)]

pub mod docx;
pub mod mobi;
pub mod pdf;
pub mod rar;

use std::path::{Path, PathBuf};
use std::process::Command;

use loreforge_formats::opf::read_metadata;
use loreforge_formats::{BookMetadata, ReadContext};

/// A Calibre program next to `calibredb`, e.g. `ebook-meta`.
pub fn calibre_tool(name: &str) -> PathBuf {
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
pub fn calibre_reads(path: &Path) -> BookMetadata {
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
    // Without a language Calibre writes `en` as a placeholder; its summary on standard output
    // lists languages only when the book has some.
    let has_languages = String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.starts_with("Languages"));
    let opf: String = opf
        .lines()
        .filter(|line| {
            let line = line.trim();
            // 0101-01-01 is Calibre's "undefined date".
            (has_languages || line != "<dc:language>en</dc:language>")
                && !line.starts_with("<dc:date>0101-01-01")
                && !line.ends_with("opf:file-as=\"Unknown\">Unknown</dc:creator>")
        })
        .map(|line| line.replace(" opf:file-as=\"Unknown\"", "") + "\n")
        .collect();
    let mut metadata = read_metadata(&opf, &ReadContext::now()).expect("Calibre's OPF parses");
    // Without a title Calibre uses the file name, for most formats with underscores as spaces.
    let stem = path.file_stem().map(|stem| stem.to_string_lossy());
    let is_file_name = |title: &str| {
        stem.as_deref()
            .is_some_and(|stem| title == stem || title == stem.replace('_', " "))
    };
    if metadata.title.as_deref().is_some_and(is_file_name) {
        metadata.title = None;
    }
    metadata
}

/// Every file below `folder` with `extension` (any case), sorted.
pub fn files_below(folder: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in std::fs::read_dir(&current).expect("list folder") {
            let path = entry.expect("folder entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path
                .extension()
                .is_some_and(|found_extension| found_extension.eq_ignore_ascii_case(extension))
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The cover Calibre's `ebook-meta --get-cover` saves for the book at `path`, if it finds one.
pub fn calibre_cover(path: &Path) -> Option<Vec<u8>> {
    let cover_path = path.with_extension("calibre-cover");
    // A cover left by an earlier run must not be mistaken for this one.
    let _ = std::fs::remove_file(&cover_path);
    let output = Command::new(calibre_tool("ebook-meta"))
        .arg(path)
        .arg("--get-cover")
        .arg(&cover_path)
        .output()
        .expect("ebook-meta runs");
    assert!(
        output.status.success(),
        "ebook-meta failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::read(&cover_path).ok()
}
