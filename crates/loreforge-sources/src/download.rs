//! Asking every source at once and combining their answers, as Calibre's "Download metadata"
//! does: each source's matches ranked, matches for the same book merged field by field, and
//! the books ordered by how highly the sources ranked them.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::future::join_all;
use futures_util::stream::FuturesUnordered;
use loreforge_core::library::model::Rating;
use loreforge_formats::BookMetadata;
use loreforge_formats::cover::{Cover, ImageFormat};
use tokio::time::Instant;
use unicode_normalization::UnicodeNormalization;

use crate::google::Google;
use crate::http::HttpClient;
use crate::openlibrary::OpenLibrary;
use crate::query::cleanup_title;
use crate::source::{MetadataSource, Record};
use crate::{Query, SourceError};

/// Settings for downloading, with Calibre's defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOptions {
    /// How long to keep waiting for slower sources once one has answered (Calibre: 30 s).
    pub wait_after_first: Duration,
    /// The reader's language (ISO 639-3); books in other languages rank lower.
    pub language: String,
    /// The most tags a book keeps (Calibre: 20).
    pub max_tags: usize,
    /// Keep every match a source returns without an ISBN, not just its best one.
    pub keep_duplicates: bool,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            wait_after_first: Duration::from_secs(30),
            language: "eng".to_owned(),
            max_tags: 20,
            keep_duplicates: false,
        }
    }
}

/// One book found, combining what one or more sources said about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    metadata: BookMetadata,
    sources: Vec<&'static str>,
    has_cover: bool,
}

impl Candidate {
    /// The combined metadata.
    #[must_use]
    pub const fn metadata(&self) -> &BookMetadata {
        &self.metadata
    }

    /// The names of the sources that found the book, most relevant first.
    #[must_use]
    pub fn sources(&self) -> &[&'static str] {
        &self.sources
    }

    /// Whether any source has a cover for the book.
    #[must_use]
    pub const fn has_cover(&self) -> bool {
        self.has_cover
    }

    /// The metadata, taking it out of the candidate.
    #[must_use]
    pub fn into_metadata(self) -> BookMetadata {
        self.metadata
    }
}

/// What a download found: the books, best first, and the sources that failed.
#[derive(Debug, Default)]
pub struct Identified {
    /// The books found, best first.
    pub candidates: Vec<Candidate>,
    /// Sources that could not answer, and why.
    pub failures: Vec<(&'static str, SourceError)>,
}

/// Downloads metadata and covers from a set of sources.
///
/// # Examples
///
/// ```no_run
/// use loreforge_sources::{MetadataDownloader, Query, ReqwestClient};
///
/// # async fn example() -> Result<(), loreforge_sources::SourceError> {
/// let downloader = MetadataDownloader::new(Box::new(ReqwestClient::new()?));
/// let found = downloader
///     .identify(&Query::new().title("Dune").authors(["Frank Herbert"]))
///     .await;
/// if let Some(best) = found.candidates.first() {
///     println!("{:?}", best.metadata().title);
///     let cover = downloader.download_cover(best).await;
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct MetadataDownloader {
    http: Box<dyn HttpClient>,
    sources: Vec<Box<dyn MetadataSource>>,
    options: DownloadOptions,
}

/// A source's match with its place in that source's ranking.
#[derive(Debug)]
struct Ranked {
    metadata: BookMetadata,
    source: usize,
    has_cover: bool,
    position: usize,
}

/// Matches combined into one book, with the average of their places.
#[derive(Debug)]
struct Merged {
    metadata: BookMetadata,
    sources: Vec<usize>,
    has_cover: bool,
    relevance: f64,
}

impl MetadataDownloader {
    /// A downloader using Google and Open Library over `http`.
    #[must_use]
    pub fn new(http: Box<dyn HttpClient>) -> Self {
        Self::with_sources(http, vec![Box::new(Google), Box::new(OpenLibrary)])
    }

