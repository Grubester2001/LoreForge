//! Google Books, read the way Calibre's "Google" source reads it: the Books data feed searched
//! by ISBN or by title and author words, each match's own entry fetched for its details.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use jiff::tz::TimeZone;
use loreforge_formats::BookMetadata;
use loreforge_formats::tree::{Element, parse_root};
use loreforge_formats::values::{check_isbn, language_code};
use md5::{Digest, Md5};
use url::form_urlencoded;

use crate::http::{BoxFuture, HttpClient};
use crate::query::{author_tokens, title_tokens};
use crate::source::{Field, MetadataSource, Record};
use crate::text::{clean_downloaded, paragraphs_from_run_on_sentences};
use crate::{Query, SourceError};

/// The source's name.
const NAME: &str = "Google";
/// Where the feed is searched.
const SEARCH_URL: &str = "https://books.google.com/books/feeds/volumes?";
/// Where one volume's entry is fetched, followed by its Google id.
const VOLUME_URL: &str = "https://www.google.com/books/feeds/volumes/";
/// A volume's front cover, before its Google id.
const COVER_URL: &str = "https://books.google.com/books?id=";
/// The zoom levels tried for a cover, largest first.
const COVER_ZOOMS: [u8; 2] = [0, 1];
/// MD5 digests of the "image not available" pictures Google sends instead of a cover.
const PLACEHOLDER_COVERS: [&str; 2] = [
    "0de4383ebad0adad5eeb8975cd796657",
    "a64fa89d7ebc97075c1d363fc5fea71f",
];
/// How long to wait before asking again after Google refuses a request as too frequent.
const THROTTLE_PAUSE: Duration = Duration::from_secs(2);
/// HTTP status Google uses to refuse requests that come too fast.
const FORBIDDEN: u16 = 403;

const ATOM: &str = "http://www.w3.org/2005/Atom";
const DUBLIN_CORE: &str = "http://purl.org/dc/terms";
const THUMBNAIL: &str = "http://schemas.google.com/books/2008/thumbnail";

const TOUCHED_FIELDS: &[Field] = &[
    Field::Title,
    Field::Authors,
    Field::Tags,
    Field::Published,
    Field::Comments,
    Field::Publisher,
    Field::Identifier("isbn"),
    Field::Identifier("google"),
    Field::Languages,
];

/// The Google Books source.
#[derive(Debug, Clone, Copy, Default)]
pub struct Google;

impl MetadataSource for Google {
    fn name(&self) -> &'static str {
        NAME
    }

    fn identifies(&self) -> bool {
        true
    }

    fn has_covers(&self) -> bool {
        true
    }

    fn touched_fields(&self) -> &'static [Field] {
        TOUCHED_FIELDS
    }

    fn cover_flags_are_reliable(&self) -> bool {
        false
    }

    fn identify<'a>(
        &'a self,
        http: &'a dyn HttpClient,
        query: &'a Query,
    ) -> BoxFuture<'a, Result<Vec<Record>, SourceError>> {
        Box::pin(identify(http, query))
    }

    fn download_cover<'a>(
        &'a self,
        http: &'a dyn HttpClient,
        identifiers: &'a BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, SourceError>> {
        Box::pin(download_cover(http, identifiers))
    }
}

/// Find `query`: directly by Google id when one is given, else by searching.
async fn identify(http: &dyn HttpClient, query: &Query) -> Result<Vec<Record>, SourceError> {
    if let Some(id) = query.identifiers().get("google") {
        let url = format!("{VOLUME_URL}{id}");
        match fetch_entry(http, &url).await {
            Ok(entry) => {
                if let Some(record) = record(&entry, &entry, Some(id)) {
                    return Ok(vec![record]);
                }
            }
            Err(error) => tracing::warn!(%error, "Google id lookup failed; searching instead"),
        }
    }
    let Some(url) = search_url(query) else {
        return Ok(Vec::new());
    };
    let mut records = search(http, &url).await?;
    // Calibre falls back to a web search here; LoreForge retries by title and author, which
    // is where that fallback ends when the ISBN finds nothing.
    if records.is_empty()
        && query.isbn().is_some()
        && let Some(url) = search_url(&without_identifiers(query))
    {
        records = search(http, &url).await?;
    }
    Ok(records)
}

/// `query` with its identifiers left out.
fn without_identifiers(query: &Query) -> Query {
    Query::new()
        .title(query.title_text().unwrap_or_default())
        .authors(query.author_names())
}

