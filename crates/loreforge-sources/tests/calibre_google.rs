//! The Google source checked against Calibre's own, live (opt-in: needs the network, and
//! `LOREFORGE_CALIBREDB` set to `calibredb`; `fetch-ebook-metadata` is found next to it):
//!
//! ```sh
//! LOREFORGE_CALIBREDB="C:/Program Files/Calibre2/calibredb.exe" \
//!     cargo test -p loreforge-sources --test calibre_google -- --ignored
//! ```
//!
//! For each query, the best book LoreForge finds with only its Google source must match the
//! one `fetch-ebook-metadata --allowed-plugin Google` prints: title, authors, publisher, date,
//! tags, languages, ISBN, Google id and description.

use std::path::PathBuf;
use std::process::Command;

use loreforge_formats::{BookMetadata, ReadContext};
use loreforge_sources::google::Google;
use loreforge_sources::{MetadataDownloader, Query, ReqwestClient};

/// `fetch-ebook-metadata`, found next to `calibredb`.
fn fetch_ebook_metadata() -> PathBuf {
    let calibredb = PathBuf::from(
        std::env::var_os("LOREFORGE_CALIBREDB").expect("LOREFORGE_CALIBREDB points at calibredb"),
    );
    let mut tool = calibredb.with_file_name("fetch-ebook-metadata");
    if let Some(extension) = calibredb.extension() {
        tool.set_extension(extension);
    }
    tool
}

/// Queries: by ISBN, and by title and author in English and other scripts.
const QUERIES: &[(&str, &str, &str)] = &[
    ("", "", "9780441013593"),
    ("", "", "9780547928227"),
    ("", "", "9780316769488"),
    ("The Left Hand of Darkness", "Ursula K. Le Guin", ""),
    ("Pride and Prejudice", "Jane Austen", ""),
    ("Война и мир", "Лев Толстой", ""),
    ("The Name of the Wind", "Patrick Rothfuss", ""),
];

/// What Calibre's Google source gives for the query, read from the OPF it prints.
fn calibre_answer(title: &str, author: &str, isbn: &str) -> Option<BookMetadata> {
    let mut command = Command::new(fetch_ebook_metadata());
    command.args(["--allowed-plugin", "Google", "--opf"]);
    for (flag, value) in [("--title", title), ("--authors", author), ("--isbn", isbn)] {
        if !value.is_empty() {
            command.args([flag, value]);
        }
    }
    let output = command.output().expect("fetch-ebook-metadata runs");
    if !output.status.success() {
        return None;
    }
    let opf = String::from_utf8(output.stdout).expect("UTF-8 OPF");
    Some(loreforge_formats::opf::read_metadata(&opf, &ReadContext::now()).expect("valid OPF"))
}

/// The fields compared, as text.
fn summary(metadata: &BookMetadata) -> Vec<String> {
    let identifier = |scheme: &str| {
        metadata
            .identifiers
            .get(scheme)
            .cloned()
            .unwrap_or_default()
    };
    vec![
        format!("title: {:?}", metadata.title),
        format!("authors: {:?}", metadata.authors),
        format!("publisher: {:?}", metadata.publisher),
        format!(
            "date: {:?}",
            metadata
                .published
                .map(|date| date.to_string()[..10].to_owned())
        ),
        format!("tags: {:?}", metadata.tags),
        format!("languages: {:?}", metadata.languages),
        format!("isbn: {}", identifier("isbn")),
        format!("google: {}", identifier("google")),
        format!("comments: {:?}", metadata.comments),
    ]
}

#[test]
#[ignore = "needs Calibre and the network: set LOREFORGE_CALIBREDB"]
fn google_matches_calibre() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let downloader = MetadataDownloader::with_sources(
        Box::new(ReqwestClient::new().expect("HTTP client")),
        vec![Box::new(Google)],
    );
    let mut found = Vec::new();
    for &(title, author, isbn) in QUERIES {
        let query = Query::new()
            .title(title)
            .authors([author])
            .identifier("isbn", isbn);
        let ours = runtime
            .block_on(downloader.identify(&query))
            .candidates
            .into_iter()
            .next()
            .map(|candidate| summary(candidate.metadata()));
        let calibre = calibre_answer(title, author, isbn).map(|metadata| summary(&metadata));
        match (ours, calibre) {
            (Some(ours), Some(calibre)) => {
                for (ours, calibre) in ours.iter().zip(&calibre) {
                    if ours != calibre {
                        found.push(format!(
                            "{title}{isbn}: LoreForge {ours} / Calibre {calibre}"
                        ));
                    }
                }
            }
            (None, None) => {}
            (ours, calibre) => found.push(format!(
                "{title}{isbn}: LoreForge found {}, Calibre found {}",
                ours.is_some(),
                calibre.is_some()
            )),
        }
    }
    assert!(
        found.is_empty(),
        "{} differences:\n{}",
        found.len(),
        found.join("\n")
    );
}