    /// A downloader using `sources` (earlier sources win ties) over `http`.
    #[must_use]
    pub fn with_sources(http: Box<dyn HttpClient>, sources: Vec<Box<dyn MetadataSource>>) -> Self {
        Self {
            http,
            sources,
            options: DownloadOptions::default(),
        }
    }

    /// Use `options` instead of Calibre's defaults.
    #[must_use]
    pub fn options(mut self, options: DownloadOptions) -> Self {
        self.options = options;
        self
    }

    /// The names of the sources, in order.
    #[must_use]
    pub fn source_names(&self) -> Vec<&'static str> {
        self.sources.iter().map(|source| source.name()).collect()
    }

    /// Ask every source that finds metadata about `query` at once, and combine the answers.
    ///
    /// Once one source has answered, slower ones get [`DownloadOptions::wait_after_first`]
    /// more before they are given up. Each source's matches are ranked as Calibre ranks them
    /// (same identifier, a cover, every field filled, the reader's language, the same title,
    /// a longer description, the source's own order). Matches with the same ISBN, or the
    /// same title and authors, are merged: shortest title, publisher and tag list, longest
    /// author list and description, earliest date, every identifier. Books are ordered by
    /// their average place across sources.
    pub async fn identify(&self, query: &Query) -> Identified {
        let mut identified = Identified::default();
        let mut pending: FuturesUnordered<_> = self
            .sources
            .iter()
            .enumerate()
            .filter(|(_, source)| source.identifies())
            .map(|(index, source)| async move {
                (index, source.identify(self.http.as_ref(), query).await)
            })
            .collect();
        let mut deadline: Option<Instant> = None;
        let mut answers: Vec<(usize, Vec<Record>)> = Vec::new();
        loop {
            let next = match deadline {
                None => pending.next().await,
                Some(deadline) => match tokio::time::timeout_at(deadline, pending.next()).await {
                    Ok(next) => next,
                    Err(_elapsed) => {
                        tracing::info!(still_running = pending.len(), "not waiting any longer");
                        break;
                    }
                },
            };
            let Some((index, answer)) = next else { break };
            match answer {
                Ok(records) => {
                    if !records.is_empty() && deadline.is_none() {
                        deadline = Some(Instant::now() + self.options.wait_after_first);
                    }
                    answers.push((index, records));
                }
                Err(error) => identified
                    .failures
                    .push((self.sources[index].name(), error)),
            }
        }
        // Results are combined in source order, whatever order they arrived in.
        answers.sort_by_key(|(index, _)| *index);
        let ranked = answers
            .into_iter()
            .flat_map(|(index, records)| self.rank(index, records, query))
            .collect();
        identified.candidates = self
            .merge(ranked)
            .into_iter()
            .map(|merged| self.finish(merged))
            .collect();
        identified
    }

    /// The best cover any source has for `candidate`: all cover sources are asked at once
    /// with the candidate's identifiers; covers from sources other than Google are preferred
    /// (Calibre ranks Google's last), then larger pictures.
    pub async fn download_cover(&self, candidate: &Candidate) -> Option<Cover> {
        let identifiers = &candidate.metadata.identifiers;
        let downloads = self
            .sources
            .iter()
            .filter(|source| source.has_covers())
            .map(|source| async move {
                let result = source.download_cover(self.http.as_ref(), identifiers).await;
                (source.name(), result)
            });
        let mut covers: Vec<(u8, Reverse<u64>, Cover)> = Vec::new();
        for (name, result) in join_all(downloads).await {
            match result {
                Ok(Some(data)) => {
                    let cover = Cover::new(data);
                    let Some(area) = picture_area(&cover) else {
                        tracing::warn!(source = name, "ignoring a cover that is not a picture");
                        continue;
                    };
                    let priority = if name == "Google" { 2 } else { 1 };
                    covers.push((priority, Reverse(area), cover));
                }
                Ok(None) => {}
                Err(error) => tracing::warn!(source = name, %error, "cover download failed"),
            }
        }
        // A stable sort keeps source order among equals.
        covers.sort_by_key(|&(priority, area, _)| (priority, area));
        covers.into_iter().next().map(|(_, _, cover)| cover)
    }

