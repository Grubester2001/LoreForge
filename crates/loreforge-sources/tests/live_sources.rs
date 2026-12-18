//! Live checks of the built-in sources against the real services (opt-in: needs the
//! network):
//!
//! ```sh
//! cargo test -p loreforge-sources --test live_sources -- --ignored
//! ```

use loreforge_formats::cover::ImageFormat;
use loreforge_sources::openlibrary::OpenLibrary;
use loreforge_sources::{MetadataDownloader, Query, ReqwestClient};

fn client() -> ReqwestClient {
    ReqwestClient::new().expect("HTTP client")
}

#[test]
#[ignore = "needs the network"]
fn open_library_finds_a_book_and_its_cover() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let downloader =
        MetadataDownloader::with_sources(Box::new(client()), vec![Box::new(OpenLibrary)]);

    let found =
        runtime.block_on(downloader.identify(&Query::new().identifier("isbn", "9780441013593")));

    assert!(found.failures.is_empty(), "{:?}", found.failures);
    let best = found.candidates.first().expect("a match");
    assert_eq!(best.metadata().title.as_deref(), Some("Dune"));
    assert_eq!(best.metadata().authors, ["Frank Herbert"]);
    assert_eq!(
        best.metadata().identifiers.get("isbn").map(String::as_str),
        Some("9780441013593")
    );
    assert!(best.metadata().identifiers.contains_key("openlibrary"));
    let cover = runtime
        .block_on(downloader.download_cover(best))
        .expect("a cover");
    assert_eq!(cover.format(), Some(ImageFormat::Jpeg));
}

#[test]
#[ignore = "needs the network"]
fn all_sources_together_find_and_merge_a_book() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let downloader = MetadataDownloader::new(Box::new(client()));
    let query = Query::new()
        .title("The Left Hand of Darkness")
        .authors(["Ursula K. Le Guin"]);

    let found = runtime.block_on(downloader.identify(&query));

    assert!(found.failures.is_empty(), "{:?}", found.failures);
    let best = found.candidates.first().expect("a match");
    assert_eq!(
        best.metadata().title.as_deref(),
        Some("The Left Hand of Darkness")
    );
    assert!(
        found
            .candidates
            .iter()
            .any(|candidate| candidate.sources().contains(&"Open Library"))
    );
    assert!(
        found
            .candidates
            .iter()
            .any(|candidate| candidate.sources().contains(&"Google"))
    );
    let cover = runtime
        .block_on(downloader.download_cover(best))
        .expect("a cover");
    assert!(cover.format().is_some());
}
