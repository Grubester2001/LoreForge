//! `ComicBookInfo`: comic metadata as a JSON document in the archive comment, read the way
//! Calibre's `get_comic_book_info` reads it.
//!
//! The document is an object with the metadata under the first key starting with
//! `ComicBookInfo` (normally `ComicBookInfo/1.0`), plus bookkeeping such as `appID` and
//! `lastModified`. Calibre gives up on the whole document when a value has a type its code
//! does not expect (a title that is not a string, a rating that is not a number), so such a
//! document yields no metadata here either.

use jiff::Timestamp;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use loreforge_core::library::model::Rating;
use serde_json::{Map, Number, Value};

use crate::values::{calibre_rating, collapse, language_code};
use crate::{BookMetadata, Series};

/// The key a new document stores its metadata under.
const INFO_KEY: &str = "ComicBookInfo/1.0";
/// Credit roles Calibre reads as authors.
const AUTHOR_ROLES: [&str; 4] = ["Writer", "Artist", "Cartoonist", "Creator"];
/// The role LoreForge gives the authors it writes.
const AUTHOR_ROLE: &str = "Writer";

/// The metadata in an archive comment; nothing when the comment is not a `ComicBookInfo`
/// document Calibre can read.
pub(crate) fn read(comment: &[u8]) -> BookMetadata {
    parse(comment)
        .and_then(|root| match first_info(&root)? {
            Value::Object(info) => from_info(info),
            // Calibre's `d.get` fails on anything but an object.
            _ => None,
        })
        .unwrap_or_default()
}

/// The comment as a JSON object (an optional UTF-8 byte order mark is skipped, as Python's
/// `json.loads` skips it).
fn parse(comment: &[u8]) -> Option<Map<String, Value>> {
    let comment = comment.strip_prefix(b"\xef\xbb\xbf").unwrap_or(comment);
    match serde_json::from_slice(comment).ok()? {
        Value::Object(root) => Some(root),
        _ => None,
    }
}

/// The value under the first key that starts with `ComicBookInfo`.
fn first_info(root: &Map<String, Value>) -> Option<&Value> {
    root.iter()
        .find(|(key, _)| key.starts_with("ComicBookInfo"))
        .map(|(_, value)| value)
}

/// Python's truth value of a JSON value: `null`, `false`, `0`, `""`, `[]` and `{}` are false.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(entries) => !entries.is_empty(),
    }
}

/// A text field: `Some("")` when absent, `None` (Calibre fails) when not a string.
fn text<'info>(info: &'info Map<String, Value>, key: &str) -> Option<&'info str> {
    match info.get(key) {
        None => Some(""),
        Some(Value::String(text)) => Some(text),
        Some(_) => None,
    }
}

/// Python's `float()` of a series position: numbers and numeric strings; `None` otherwise.
fn python_float(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
        Value::String(text) => text.trim().replace('_', "").parse().ok(),
        _ => None,
    }
}

/// The metadata in a `ComicBookInfo` object, or `None` where Calibre's reading fails.
fn from_info(info: &Map<String, Value>) -> Option<BookMetadata> {
    let mut metadata = BookMetadata::default();
    let series = text(info, "series")?;
    if !series.trim().is_empty() {
        // `volume` gives the position, `issue` if there is no volume; anything that is not a
        // number counts as 1.
        let position = info
            .get("volume")
            .filter(|volume| !volume.is_null())
            .or_else(|| info.get("issue"))
            .filter(|position| !position.is_null());
        let index = position
            .map_or(Some(1.0), python_float)
            .filter(|index| index.is_finite())
            .unwrap_or(1.0);
        metadata.series = Some(Series {
            name: collapse(series),
            index,
        });
    }
    if let Some(language) = info.get("language").filter(|value| truthy(value)) {
        let Value::String(language) = language else {
            return None;
        };
        metadata.languages.extend(language_code(language));
    }
    metadata.rating = match info.get("rating") {
        Some(Value::Number(number)) => number.as_f64().and_then(calibre_rating),
        // `True > -1` holds in Python, but the rating `True` is no number Calibre can store.
        None | Some(Value::Bool(_)) => None,
        Some(_) => return None,
    };
    metadata.title = Some(collapse(text(info, "title")?)).filter(|title| !title.is_empty());
    metadata.publisher =
        Some(collapse(text(info, "publisher")?)).filter(|publisher| !publisher.is_empty());
    metadata.tags = tags(info.get("tags"));
    metadata.authors = authors(info.get("credits"))?;
    metadata.comments = match info.get("comments") {
        Some(comments) if truthy(comments) => {
            let Value::String(comments) = comments else {
                return None;
            };
            Some(comments.trim().to_owned()).filter(|comments| !comments.is_empty())
        }
        _ => None,
    };
    metadata.published = published(info);
    Some(metadata)
}