    /// `records` from source `index`, sorted by relevance to `query`, without repeats of a
    /// title and authors, with their places.
    fn rank(&self, index: usize, records: Vec<Record>, query: &Query) -> Vec<Ranked> {
        let source = &self.sources[index];
        let mut keyed: Vec<(RelevanceKey, Record)> = records
            .into_iter()
            .enumerate()
            .map(|(position, record)| {
                (
                    self.relevance(source.as_ref(), &record, query, position),
                    record,
                )
            })
            .collect();
        keyed.sort_by(|left, right| left.0.cmp(&right.0));
        // A lower-ranked match with exactly the same title and authors as a better one from
        // the same source is dropped, as Calibre does, before places are counted.
        let mut seen: Vec<(Option<String>, Vec<String>)> = Vec::new();
        keyed.retain(|(_, record)| {
            let key = (
                record.metadata().title.clone(),
                record.metadata().authors.clone(),
            );
            let fresh = !seen.contains(&key);
            if fresh {
                seen.push(key);
            }
            fresh
        });
        keyed
            .into_iter()
            .enumerate()
            .map(|(position, (_, record))| Ranked {
                has_cover: record.has_cover(),
                metadata: record.into_metadata(),
                source: index,
                position,
            })
            .collect()
    }

    /// How well `record` answers `query`, for sorting a source's matches.
    fn relevance(
        &self,
        source: &dyn MetadataSource,
        record: &Record,
        query: &Query,
        position: usize,
    ) -> RelevanceKey {
        let metadata = record.metadata();
        let same_identifier = query
            .identifiers()
            .iter()
            .any(|(scheme, value)| metadata.identifiers.get(scheme) == Some(value));
        let cover = source.cover_flags_are_reliable() && record.has_cover();
        let complete = source
            .touched_fields()
            .iter()
            .all(|field| field.is_filled(metadata));
        let foreign = metadata
            .languages
            .first()
            .is_some_and(|language| language != "und" && *language != self.options.language);
        let exact_title = query.title_text().is_some_and(|title| {
            cleanup_title(title) == cleanup_title(metadata.title.as_deref().unwrap_or_default())
        });
        RelevanceKey {
            flags: [
                u8::from(!same_identifier),
                u8::from(!cover),
                u8::from(!complete),
                u8::from(foreign),
                u8::from(!exact_title),
            ],
            comments_band: Reverse(comments_band(metadata.comments.as_deref())),
            position,
        }
    }

