//! Benchmarks for metadata download without the network: a Google search answering 20 matches
//! (each with its own details entry) and an Open Library search answering 5 works (each with a
//! description), parsed, ranked and merged; and title case on a long title.
//!
//! Run with `cargo bench -p loreforge-sources --bench download`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use loreforge_sources::text::titlecase;
use loreforge_sources::{BoxFuture, HttpClient, MetadataDownloader, Query, Response, SourceError};

/// Answers from memory.
#[derive(Debug, Default)]
struct MemoryHttp {
    answers: HashMap<String, Vec<u8>>,
}

impl HttpClient for MemoryHttp {
    fn get<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Response, SourceError>> {
        let response = self.answers.get(url).map_or_else(
            || Response::new(404, Vec::new()),
            |body| Response::new(200, body.clone()),
        );
        Box::pin(async move { Ok(response) })
    }
}

/// A Google search answer with 20 entries, each with a details entry, and an Open Library
/// search answer with 5 works, each with a description, all of one ISBN so that they merge.
fn answers() -> MemoryHttp {
    let mut http = MemoryHttp::default();
    let description = "A long description of the book.".repeat(40);
    let mut feed = String::from(
        "<?xml version='1.0'?><feed xmlns='http://www.w3.org/2005/Atom' \
         xmlns:dc='http://purl.org/dc/terms'>",
    );
    for number in 0..20 {
        let id = format!("volume{number}");
        let link = format!("https://www.google.com/books/feeds/volumes/{id}");
        let _ = write!(
            feed,
            "<entry><id>{link}</id><link rel='self' href='{link}'/>\
             <dc:creator>Frank Herbert</dc:creator><dc:title>Dune {number}</dc:title></entry>"
        );
        let details = format!(
            "<?xml version='1.0'?><entry xmlns='http://www.w3.org/2005/Atom' \
             xmlns:dc='http://purl.org/dc/terms'><dc:date>2005-08-02</dc:date>\
             <dc:description>{description}</dc:description>\
             <dc:identifier>ISBN:9780441013593</dc:identifier><dc:language>en</dc:language>\
             <dc:publisher>Penguin</dc:publisher>\
             <dc:subject>Fiction / Science Fiction / Space Opera</dc:subject></entry>"
        );
        http.answers.insert(link, details.into_bytes());
    }
    feed.push_str("</feed>");
    let google = "https://books.google.com/books/feeds/volumes?q=intitle%3ADune%2Binauthor%3AFrank+\
        inauthor%3AHerbert&max-results=20&start-index=1&min-viewability=none";
    http.answers.insert(google.to_owned(), feed.into_bytes());

    let works: Vec<String> = (0..5)
        .map(|number| {
            format!(
                r#"{{"key": "/works/OL{number}W", "title": "Dune", "author_name": ["Frank Herbert"],
                "subject": ["Science fiction", "Ecology"], "editions": {{"docs": [{{
                "key": "/books/OL{number}M", "isbn": ["0441013597"], "publisher": ["Ace"],
                "publish_date": ["August 2, 2005"], "language": ["eng"]}}]}}}}"#
            )
        })
        .collect();
    let search = format!(r#"{{"docs": [{}]}}"#, works.join(","));
    let open_library = String::from(
        "https://openlibrary.org/search.json?title=Dune&author=Frank+Herbert&fields=key%2Ctitle%2C\
         subtitle%2Cauthor_name%2Csubject%2Ceditions%2Ceditions.key%2Ceditions.title%2C\
         editions.subtitle%2Ceditions.isbn%2Ceditions.publisher%2Ceditions.publish_date%2C\
         editions.language%2Ceditions.cover_i&limit=5",
    );
    http.answers.insert(open_library, search.into_bytes());
    for number in 0..5 {
        http.answers.insert(
            format!("https://openlibrary.org/works/OL{number}W.json"),
            format!(r#"{{"description": "{description}"}}"#).into_bytes(),
        );
    }
    http
}

fn download_benchmarks(criterion: &mut Criterion) {
    let query = Query::new().title("Dune").authors(["Frank Herbert"]);
    let downloader = MetadataDownloader::new(Box::new(answers()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let found = runtime.block_on(downloader.identify(&query));
    assert!(found.failures.is_empty(), "{:?}", found.failures);
    assert!(
        !found.candidates.is_empty(),
        "the recorded answers were understood"
    );
    criterion.bench_function("identify_25_matches_2_sources", |bench| {
        bench.iter(|| runtime.block_on(downloader.identify(black_box(&query))));
    });
    criterion.bench_function("titlecase_long_title", |bench| {
        let title = "the history of the decline and fall of the roman empire: volume the first";
        bench.iter(|| titlecase(black_box(title)));
    });
}

criterion_group!(benches, download_benchmarks);
criterion_main!(benches);
