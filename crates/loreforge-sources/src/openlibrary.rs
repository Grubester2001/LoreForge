//! Open Library: metadata from its search service (each matching work with its best matching
//! edition, and the work's description), and covers by ISBN or edition as Calibre's "Open
//! Library" cover source fetches them.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use futures_util::future::join_all;
use jiff::tz::TimeZone;
use loreforge_formats::BookMetadata;
use loreforge_formats::values::{check_isbn, language_code};
use regex::Regex;
use serde_json::Value;
use url::form_urlencoded;

use crate::http::{BoxFuture, HttpClient};
use crate::query::{author_tokens, title_tokens};
use crate::source::{Field, MetadataSource, Record};
use crate::text::{clean_downloaded, escape_xml};
use crate::{Query, SourceError};

/// The source's name.
const NAME: &str = "Open Library";
/// The site.
const SITE: &str = "https://openlibrary.org";
/// Covers by ISBN or edition id; `default=false` makes a missing cover a 404 rather than a
/// blank picture.
const COVERS: &str = "https://covers.openlibrary.org/b";
/// How many works to read from one search.
const RESULT_LIMIT: usize = 5;
/// The fields asked of the search service: the work, and its best matching edition.
const FIELDS: &str = "key,title,subtitle,author_name,subject,editions,editions.key,\
    editions.title,editions.subtitle,editions.isbn,editions.publisher,editions.publish_date,\
    editions.language,editions.cover_i";

const TOUCHED_FIELDS: &[Field] = &[
    Field::Title,
    Field::Authors,
    Field::Tags,
    Field::Published,
    Field::Comments,
    Field::Publisher,
    Field::Languages,
    Field::Identifier("isbn"),
    Field::Identifier("openlibrary"),
];

/// A machine-made subject such as `nyt:hardcover-fiction=2021-01-01` or `award:hugo=1966`.
static MACHINE_SUBJECT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w-]+:\S").expect("valid regular expression"));
/// A written-out date such as "August 1, 1978", "1 Aug. 1978" or "May 1987".
static WRITTEN_DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(\d{1,2})\s+)?([a-z]+)\.?\s+(?:(\d{1,2}),?\s+)?(\d{4})$")
        .expect("valid regular expression")
});
/// A four-digit year anywhere, as in "c1978" or "[1978?]".
static YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d{4})").expect("valid regular expression"));

/// The Open Library source.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenLibrary;

impl MetadataSource for OpenLibrary {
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

/// Search for `query`, then fetch the descriptions of the works found, all at once.
async fn identify(http: &dyn HttpClient, query: &Query) -> Result<Vec<Record>, SourceError> {
    let Some(url) = search_url(query) else {
        return Ok(Vec::new());
    };
    let answer = json(http, &url).await?;
    let works: Vec<&Value> = answer
        .get("docs")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |docs| docs.iter().take(RESULT_LIMIT).collect());
    let descriptions = join_all(works.iter().map(|work| description(http, work))).await;
    Ok(works
        .iter()
        .zip(descriptions)
        .filter_map(|(work, comments)| record(work, comments))
        .collect())
}

/// The search for `query`: by ISBN if it has a valid one, else by title and first-author
/// words; `None` if there is nothing to search for.
fn search_url(query: &Query) -> Option<String> {
    let mut parameters = form_urlencoded::Serializer::new(String::new());
    if let Some(isbn) = query.isbn() {
        parameters.append_pair("q", &format!("isbn:{isbn}"));
    } else {
        let title = query
            .title_text()
            .map_or_else(String::new, |title| title_tokens(title, true).join(" "));
        let author = author_tokens(query.author_names()).join(" ");
        if title.is_empty() && author.is_empty() {
            return None;
        }
        if !title.is_empty() {
            parameters.append_pair("title", &title);
        }
        if !author.is_empty() {
            parameters.append_pair("author", &author);
        }
    }
    let parameters = parameters
        .append_pair("fields", FIELDS)
        .append_pair("limit", &RESULT_LIMIT.to_string())
        .finish();
    Some(format!("{SITE}/search.json?{parameters}"))
}