    /// Combine ranked matches into books, as Calibre does.
    fn merge(&self, ranked: Vec<Ranked>) -> Vec<Merged> {
        // Matches with an ISBN pool by it, one per source; the rest are kept aside.
        let mut pools: Vec<(String, Vec<Ranked>)> = Vec::new();
        let mut without_isbn: Vec<Ranked> = Vec::new();
        for match_ in ranked {
            let Some(isbn) = match_.metadata.identifiers.get("isbn").cloned() else {
                without_isbn.push(match_);
                continue;
            };
            match pools.iter_mut().find(|(pool_isbn, _)| *pool_isbn == isbn) {
                Some((_, pool)) => {
                    if !pool.iter().any(|member| member.source == match_.source) {
                        pool.push(match_);
                    }
                }
                None => pools.push((isbn, vec![match_])),
            }
        }
        let mut sources_with_isbn: Vec<usize> = Vec::new();
        let mut books: Vec<Merged> = pools
            .into_iter()
            .map(|(_, pool)| {
                sources_with_isbn.extend(pool.iter().map(|member| member.source));
                let relevance = average(pool.iter().map(|member| f64_of(member.position)));
                merged(
                    &pool.into_iter().map(Merged::from).collect::<Vec<_>>(),
                    relevance,
                )
            })
            .collect();
        // A source that found the book by ISBN has its ISBN-less matches dropped; otherwise
        // each source keeps only its best such match.
        without_isbn.sort_by_key(|match_| match_.position);
        let mut seen_sources: Vec<usize> = Vec::new();
        for match_ in without_isbn {
            if sources_with_isbn.contains(&match_.source)
                || (!self.options.keep_duplicates && seen_sources.contains(&match_.source))
            {
                continue;
            }
            seen_sources.push(match_.source);
            books.push(Merged::from(match_));
        }
        // Books with the same title and authors (ignoring case) are one book.
        let mut groups: Vec<(GroupKey, Vec<Merged>)> = Vec::new();
        for book in books {
            let key = (
                book.metadata
                    .title
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase(),
                book.metadata
                    .authors
                    .iter()
                    .map(|author| author.to_lowercase())
                    .collect(),
            );
            match groups.iter_mut().find(|(group_key, _)| *group_key == key) {
                Some((_, group)) => group.push(book),
                None => groups.push((key, vec![book])),
            }
        }
        let mut books: Vec<Merged> = groups
            .into_iter()
            .filter_map(|(_, mut group)| {
                if group.len() == 1 {
                    return group.pop();
                }
                let relevance = average(group.iter().map(|book| book.relevance));
                Some(merged(&group, relevance))
            })
            .collect();
        books.sort_by(|left, right| left.relevance.total_cmp(&right.relevance));
        books
    }

    /// Calibre's last touches on a merged book: text in Unicode NFC, tags capped, and
    /// placeholder dates removed.
    fn finish(&self, merged: Merged) -> Candidate {
        let mut metadata = merged.metadata;
        let nfc = |text: &mut String| *text = text.nfc().collect();
        metadata.title.as_mut().map(nfc);
        metadata.publisher.as_mut().map(nfc);
        metadata.comments.as_mut().map(nfc);
        metadata.authors.iter_mut().for_each(nfc);
        metadata.tags.iter_mut().for_each(nfc);
        metadata.tags.truncate(self.options.max_tags);
        if metadata.published.is_some_and(|date| utc_year(date) <= 101) {
            metadata.published = None;
        }
        Candidate {
            metadata,
            sources: merged
                .sources
                .iter()
                .map(|&index| self.sources[index].name())
                .collect(),
            has_cover: merged.has_cover,
        }
    }
}

impl From<Ranked> for Merged {
    fn from(ranked: Ranked) -> Self {
        Self {
            metadata: ranked.metadata,
            sources: vec![ranked.source],
            has_cover: ranked.has_cover,
            relevance: f64_of(ranked.position),
        }
    }
}

/// How Calibre ranks a source's matches; smaller is better, compared field by field.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct RelevanceKey {
    /// Each 0 when true, 1 when not: same identifier as asked, cover, every field filled, in
    /// the reader's language (or unlabelled), the same title as asked.
    flags: [u8; 5],
    /// The description's length band, longer first.
    comments_band: Reverse<i64>,
    /// The source's own order.
    position: usize,
}

/// A description's length in bands about 10% wide (the base-1.1 logarithm), -1 for none, so
/// that much longer descriptions rank higher but similar ones tie.
fn comments_band(comments: Option<&str>) -> i64 {
    let length = comments.map_or(0, |comments| comments.chars().count());
    if length == 0 {
        return -1;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the logarithm of a string length is far below i64::MAX"
    )]
    let band = (f64_of(length).ln() / 1.1_f64.ln()).floor() as i64;
    band
}

/// The year of `date` in UTC.
fn utc_year(date: jiff::Timestamp) -> i16 {
    jiff::tz::TimeZone::UTC.to_datetime(date).year()
}

/// A count as a float; counts here are small.
#[expect(
    clippy::cast_precision_loss,
    reason = "counts of matches and characters are small"
)]
fn f64_of(value: usize) -> f64 {
    value as f64
}