/// The feed search for `query`: by ISBN if it has a valid one, else by title words and first
/// author words; `None` if there is nothing to search for.
fn search_url(query: &Query) -> Option<String> {
    let terms = if let Some(isbn) = query.isbn() {
        format!("isbn:{isbn}")
    } else {
        let title = query.title_text().map_or_else(String::new, |title| {
            prefixed("intitle:", &title_tokens(title, true))
        });
        let authors = prefixed("inauthor:", &author_tokens(query.author_names()));
        match (title.is_empty(), authors.is_empty()) {
            (true, true) => return None,
            (false, false) => format!("{title}+{authors}"),
            (false, true) => title,
            (true, false) => authors,
        }
    };
    let parameters = form_urlencoded::Serializer::new(String::new())
        .append_pair("q", &terms)
        .append_pair("max-results", "20")
        .append_pair("start-index", "1")
        .append_pair("min-viewability", "none")
        .finish();
    Some(format!("{SEARCH_URL}{parameters}"))
}

/// `tokens`, each after `prefix`, separated by spaces.
fn prefixed(prefix: &str, tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| format!("{prefix}{token}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Run a feed search and fetch each match's details, one at a time as Calibre does (Google
/// refuses bursts of requests). A match whose details cannot be fetched is skipped.
async fn search(http: &dyn HttpClient, url: &str) -> Result<Vec<Record>, SourceError> {
    let feed = fetch_entry(http, url).await?;
    let mut records = Vec::new();
    for entry in feed.elements().filter(|element| element.is(ATOM, "entry")) {
        let Some(self_link) = link(entry, "self") else {
            continue;
        };
        match fetch_entry(http, self_link).await {
            Ok(details) => records.extend(record(entry, &details, None)),
            Err(error) => tracing::warn!(%error, url = self_link, "skipping a Google match"),
        }
    }
    Ok(records)
}

/// Fetch and parse the feed or entry at `url`, retrying once after a pause if Google refuses
/// the request as too frequent.
async fn fetch_entry(http: &dyn HttpClient, url: &str) -> Result<Element, SourceError> {
    let mut response = http.get(url).await?;
    if response.status() == FORBIDDEN {
        tokio::time::sleep(THROTTLE_PAUSE).await;
        response = http.get(url).await?;
    }
    let body = response.success(url)?;
    let text = String::from_utf8_lossy(&body);
    parse_root(&text, "the Google Books feed")
        .map(|root| root.element().clone())
        .map_err(|error| SourceError::Parse {
            source_name: NAME,
            reason: error.to_string(),
        })
}

/// The `href` of `entry`'s link with relation `rel`.
fn link<'a>(entry: &'a Element, rel: &str) -> Option<&'a str> {
    entry
        .elements()
        .filter(|element| element.is(ATOM, "link") && element.attribute("rel") == Some(rel))
        .find_map(|element| element.attribute("href"))
}

/// The trimmed, non-empty texts of `entry`'s `dc:` elements named `local`.
fn dublin_core<'a>(entry: &'a Element, local: &'a str) -> impl Iterator<Item = String> + 'a {
    entry
        .elements()
        .filter(move |element| element.is(DUBLIN_CORE, local))
        .filter_map(|element| {
            let mut text = String::new();
            element.text_content(&mut text);
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        })
}