/// Fetch `url` and read it as JSON.
async fn json(http: &dyn HttpClient, url: &str) -> Result<Value, SourceError> {
    let body = http.get(url).await?.success(url)?;
    serde_json::from_slice(&body).map_err(|error| SourceError::Parse {
        source_name: NAME,
        reason: error.to_string(),
    })
}

/// The description of `work` as HTML, following one redirect from a merged work; `None` if
/// it has none or cannot be fetched (the rest of the record is still useful).
async fn description(http: &dyn HttpClient, work: &Value) -> Option<String> {
    let mut key = text(work, "key")?.to_owned();
    for _ in 0..2 {
        let url = format!("{SITE}{key}.json");
        let page = match json(http, &url).await {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "no Open Library description");
                return None;
            }
        };
        if page.pointer("/type/key").and_then(Value::as_str) == Some("/type/redirect") {
            text(&page, "location")?.clone_into(&mut key);
            continue;
        }
        let raw = match page.get("description")? {
            Value::String(raw) => raw.as_str(),
            other => other.get("value")?.as_str()?,
        };
        return html_paragraphs(raw);
    }
    None
}

/// Plain text as escaped HTML paragraphs, split at blank lines; anything after a line of
/// dashes (Open Library's lists of other editions and sources) is left out.
fn html_paragraphs(raw: &str) -> Option<String> {
    let body = raw
        .split('\n')
        .take_while(|line| !(line.trim().len() >= 3 && line.trim().chars().all(|c| c == '-')))
        .collect::<Vec<_>>()
        .join("\n");
    let paragraphs: Vec<String> = body
        .replace("\r\n", "\n")
        .split("\n\n")
        .map(|paragraph| paragraph.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|paragraph| !paragraph.is_empty())
        .map(|paragraph| format!("<p>{}</p>", escape_xml(&paragraph)))
        .collect();
    (!paragraphs.is_empty()).then(|| paragraphs.join("\n\n"))
}

/// The string at `key` of `value`.
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// The strings in the array at `key` of `value`.
fn texts<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// A title joined with its subtitle, if any.
fn full_title(value: &Value) -> Option<String> {
    let title = text(value, "title")?;
    Some(match text(value, "subtitle") {
        Some(subtitle) => format!("{title}: {subtitle}"),
        None => title.to_owned(),
    })
}

/// A record from a search `work` (with its best edition) and its description.
fn record(work: &Value, comments: Option<String>) -> Option<Record> {
    let edition = work.pointer("/editions/docs/0");
    let title = edition.and_then(full_title).or_else(|| full_title(work))?;
    let mut identifiers = BTreeMap::new();
    if let Some(edition) = edition {
        if let Some(isbn) = texts(edition, "isbn")
            .filter_map(check_isbn)
            .reduce(|best, isbn| if isbn.len() > best.len() { isbn } else { best })
        {
            identifiers.insert("isbn".to_owned(), isbn);
        }
        if let Some(id) = text(edition, "key").and_then(|key| key.rsplit('/').next()) {
            identifiers.insert("openlibrary".to_owned(), id.to_owned());
        }
    }
    let mut tags: Vec<String> = Vec::new();
    for subject in texts(work, "subject").filter(|subject| !MACHINE_SUBJECT.is_match(subject)) {
        if !tags.iter().any(|tag| tag.eq_ignore_ascii_case(subject)) {
            tags.push(subject.to_owned());
        }
    }
    let mut metadata = BookMetadata {
        title: Some(title),
        authors: texts(work, "author_name").map(str::to_owned).collect(),
        publisher: edition
            .and_then(|edition| texts(edition, "publisher").next().map(str::to_owned)),
        published: edition
            .and_then(|edition| texts(edition, "publish_date").next())
            .and_then(publication_date),
        languages: edition
            .into_iter()
            .flat_map(|edition| texts(edition, "language"))
            .filter_map(language)
            .collect(),
        tags,
        comments,
        identifiers,
        ..BookMetadata::default()
    };
    clean_downloaded(&mut metadata);
    let has_cover = edition.is_some_and(|edition| edition.get("cover_i").is_some());
    Some(Record::new(metadata, has_cover))
}

