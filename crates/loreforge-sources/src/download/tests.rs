use std::collections::BTreeMap;
use std::io::Cursor;
use std::time::Duration;

use image::{DynamicImage, RgbImage};
use loreforge_formats::BookMetadata;

use super::*;
use crate::http::BoxFuture;
use crate::http::fake::FakeHttp;
use crate::source::Field;

/// A source answering from a fixed list after `delay`, or failing.
#[derive(Debug)]
struct Canned {
    name: &'static str,
    records: Vec<Record>,
    delay: Duration,
    fails: bool,
    cover: Option<Vec<u8>>,
}

impl Canned {
    fn new(name: &'static str, records: Vec<Record>) -> Self {
        Self {
            name,
            records,
            delay: Duration::ZERO,
            fails: false,
            cover: None,
        }
    }
}

impl MetadataSource for Canned {
    fn name(&self) -> &'static str {
        self.name
    }

    fn identifies(&self) -> bool {
        true
    }

    fn has_covers(&self) -> bool {
        self.cover.is_some()
    }

    fn touched_fields(&self) -> &'static [Field] {
        &[Field::Title, Field::Comments]
    }

    fn identify<'a>(
        &'a self,
        _http: &'a dyn HttpClient,
        _query: &'a Query,
    ) -> BoxFuture<'a, Result<Vec<Record>, SourceError>> {
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            if self.fails {
                return Err(SourceError::Status {
                    url: "https://example.invalid".to_owned(),
                    status: 503,
                });
            }
            Ok(self.records.clone())
        })
    }

    fn download_cover<'a>(
        &'a self,
        _http: &'a dyn HttpClient,
        _identifiers: &'a BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, SourceError>> {
        Box::pin(async move { Ok(self.cover.clone()) })
    }
}

/// A record with `title`, `authors`, an optional ISBN and description.
fn book(title: &str, authors: &[&str], isbn: Option<&str>, comments: Option<&str>) -> Record {
    let mut metadata = BookMetadata {
        title: Some(title.to_owned()),
        authors: authors.iter().map(|&author| author.to_owned()).collect(),
        comments: comments.map(str::to_owned),
        ..BookMetadata::default()
    };
    if let Some(isbn) = isbn {
        metadata
            .identifiers
            .insert("isbn".to_owned(), isbn.to_owned());
    }
    Record::new(metadata, false)
}

fn downloader(sources: Vec<Canned>) -> MetadataDownloader {
    MetadataDownloader::with_sources(
        Box::new(FakeHttp::default()),
        sources
            .into_iter()
            .map(|source| Box::new(source) as Box<dyn MetadataSource>)
            .collect(),
    )
}

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime")
        .block_on(future)
}

fn titles(identified: &Identified) -> Vec<&str> {
    identified
        .candidates
        .iter()
        .map(|candidate| candidate.metadata().title.as_deref().unwrap_or_default())
        .collect()
}

#[test]
fn matches_with_the_same_isbn_merge_field_by_field() {
    let mut first = book(
        "Dune: Deluxe Edition",
        &["Frank Herbert"],
        Some("9780441013593"),
        Some("Short."),
    );
    let mut second = book(
        "Dune",
        &["Frank Herbert", "Someone"],
        Some("9780441013593"),
        Some("A longer description."),
    );
    let early: jiff::Timestamp = "1965-08-01T00:00:00Z".parse().expect("date");
    let late: jiff::Timestamp = "2005-08-02T00:00:00Z".parse().expect("date");
    first = Record::new(
        BookMetadata {
            published: Some(late),
            tags: vec!["a".to_owned(), "b".to_owned()],
            identifiers: BTreeMap::from([
                ("isbn".to_owned(), "9780441013593".to_owned()),
                ("google".to_owned(), "g".to_owned()),
            ]),
            ..first.into_metadata()
        },
        true,
    );
    second = Record::new(
        BookMetadata {
            published: Some(early),
            tags: vec!["c".to_owned()],
            identifiers: BTreeMap::from([
                ("isbn".to_owned(), "9780441013593".to_owned()),
                ("openlibrary".to_owned(), "OL1M".to_owned()),
            ]),
            ..second.into_metadata()
        },
        false,
    );
    let downloader = downloader(vec![
        Canned::new("One", vec![first]),
        Canned::new("Two", vec![second]),
    ]);

    let identified = run(downloader.identify(&Query::new().title("Dune")));

    assert_eq!(identified.candidates.len(), 1);
    let candidate = &identified.candidates[0];
    let metadata = candidate.metadata();
    assert_eq!(metadata.title.as_deref(), Some("Dune"), "shortest title");
    assert_eq!(
        metadata.authors,
        ["Frank Herbert", "Someone"],
        "longest author list"
    );
    assert_eq!(metadata.comments.as_deref(), Some("A longer description."));
    assert_eq!(metadata.tags, ["c"], "fewest tags");
    assert_eq!(metadata.published, Some(early), "earliest date");
    assert_eq!(metadata.identifiers.len(), 3, "every identifier");
    assert_eq!(candidate.sources(), ["One", "Two"]);
    assert!(candidate.has_cover());
}

#[test]
fn matches_without_isbn_merge_by_title_and_authors() {
    let downloader = downloader(vec![
        Canned::new("One", vec![book("Dune", &["Frank Herbert"], None, None)]),
        Canned::new(
            "Two",
            vec![book("DUNE", &["frank herbert"], None, Some("Spice."))],
        ),
    ]);

    let identified = run(downloader.identify(&Query::new().title("Dune")));

    assert_eq!(identified.candidates.len(), 1);
    assert_eq!(
        identified.candidates[0].metadata().comments.as_deref(),
        Some("Spice.")
    );
}