/// A record from a search `entry` (title and authors) and its `details` entry (everything
/// else); `known_id` is the id looked up directly. `None` for an entry without id or title.
fn record(entry: &Element, details: &Element, known_id: Option<&str>) -> Option<Record> {
    let id = if let Some(id) = known_id {
        id.to_owned()
    } else {
        let mut text = String::new();
        entry
            .elements()
            .find(|element| element.is(ATOM, "id"))?
            .text_content(&mut text);
        text.trim().rsplit('/').next()?.to_owned()
    };
    let title = dublin_core(entry, "title").collect::<Vec<_>>().join(": ");
    if id.is_empty() || title.is_empty() {
        return None;
    }
    let mut authors: Vec<String> = dublin_core(entry, "creator").collect();
    if authors.is_empty() {
        authors.push("Unknown".to_owned());
    }
    let mut identifiers = BTreeMap::from([("google".to_owned(), id)]);
    // The longest valid ISBN (an ISBN-13 over an ISBN-10), the first on a tie.
    let isbn = dublin_core(details, "identifier")
        .filter_map(|text| {
            let (prefix, rest) = text.split_at_checked(5)?;
            prefix
                .eq_ignore_ascii_case("ISBN:")
                .then(|| check_isbn(rest))?
        })
        .reduce(|best, isbn| if isbn.len() > best.len() { isbn } else { best });
    if let Some(isbn) = isbn {
        identifiers.insert("isbn".to_owned(), isbn);
    }
    let today = TimeZone::UTC.to_datetime(jiff::Timestamp::now()).date();
    let mut metadata = BookMetadata {
        title: Some(title),
        authors,
        publisher: dublin_core(details, "publisher").next(),
        published: dublin_core(details, "date")
            .next()
            .and_then(|date| loreforge_formats::dates::parse_date(&date, &TimeZone::UTC, today)),
        comments: dublin_core(details, "description")
            .next()
            .map(|description| paragraphs_from_run_on_sentences(&description)),
        tags: tags(dublin_core(details, "subject")),
        languages: dublin_core(details, "language")
            .next()
            .and_then(|language| language_code(&language))
            .into_iter()
            .collect(),
        identifiers,
        ..BookMetadata::default()
    };
    clean_downloaded(&mut metadata);
    Some(Record::new(metadata, link(details, THUMBNAIL).is_some()))
}

/// Tags from Google's subject paths ("Fiction / Science Fiction"): each part once, in order,
/// with commas turned into semicolons as Calibre does.
fn tags(subjects: impl Iterator<Item = String>) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for subject in subjects {
        for part in subject.split('/') {
            let part = part.trim().replace(',', ";");
            if !tags.contains(&part) {
                tags.push(part);
            }
        }
    }
    tags
}