/// An Open Library language code (MARC, which uses ISO 639-2 bibliographic codes such as `ger`)
/// as an ISO 639-3 code.
fn language(code: &str) -> Option<String> {
    let terminology = match code {
        "alb" => "sqi",
        "arm" => "hye",
        "baq" => "eus",
        "bur" => "mya",
        "chi" => "zho",
        "cze" => "ces",
        "dut" => "nld",
        "fre" => "fra",
        "geo" => "kat",
        "ger" => "deu",
        "gre" => "ell",
        "ice" => "isl",
        "mac" => "mkd",
        "mao" => "mri",
        "may" => "msa",
        "per" => "fas",
        "rum" => "ron",
        "slo" => "slk",
        "tib" => "bod",
        "wel" => "cym",
        other => other,
    };
    language_code(terminology)
}

/// A publication date as Open Library writes it ("2005", "1978-08-01", "August 1, 1978",
/// "May 1987", "c1978"); a missing day is the 15th as in Calibre.
fn publication_date(text: &str) -> Option<jiff::Timestamp> {
    let today = TimeZone::UTC.to_datetime(jiff::Timestamp::now()).date();
    let parse = |text: &str| loreforge_formats::dates::parse_date(text, &TimeZone::UTC, today);
    if let Some(date) = parse(text) {
        return Some(date);
    }
    if let Some(caps) = WRITTEN_DATE.captures(text.trim())
        && let Some(month) = month_number(&caps[2])
    {
        let day = caps.get(1).or_else(|| caps.get(3)).map(|day| day.as_str());
        let year = &caps[4];
        return match day {
            Some(day) => parse(&format!("{year}-{month:02}-{day:0>2}")),
            None => parse(&format!("{year}-{month:02}")),
        };
    }
    YEAR.captures(text).and_then(|caps| parse(&caps[1]))
}

/// The number of an English month name or its abbreviation (three letters or more).
fn month_number(name: &str) -> Option<u8> {
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let name = name.to_lowercase();
    if name.len() < 3 {
        return None;
    }
    let position = MONTHS.iter().position(|month| month.starts_with(&name))?;
    u8::try_from(position + 1).ok()
}