/// The tags: a list of strings, each also split on commas (as Calibre stores tags). Calibre
/// iterates whatever it finds, so a string gives one tag per character and an object one tag
/// per key.
fn tags(value: Option<&Value>) -> Vec<String> {
    let items: Vec<&str> = match value {
        Some(value) if truthy(value) => match value {
            // A list with anything but strings leaves Calibre with no tags.
            Value::Array(items) => match items.iter().map(Value::as_str).collect() {
                Some(items) => items,
                None => return Vec::new(),
            },
            Value::String(text) => text
                .char_indices()
                .map(|(start, character)| &text[start..start + character.len_utf8()])
                .collect(),
            Value::Object(entries) => entries.keys().map(String::as_str).collect(),
            // Calibre cannot iterate a number or `true`, and keeps no tags.
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    items
        .iter()
        .flat_map(|tag| tag.split(','))
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The authors: people credited as writer, artist, cartoonist or creator, "Last, First"
/// turned around.
fn authors(value: Option<&Value>) -> Option<Vec<String>> {
    let credits = match value {
        None => return Some(Vec::new()),
        Some(Value::Array(credits)) => credits,
        // Python iterates an empty string or object without complaint, but nothing else.
        Some(value) if !truthy(value) && !value.is_null() => return Some(Vec::new()),
        Some(_) => return None,
    };
    let mut authors = Vec::new();
    for credit in credits {
        let Value::Object(credit) = credit else {
            return None;
        };
        let is_author = credit
            .get("role")
            .and_then(Value::as_str)
            .is_some_and(|role| AUTHOR_ROLES.contains(&role));
        match credit.get("person") {
            Some(person) if is_author && truthy(person) => {
                let Value::String(person) = person else {
                    return None;
                };
                let mut name: Vec<&str> = person.split(", ").collect();
                name.reverse();
                let name = collapse(&name.join(" "));
                if !name.is_empty() {
                    authors.push(name);
                }
            }
            _ => {}
        }
    }
    Some(authors)
}

/// The publication date: the 15th of the month (June without one) at midnight UTC, as
/// Calibre makes it.
fn published(info: &Map<String, Value>) -> Option<Timestamp> {
    let year = info.get("publicationYear").filter(|year| !year.is_null())?;
    let month = match info.get("publicationMonth") {
        None | Some(Value::Null) => 6,
        Some(month) => i8::try_from(month.as_i64()?).ok()?,
    };
    let year = i16::try_from(year.as_i64()?).ok()?;
    // Python dates run from year 1 to 9999.
    if !(1..=9999).contains(&year) {
        return None;
    }
    let midnight = Date::new(year, month, 15)
        .ok()?
        .to_datetime(Time::midnight());
    TimeZone::UTC.to_timestamp(midnight).ok()
}

/// A new archive comment: `existing` (if it is a JSON object) with its `ComicBookInfo` updated
/// to `metadata`, keeping keys LoreForge does not manage, stamped with `now`.
pub(crate) fn write(existing: &[u8], metadata: &BookMetadata, now: Timestamp) -> Vec<u8> {
    let mut root = parse(existing).unwrap_or_default();
    let key = root
        .keys()
        .find(|key| key.starts_with("ComicBookInfo"))
        .cloned()
        .unwrap_or_else(|| INFO_KEY.to_owned());
    let mut info = match root.get(&key) {
        Some(Value::Object(info)) => info.clone(),
        _ => Map::new(),
    };
    update(&mut info, metadata);
    root.insert(
        "appID".to_owned(),
        Value::from(format!("LoreForge/{}", env!("CARGO_PKG_VERSION"))),
    );
    root.insert(
        "lastModified".to_owned(),
        Value::from(now.strftime("%Y-%m-%d %H:%M:%S +0000").to_string()),
    );
    root.insert(key, Value::Object(info));
    // Serializing a `Value` cannot fail: every key is a string.
    serde_json::to_vec(&Value::Object(root)).unwrap_or_default()
}

/// Set `key` to `value`, or remove it when there is none.
fn set(info: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    match value {
        Some(value) => {
            info.insert(key.to_owned(), value);
        }
        None => {
            // `shift_remove` keeps the order of the remaining keys.
            info.shift_remove(key);
        }
    }
}

/// Replace the fields LoreForge manages in a `ComicBookInfo` object.
fn update(info: &mut Map<String, Value>, metadata: &BookMetadata) {
    let text = |value: &Option<String>| {
        value
            .as_deref()
            .filter(|text| !text.is_empty())
            .map(Value::from)
    };
    set(info, "title", text(&metadata.title));
    set(info, "publisher", text(&metadata.publisher));
    set(info, "comments", text(&metadata.comments));
    let series = metadata.series.as_ref();
    set(
        info,
        "series",
        series.map(|series| Value::from(series.name.as_str())),
    );
    set(info, "volume", series.map(|series| position(series.index)));
    set(
        info,
        "language",
        metadata
            .languages
            .first()
            .map(|code| Value::from(language_name(code))),
    );
    // Calibre reads the rating on its own 0-10 scale.
    set(
        info,
        "rating",
        metadata
            .rating
            .map(|rating| Value::from(Rating::half_stars(rating))),
    );
    set(
        info,
        "tags",
        (!metadata.tags.is_empty()).then(|| Value::from(metadata.tags.clone())),
    );
    let date = metadata
        .published
        .map(|published| TimeZone::UTC.to_datetime(published).date());
    set(
        info,
        "publicationYear",
        date.map(|date| Value::from(date.year())),
    );
    set(
        info,
        "publicationMonth",
        date.map(|date| Value::from(date.month())),
    );
    set_credits(info, &metadata.authors);
}

/// A series position as a JSON number: whole numbers without a fraction.
fn position(index: f64) -> Value {
    // Whole positions well inside `i64` convert exactly.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "checked to be whole and small"
    )]
    let whole = (index.fract() == 0.0 && index.abs() < 1e15).then_some(index as i64);
    whole.map_or_else(
        || Number::from_f64(index).map_or(Value::from(1), Value::Number),
        Value::from,
    )
}

/// The English name of a language, as `ComicBookInfo` stores it, if Calibre reads the name back
/// as the same language; the code otherwise.
fn language_name(code: &str) -> String {
    isolang::Language::from_639_3(code)
        .map(|language| language.to_name())
        .filter(|name| language_code(name).as_deref() == Some(code))
        .unwrap_or(code)
        .to_owned()
}

/// Replace the author credits with `authors`, keeping credits for other roles.
fn set_credits(info: &mut Map<String, Value>, authors: &[String]) {
    let kept = match info.get("credits") {
        Some(Value::Array(credits)) => credits
            .iter()
            .filter(|credit| {
                !credit
                    .get("role")
                    .and_then(Value::as_str)
                    .is_some_and(|role| AUTHOR_ROLES.contains(&role))
            })
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let mut credits: Vec<Value> = authors
        .iter()
        .enumerate()
        .map(|(position, author)| {
            let mut credit = Map::new();
            credit.insert("person".to_owned(), Value::from(author.as_str()));
            credit.insert("role".to_owned(), Value::from(AUTHOR_ROLE));
            if position == 0 {
                credit.insert("primary".to_owned(), Value::from(true));
            }
            Value::Object(credit)
        })
        .collect();
    credits.extend(kept);
    set(
        info,
        "credits",
        (!credits.is_empty()).then_some(Value::Array(credits)),
    );
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn metadata() -> BookMetadata {
        BookMetadata {
            title: Some("Watchmen".to_owned()),
            authors: vec!["Alan Moore".to_owned(), "Dave Gibbons".to_owned()],
            tags: vec!["superheroes".to_owned()],
            series: Some(Series {
                name: "Watchmen".to_owned(),
                index: 1.0,
            }),
            publisher: Some("DC".to_owned()),
            published: Some("1986-09-15T00:00:00Z".parse().expect("timestamp")),
            languages: vec!["eng".to_owned()],
            comments: Some("<p>Who watches?</p>".to_owned()),
            rating: Rating::from_half_stars(8),
            ..BookMetadata::default()
        }
    }

    #[test]
    fn documents_read_like_calibre() {
        let comment = br#"{"appID": "x", "ComicBookInfo/1.0": {"title": " Watch  men ",
            "series": "S", "issue": "2.5", "language": "French", "rating": 4.4,
            "tags": ["a, b", " "], "publicationYear": 1986,
            "credits": [{"person": "Moore, Alan", "role": "Writer"},
                        {"person": "Inker", "role": "Inker"}]}}"#;

        let read = read(comment);

        assert_eq!(read.title.as_deref(), Some("Watch men"));
        assert_eq!(
            read.series,
            Some(Series {
                name: "S".to_owned(),
                index: 2.5
            })
        );
        assert_eq!(read.languages, ["fra"]);
        assert_eq!(read.rating.map(Rating::half_stars), Some(4));
        assert_eq!(read.tags, ["a", "b"]);
        assert_eq!(read.authors, ["Alan Moore"]);
        assert_eq!(
            read.published,
            Some("1986-06-15T00:00:00Z".parse().expect("timestamp"))
        );
        assert_eq!(read.identifiers, BTreeMap::new());
    }

    #[test]
    fn wrong_types_give_nothing() {
        assert_eq!(
            read(br#"{"ComicBookInfo/1.0": {"title": null, "publisher": "P"}}"#),
            BookMetadata::default()
        );
        assert_eq!(
            read(br#"{"ComicBookInfo/1.0": {"rating": "4", "title": "T"}}"#),
            BookMetadata::default()
        );
        assert_eq!(
            read(br#"{"ComicBookInfo/1.0": ["T"]}"#),
            BookMetadata::default()
        );
        assert_eq!(read(b"not json"), BookMetadata::default());
        let bad_month = read(br#"{"ComicBookInfo/1.0": {"title": "T", "publicationYear": 2001, "publicationMonth": 13}}"#);
        assert_eq!(bad_month.title.as_deref(), Some("T"));
        assert_eq!(bad_month.published, None);
    }

    #[test]
    fn written_documents_read_back_and_keep_other_keys() {
        let existing = br#"{"keep": 1, "ComicBookInfo/1.0": {"issue": "7", "genre": "x",
            "credits": [{"person": "Old Writer", "role": "Writer"},
                        {"person": "Colorist", "role": "Colorist"}]}}"#;
        let now = "2026-12-18T12:00:00Z".parse().expect("timestamp");

        let written = write(existing, &metadata(), now);

        assert_eq!(read(&written), metadata());
        let root = parse(&written).expect("JSON object");
        assert_eq!(root.keys().next().map(String::as_str), Some("keep"));
        let info = first_info(&root).expect("info");
        assert_eq!(info["genre"], "x");
        assert_eq!(info["issue"], "7");
        assert_eq!(info["language"], "English");
        assert_eq!(info["credits"].as_array().map(Vec::len), Some(3));
        assert_eq!(root["lastModified"], "2026-12-18 12:00:00 +0000");

        let cleared = write(&written, &BookMetadata::default(), now);
        let root = parse(&cleared).expect("JSON object");
        let info = first_info(&root).expect("info");
        assert_eq!(
            info.as_object()
                .expect("object")
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["issue", "genre", "credits"]
        );
        assert_eq!(read(&cleared), BookMetadata::default());
    }
}