/// The cover of the volume with the Google id in `identifiers`, at the largest zoom that is
/// not Google's "image not available" picture.
async fn download_cover(
    http: &dyn HttpClient,
    identifiers: &BTreeMap<String, String>,
) -> Result<Option<Vec<u8>>, SourceError> {
    let Some(id) = identifiers.get("google") else {
        return Ok(None);
    };
    let encoded: String = form_urlencoded::byte_serialize(id.as_bytes()).collect();
    for zoom in COVER_ZOOMS {
        let url = format!("{COVER_URL}{encoded}&printsec=frontcover&img=1&zoom={zoom}");
        let response = http.get(&url).await?;
        if !(200..300).contains(&response.status()) {
            continue;
        }
        let body = response.into_body();
        let digest = Md5::digest(&body)
            .iter()
            .fold(String::with_capacity(32), |mut hex, byte| {
                // Writing into a `String` cannot fail.
                let _ = write!(hex, "{byte:02x}");
                hex
            });
        if !PLACEHOLDER_COVERS.contains(&digest.as_str()) && !body.is_empty() {
            return Ok(Some(body));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::FakeHttp;

    const SEARCH: &str = "https://books.google.com/books/feeds/volumes?q=isbn%3A9780441013593&max-results=20&start-index=1&min-viewability=none";

    fn feed(entries: &str) -> String {
        format!(
            "<?xml version='1.0'?><feed xmlns='http://www.w3.org/2005/Atom' \
             xmlns:dc='http://purl.org/dc/terms'>{entries}</feed>"
        )
    }

    fn search_entry(id: &str, title: &str) -> String {
        format!(
            "<entry><id>http://www.google.com/books/feeds/volumes/{id}</id>\
             <link rel='self' href='https://www.google.com/books/feeds/volumes/{id}'/>\
             <dc:creator>frank herbert</dc:creator><dc:title>{title}</dc:title></entry>"
        )
    }

    const DETAILS: &str = "<?xml version='1.0'?><entry xmlns='http://www.w3.org/2005/Atom' \
        xmlns:dc='http://purl.org/dc/terms'><id>http://www.google.com/books/feeds/volumes/abc</id>\
        <link rel='http://schemas.google.com/books/2008/thumbnail' href='http://x'/>\
        <dc:creator>Frank Herbert</dc:creator><dc:date>2005-08-02</dc:date>\
        <dc:description>First part.Second &amp;#39;part&amp;#39; &lt;here&gt;.</dc:description>\
        <dc:identifier>abc</dc:identifier><dc:identifier>ISBN:0441013597</dc:identifier>\
        <dc:identifier>ISBN:9780441013593</dc:identifier><dc:identifier>ISBN:123</dc:identifier>\
        <dc:language>en</dc:language><dc:publisher>Penguin</dc:publisher>\
        <dc:subject>Fiction / Science Fiction / Space Opera</dc:subject>\
        <dc:subject>Fiction / Classics, Old</dc:subject><dc:title>Dune</dc:title></entry>";

    fn run<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    #[test]
    fn isbn_searches_read_the_details_of_each_match() -> Result<(), SourceError> {
        let http = FakeHttp::default()
            .answer(SEARCH, 200, feed(&search_entry("abc", "dune: the novel")))
            .answer(
                "https://www.google.com/books/feeds/volumes/abc",
                200,
                DETAILS,
            );
        let query = Query::new().identifier("isbn", "978-0-441-01359-3");

        let records = run(Google.identify(&http, &query))?;

        assert_eq!(records.len(), 1);
        let metadata = records[0].metadata();
        assert_eq!(metadata.title.as_deref(), Some("Dune: The Novel"));
        assert_eq!(metadata.authors, ["Frank Herbert"]);
        assert_eq!(metadata.publisher.as_deref(), Some("Penguin"));
        assert_eq!(metadata.languages, ["eng"]);
        assert_eq!(
            metadata.tags,
            ["Fiction", "Science Fiction", "Space Opera", "Classics; Old"]
        );
        assert_eq!(metadata.identifiers["isbn"], "9780441013593");
        assert_eq!(metadata.identifiers["google"], "abc");
        assert_eq!(
            metadata.comments.as_deref(),
            Some("<p>First part.</p>\n\n<p>Second 'part' &lt;here&gt;.</p>")
        );
        assert_eq!(
            metadata.published.map(|date| date.to_string()).as_deref(),
            Some("2005-08-02T00:00:00Z")
        );
        assert!(records[0].has_cover());
        Ok(())
    }

    #[test]
    fn title_and_author_searches_use_prefixed_words() {
        let query = Query::new()
            .title("The Left Hand of Darkness")
            .authors(["Ursula K. Le Guin"]);

        let url = search_url(&query);

        assert_eq!(
            url.as_deref(),
            Some(
                "https://books.google.com/books/feeds/volumes?q=intitle%3ALeft+intitle%3AHand+\
                 intitle%3Aof+intitle%3ADarkness%2Binauthor%3AUrsula+inauthor%3AGuin\
                 &max-results=20&start-index=1&min-viewability=none"
            )
        );
        assert_eq!(search_url(&Query::new()), None);
    }

    #[test]
    fn an_isbn_with_no_match_falls_back_to_title_and_authors() -> Result<(), SourceError> {
        let by_title = search_url(&Query::new().title("Dune")).expect("title search");
        let http = FakeHttp::default()
            .answer(SEARCH, 200, feed(""))
            .answer(&by_title, 200, feed(&search_entry("abc", "Dune")))
            .answer(
                "https://www.google.com/books/feeds/volumes/abc",
                200,
                DETAILS,
            );
        let query = Query::new()
            .title("Dune")
            .identifier("isbn", "9780441013593");

        let records = run(Google.identify(&http, &query))?;

        assert_eq!(records.len(), 1);
        assert_eq!(http.asked()[1], by_title);
        Ok(())
    }

    #[test]
    fn google_ids_are_looked_up_directly() -> Result<(), SourceError> {
        let http = FakeHttp::default().answer(
            "https://www.google.com/books/feeds/volumes/abc",
            200,
            DETAILS,
        );
        let query = Query::new().identifier("google", "abc");

        let records = run(Google.identify(&http, &query))?;

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].metadata().title.as_deref(), Some("Dune"));
        assert_eq!(http.asked().len(), 1);
        Ok(())
    }

    #[test]
    fn placeholder_covers_are_skipped() -> Result<(), SourceError> {
        // Not the placeholder: any other bytes.
        let http = FakeHttp::default()
            .answer(
                "https://books.google.com/books?id=abc&printsec=frontcover&img=1&zoom=0",
                404,
                "",
            )
            .answer(
                "https://books.google.com/books?id=abc&printsec=frontcover&img=1&zoom=1",
                200,
                "picture",
            );
        let identifiers = BTreeMap::from([("google".to_owned(), "abc".to_owned())]);

        let cover = run(Google.download_cover(&http, &identifiers))?;

        assert_eq!(cover.as_deref(), Some(&b"picture"[..]));
        assert_eq!(run(Google.download_cover(&http, &BTreeMap::new()))?, None);
        Ok(())
    }
}