/// The cover of the book with the ISBN (or else Open Library edition id) in `identifiers`.
async fn download_cover(
    http: &dyn HttpClient,
    identifiers: &BTreeMap<String, String>,
) -> Result<Option<Vec<u8>>, SourceError> {
    let url = if let Some(isbn) = identifiers.get("isbn") {
        format!("{COVERS}/isbn/{isbn}-L.jpg?default=false")
    } else if let Some(id) = identifiers.get("openlibrary") {
        format!("{COVERS}/olid/{id}-L.jpg?default=false")
    } else {
        return Ok(None);
    };
    let response = http.get(&url).await?;
    if response.status() == 404 {
        return Ok(None);
    }
    let body = response.success(&url)?;
    Ok((!body.is_empty()).then_some(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::FakeHttp;

    fn run<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    const SEARCH: &str = r#"{"docs": [{
        "key": "/works/OL1W", "title": "Dune", "author_name": ["frank herbert"],
        "subject": ["Science fiction", "nyt:mass-market=2021", "science fiction", "Ecology"],
        "editions": {"docs": [{
            "key": "/books/OL2M", "title": "dune", "isbn": ["0441013597", "9780441013593"],
            "publisher": ["Ace Books"], "publish_date": ["August 2, 2005"],
            "language": ["ger"], "cover_i": 1}]}},
        {"key": "/works/OL9W", "title": "Dune Messiah", "author_name": ["Frank Herbert"]}]}"#;

    #[test]
    fn works_are_read_with_their_best_edition() -> Result<(), SourceError> {
        let query = Query::new().identifier("isbn", "9780441013593");
        let url = search_url(&query).expect("ISBN search");
        let http = FakeHttp::default()
            .answer(&url, 200, SEARCH)
            .answer(
                "https://openlibrary.org/works/OL1W.json",
                200,
                r#"{"type": {"key": "/type/redirect"}, "location": "/works/OL3W"}"#,
            )
            .answer(
                "https://openlibrary.org/works/OL3W.json",
                200,
                r#"{"description": {"type": "/type/text",
                    "value": "Spice & sand.\r\n\r\nA desert.\n----------\nAlso in: x"}}"#,
            );

        let records = run(OpenLibrary.identify(&http, &query))?;

        assert_eq!(records.len(), 2);
        let dune = records[0].metadata();
        assert_eq!(
            dune.title.as_deref(),
            Some("dune"),
            "German records keep their case"
        );
        assert_eq!(dune.authors, ["Frank Herbert"]);
        assert_eq!(dune.publisher.as_deref(), Some("Ace Books"));
        assert_eq!(dune.languages, ["deu"]);
        assert_eq!(dune.tags, ["Science fiction", "Ecology"]);
        assert_eq!(dune.identifiers["isbn"], "9780441013593");
        assert_eq!(dune.identifiers["openlibrary"], "OL2M");
        assert_eq!(
            dune.comments.as_deref(),
            Some("<p>Spice &amp; sand.</p>\n\n<p>A desert.</p>")
        );
        assert_eq!(
            dune.published.map(|date| date.to_string()).as_deref(),
            Some("2005-08-02T00:00:00Z")
        );
        assert!(records[0].has_cover());
        let messiah = records[1].metadata();
        assert_eq!(messiah.title.as_deref(), Some("Dune Messiah"));
        assert_eq!(messiah.comments, None);
        assert!(!records[1].has_cover());
        Ok(())
    }

    #[test]
    fn searches_use_title_and_author_words() {
        let url = search_url(
            &Query::new()
                .title("The Dune Saga")
                .authors(["Herbert, Frank"]),
        );

        assert!(url.is_some_and(|url| url.starts_with(
            "https://openlibrary.org/search.json?title=Dune+Saga&author=Frank+Herbert&fields="
        )));
        assert_eq!(search_url(&Query::new()), None);
    }

    #[test]
    fn dates_in_many_forms_are_read() {
        let date = |text| publication_date(text).map(|date| date.to_string()[..10].to_owned());

        assert_eq!(date("1978-08-01").as_deref(), Some("1978-08-01"));
        assert_eq!(date("August 1, 1978").as_deref(), Some("1978-08-01"));
        assert_eq!(date("1 Aug. 1978").as_deref(), Some("1978-08-01"));
        assert_eq!(date("May 1987").as_deref(), Some("1987-05-15"));
        assert!(date("c1978").is_some_and(|date| date.starts_with("1978-")));
        assert_eq!(date("someday"), None);
    }

    #[test]
    fn covers_are_fetched_by_isbn_or_edition() -> Result<(), SourceError> {
        let http = FakeHttp::default().answer(
            "https://covers.openlibrary.org/b/olid/OL2M-L.jpg?default=false",
            200,
            "picture",
        );
        let by_isbn = BTreeMap::from([("isbn".to_owned(), "9780441013593".to_owned())]);
        let by_edition = BTreeMap::from([("openlibrary".to_owned(), "OL2M".to_owned())]);

        assert_eq!(run(OpenLibrary.download_cover(&http, &by_isbn))?, None);
        assert_eq!(
            run(OpenLibrary.download_cover(&http, &by_edition))?.as_deref(),
            Some(&b"picture"[..])
        );
        Ok(())
    }
}