/// The mean of `values` (0 for none).
fn average(values: impl Iterator<Item = f64>) -> f64 {
    let (sum, count) = values.fold((0.0, 0_usize), |(sum, count), value| {
        (sum + value, count + 1)
    });
    if count == 0 { 0.0 } else { sum / f64_of(count) }
}

/// A book's lower-case title and authors, which Calibre treats as one book.
type GroupKey = (String, Vec<String>);

/// Books combined field by field, as Calibre's merge does, with `relevance`.
fn merged(books: &[Merged], relevance: f64) -> Merged {
    let records: Vec<&BookMetadata> = books.iter().map(|book| &book.metadata).collect();
    let shortest =
        |values: Vec<String>| values.into_iter().min_by_key(|value| value.chars().count());
    let texts = |pick: fn(&BookMetadata) -> Option<&String>| -> Vec<String> {
        records
            .iter()
            .filter_map(|record| pick(record))
            .filter(|text| !text.is_empty())
            .cloned()
            .collect()
    };
    let title = shortest(texts(|record| record.title.as_ref()));
    let publisher = shortest(texts(|record| record.publisher.as_ref()));
    let comments = texts(|record| record.comments.as_ref())
        .into_iter()
        // `max_by_key` keeps the last of equals; reversing first keeps the first.
        .rev()
        .max_by_key(|text| text.chars().count());
    let language = shortest(
        records
            .iter()
            .filter_map(|record| record.languages.first().cloned())
            .collect(),
    );
    let authors = records
        .iter()
        .map(|record| &record.authors)
        .filter(|authors| authors.iter().any(|author| author != "Unknown"))
        .rev()
        .max_by_key(|authors| authors.len())
        .cloned()
        .unwrap_or_else(|| vec!["Unknown".to_owned()]);
    let tags = records
        .iter()
        .map(|record| &record.tags)
        .filter(|tags| !tags.is_empty())
        .min_by_key(|tags| tags.len())
        .cloned()
        .unwrap_or_default();
    let series = records
        .iter()
        .filter_map(|record| record.series.as_ref())
        .rev()
        .max_by_key(|series| series.name.chars().count())
        .cloned();
    let ratings: Vec<u8> = records
        .iter()
        .filter_map(|record| record.rating.map(Rating::half_stars))
        .filter(|&half_stars| half_stars > 0)
        .collect();
    let rating = (!ratings.is_empty())
        .then(|| {
            // Calibre averages whole stars and rounds to a whole star.
            let stars = average(ratings.iter().map(|&half| f64::from(half) / 2.0)).round();
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "0 to 5"
            )]
            let half_stars = (stars * 2.0) as u8;
            Rating::from_half_stars(half_stars)
        })
        .flatten();
    let earliest = records
        .iter()
        .filter_map(|record| record.published)
        .filter(|&date| utc_year(date) < 3000)
        .min();
    let mut identifiers = BTreeMap::new();
    for record in &records {
        identifiers.extend(record.identifiers.clone());
    }
    let metadata = BookMetadata {
        title: Some(title.unwrap_or_else(|| "Unknown".to_owned())),
        authors,
        tags,
        series,
        publisher,
        published: earliest,
        languages: language.into_iter().collect(),
        identifiers,
        comments,
        rating,
        ..BookMetadata::default()
    };
    let mut sources: Vec<usize> = Vec::new();
    for book in books {
        for &source in &book.sources {
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
    }
    Merged {
        metadata,
        sources,
        has_cover: books.iter().any(|book| book.has_cover),
        relevance,
    }
}

/// A picture's area in pixels, if `cover` is a picture whose size can be read.
fn picture_area(cover: &Cover) -> Option<u64> {
    match cover.format()? {
        ImageFormat::Svg | ImageFormat::Emf => None,
        _ => {
            let size = imagesize::blob_size(cover.data()).ok()?;
            let (width, height) = (
                u64::try_from(size.width).ok()?,
                u64::try_from(size.height).ok()?,
            );
            Some(width * height)
        }
    }
}

#[cfg(test)]
mod tests;