#[test]
fn sources_with_an_isbn_match_drop_their_other_matches() {
    let downloader = downloader(vec![
        Canned::new(
            "One",
            vec![
                book("Dune", &["Frank Herbert"], Some("9780441013593"), None),
                book("Dune Messiah", &["Frank Herbert"], None, None),
            ],
        ),
        Canned::new(
            "Two",
            vec![
                book("Children of Dune", &["Frank Herbert"], None, None),
                book("God Emperor of Dune", &["Frank Herbert"], None, None),
            ],
        ),
    ]);

    let identified = run(downloader.identify(&Query::new()));

    assert_eq!(titles(&identified), ["Dune", "Children of Dune"]);
}

#[test]
fn matches_rank_by_identifier_completeness_and_title() {
    let mut by_id = book("Dune", &["A"], None, None).into_metadata();
    by_id
        .identifiers
        .insert("google".to_owned(), "g".to_owned());
    let records = vec![
        book("Dune", &["B"], None, None),
        book("Other", &["C"], None, Some("A description.")),
        book("Dune", &["D"], None, Some("A description.")),
        Record::new(by_id, false),
    ];
    let downloader = downloader(vec![Canned::new("One", records)]).options(DownloadOptions {
        keep_duplicates: true,
        ..DownloadOptions::default()
    });
    let query = Query::new().title("Dune").identifier("google", "g");

    let identified = run(downloader.identify(&query));

    let authors: Vec<&str> = identified
        .candidates
        .iter()
        .map(|candidate| candidate.metadata().authors[0].as_str())
        .collect();
    // Same identifier first; then complete records (title and description), the exact title
    // before the other; the incomplete one last.
    assert_eq!(authors, ["A", "D", "C", "B"]);
}

#[test]
fn a_source_keeps_only_its_best_match_for_a_title_and_authors() {
    let records = vec![
        book("Dune", &["Frank Herbert"], Some("9780441013593"), None),
        book(
            "Dune",
            &["Frank Herbert"],
            Some("9780425038918"),
            Some("A description."),
        ),
    ];
    let downloader = downloader(vec![Canned::new("One", records)]);

    let identified = run(downloader.identify(&Query::new().title("Dune")));

    assert_eq!(identified.candidates.len(), 1);
    let metadata = identified.candidates[0].metadata();
    assert_eq!(
        metadata.identifiers["isbn"], "9780425038918",
        "the complete record wins whole"
    );
    assert_eq!(metadata.comments.as_deref(), Some("A description."));
}

#[test]
fn failing_sources_are_reported_and_others_kept() {
    let mut broken = Canned::new("Broken", Vec::new());
    broken.fails = true;
    let downloader = downloader(vec![
        broken,
        Canned::new("One", vec![book("Dune", &["A"], None, None)]),
    ]);

    let identified = run(downloader.identify(&Query::new()));

    assert_eq!(titles(&identified), ["Dune"]);
    assert_eq!(identified.failures.len(), 1);
    assert_eq!(identified.failures[0].0, "Broken");
}

#[test]
fn slow_sources_are_given_up_after_the_first_answer() {
    let mut slow = Canned::new("Slow", vec![book("Late", &["A"], None, None)]);
    slow.delay = Duration::from_secs(30);
    let downloader = downloader(vec![
        slow,
        Canned::new("Fast", vec![book("Dune", &["A"], None, None)]),
    ])
    .options(DownloadOptions {
        wait_after_first: Duration::from_millis(20),
        ..DownloadOptions::default()
    });

    let started = std::time::Instant::now();
    let identified = run(downloader.identify(&Query::new()));

    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(titles(&identified), ["Dune"]);
}

#[test]
fn final_touches_normalize_text_and_cap_tags() {
    let mut record = book("Cafe\u{301}", &["A"], None, None).into_metadata();
    record.tags = (0..30).map(|number| number.to_string()).collect();
    record.published = Some("0100-06-01T00:00:00Z".parse().expect("date"));
    let downloader = downloader(vec![Canned::new("One", vec![Record::new(record, false)])]);

    let identified = run(downloader.identify(&Query::new()));

    let metadata = identified.candidates[0].metadata();
    assert_eq!(metadata.title.as_deref(), Some("Caf\u{e9}"));
    assert_eq!(metadata.tags.len(), 20);
    assert_eq!(metadata.published, None);
}

/// A PNG of `width` by `height`.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(RgbImage::new(width, height))
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encodes");
    out.into_inner()
}

#[test]
fn covers_prefer_other_sources_to_google_then_size() {
    let mut google = Canned::new("Google", Vec::new());
    google.cover = Some(png(900, 1200));
    let mut small = Canned::new("Small", Vec::new());
    small.cover = Some(png(100, 150));
    let mut large = Canned::new("Large", Vec::new());
    large.cover = Some(png(300, 450));
    let mut broken = Canned::new("Broken", Vec::new());
    broken.cover = Some(b"not a picture".to_vec());
    let downloader = downloader(vec![google, small, large, broken]);
    let candidate = Candidate {
        metadata: BookMetadata::default(),
        sources: Vec::new(),
        has_cover: true,
    };

    let cover = run(downloader.download_cover(&candidate));

    assert_eq!(cover.map(Cover::into_data), Some(png(300, 450)));
}

#[test]
fn description_bands_group_similar_lengths() {
    assert_eq!(comments_band(None), -1);
    assert_eq!(comments_band(Some("")), -1);
    assert_eq!(
        comments_band(Some(&"x".repeat(100))),
        comments_band(Some(&"x".repeat(105)))
    );
    assert!(comments_band(Some(&"x".repeat(200))) > comments_band(Some(&"x".repeat(100))));
}
