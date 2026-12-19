//! Search tests on a copy of the library used to probe `calibredb search`; every expected
//! result below is what Calibre 9.20 returned for the same query.

use std::collections::BTreeMap;

use indexmap::IndexMap;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::*;
use crate::library::ids::AuthorId;
use crate::library::model::{
    Author, BookFile, CategoryItem, CustomValue, Rating, SeriesEntry, UserCategory,
};

fn time(text: &str) -> Timestamp {
    text.parse().expect("valid timestamp")
}

/// A book with only a title and authors; the rest is filled in by [`library`].
fn book(id: i64, title: &str, authors: &[&str], tags: &[&str]) -> Book {
    Book {
        id: BookId::new(id),
        uuid: None,
        title: title.to_owned(),
        title_sort: title.to_owned(),
        authors: authors
            .iter()
            .map(|name| Author {
                id: AuthorId::new(1),
                name: (*name).to_owned(),
                sort: String::new(),
            })
            .collect(),
        author_sort: String::new(),
        series: None,
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        publisher: None,
        rating: None,
        languages: Vec::new(),
        identifiers: IndexMap::new(),
        comments: None,
        files: vec![BookFile {
            format: "TXT".to_owned(),
            size_bytes: 3,
            file_stem: String::new(),
        }],
        path: String::new(),
        has_cover: false,
        added: Some(time("2026-12-18T01:00:00Z")),
        published: None,
        last_modified: Some(time("2026-12-18T01:00:00Z")),
        custom: BTreeMap::new(),
    }
}

/// The six probe books with the metadata and custom values Calibre had.
fn library() -> Vec<Book> {
    let mut books = vec![
        book(1, "Dune", &["Frank Herbert"], &["sf", "classic"]),
        book(2, "Dune Messiah", &["Frank Herbert"], &["sf"]),
        book(
            3,
            "Émile",
            &["Jean-Jacques Rousseau"],
            &["philosophy", "Classic"],
        ),
        book(
            4,
            "The Hobbit",
            &["J. R. R. Tolkien"],
            &["fantasy", "classic"],
        ),
        book(
            5,
            "Good Omens",
            &["Terry Pratchett", "Neil Gaiman"],
            &["fantasy", "humor"],
        ),
        book(6, "Untagged Thing", &["Nobody"], &[]),
    ];
    let series = |index| SeriesEntry {
        id: crate::library::ids::SeriesId::new(1),
        name: "Dune".to_owned(),
        index,
    };
    books[0].series = Some(series(1.0));
    books[1].series = Some(series(2.0));
    for (position, code) in [(0, "eng"), (1, "eng"), (2, "fra"), (3, "eng")] {
        books[position].languages.push(code.to_owned());
    }
    for (position, half_stars) in [(0, 10), (1, 10), (3, 10), (4, 4)] {
        books[position].rating = Rating::from_half_stars(half_stars);
    }
    books[0].publisher = Some("Ace".to_owned());
    books[1].publisher = Some("Ace".to_owned());
    books[3].publisher = Some("Allen & Unwin".to_owned());
    books[0].published = Some(time("1965-08-01T12:00:00Z"));
    books[1].published = Some(time("1969-01-01T12:00:00Z"));
    books[3].published = Some(time("1937-09-21T12:00:00Z"));
    books[0].comments = Some("<p>Spice must flow</p>".to_owned());
    books[0]
        .identifiers
        .insert("isbn".to_owned(), "9780441013593".to_owned());

    let custom = [
        (0, "read", CustomValue::Bool(true)),
        (1, "read", CustomValue::Bool(false)),
        (0, "pages", CustomValue::Int(412)),
        (3, "pages", CustomValue::Int(310)),
        (0, "shelf", CustomValue::Text("Top Shelf".to_owned())),
        (3, "done", CustomValue::Date(time("2024-03-05T12:00:00Z"))),
        (
            0,
            "genre",
            CustomValue::Texts(vec!["Space Opera".to_owned(), "Desert".to_owned()]),
        ),
    ];
    for (position, label, value) in custom {
        books[position].custom.insert(label.to_owned(), value);
    }
    books
}

fn context() -> SearchContext {
    SearchContext::at(time("2026-12-18T12:00:00Z"), TimeZone::UTC)
}

fn found(books: &[Book], query: &str) -> Vec<i64> {
    let parsed = Query::parse(query).unwrap_or_else(|error| panic!("{query}: {error}"));
    search(books, &parsed, &context())
        .into_iter()
        .map(BookId::get)
        .collect()
}

/// Every book in [`library`].
const ALL: &[i64] = &[1, 2, 3, 4, 5, 6];

/// Queries probed with `calibredb search` on the same library, with the ids Calibre returned.
const CALIBRE_CASES: &[(&str, &[i64])] = &[
    ("dune", &[1, 2]),
    ("emile", &[3]),
    ("émile", &[3]),
    ("herbert", &[1, 2]),
    ("Title:dune", &[1, 2]),
    ("title:=dune", &[1]),
    (r#"title:"=Dune""#, &[1]),
    ("title:=emile", &[]),
    ("title:~^d.*h$", &[2]),
    ("title:~DUNE", &[1, 2]),
    (r#"title:"dune messiah""#, &[2]),
    ("title:dune messiah", &[2]),
    ("title:dune and not messiah", &[1]),
    ("tags:classic", &[1, 3, 4]),
    ("tags:=classic", &[1, 3, 4]),
    ("tags:=Classic", &[1, 3, 4]),
    ("tags:class", &[1, 3, 4]),
    ("tags:=class", &[]),
    (r"tags:\=sf", &[]),
    ("tags:true", &[1, 2, 3, 4, 5]),
    ("tags:false", &[6]),
    ("tags:fantasy.", &[4, 5]),
    ("not tags:sf", &[3, 4, 5, 6]),
    ("sf or fantasy", &[1, 2, 4, 5]),
    ("sf and classic", &[1]),
    ("sf classic", &[1]),
    ("(sf or fantasy) and not classic", &[2, 5]),
    ("not (dune or hobbit)", &[3, 5, 6]),
    ("NOT dune", &[3, 4, 5, 6]),
    ("dune OR hobbit", &[1, 2, 4]),
    ("tags:false or rating:2", &[5, 6]),
    ("rating:5", &[1, 2, 4]),
    ("rating:=5", &[1, 2, 4]),
    ("rating:>3", &[1, 2, 4]),
    ("rating:>=4", &[1, 2, 4]),
    ("rating:<2", &[]),
    ("rating:3", &[]),
    ("rating:true", &[1, 2, 4, 5]),
    ("rating:false", &[3, 6]),
    ("series:dune", &[1, 2]),
    ("series:true", &[1, 2]),
    ("series_index:2", &[2]),
    ("series_index:>1", &[2]),
    ("series_index:1.0", &[1, 3, 4, 5, 6]),
    ("series_index:>=1", ALL),
    ("dune and series_index:1", &[1]),
    ("pubdate:1965", &[1]),
    ("pubdate:=1965", &[1]),
    ("pubdate:1965-08", &[1]),
    ("pubdate:>1960", &[1, 2]),
    ("pubdate:>=1969-01-01", &[2]),
    ("pubdate:<1940-01-01", &[3, 4, 5, 6]),
    ("pubdate:false", &[3, 5, 6]),
    ("date:today", ALL),
    ("date:thisyear", ALL),
    ("date:<10daysago", &[]),
    ("date:>10daysago", ALL),
    ("last_modified:today", ALL),
    (r#"authors:"Frank Herbert""#, &[1, 2]),
    (r#"authors:"=frank herbert""#, &[1, 2]),
    ("authors:=frank herbert", &[]),
    (r#"authors:"=Herbert""#, &[]),
    ("author:herbert", &[1, 2]),
    ("authors:herbert and authors:frank", &[1, 2]),
    ("Pratchett", &[5]),
    (r#""good omens""#, &[5]),
    ("publisher:ace", &[1, 2]),
    (r#"publisher:"allen & unwin""#, &[4]),
    ("ace", &[1, 2]),
    ("languages:fra", &[3]),
    ("languages:french", &[3]),
    ("languages:=eng", &[1, 2, 4]),
    ("languages:=en", &[1, 2, 4]),
    ("languages:english", &[1, 2, 4]),
    ("languages:false", &[5, 6]),
    ("eng", &[1, 2, 4]),
    ("fra", &[1, 2, 3]),
    ("identifiers:isbn:978", &[1]),
    ("identifiers:isbn", &[]),
    ("identifiers:true", &[1]),
    ("identifiers:=isbn:9780441013593", &[1]),
    ("identifiers:isbn:=978", &[]),
    // Probed with Calibre 9.20: a leading `=` or `~` tests the type, and the value has its own.
    ("identifiers:isb:", &[1]),
    ("identifiers:=isb:", &[]),
    ("identifiers:=isbn:", &[1]),
    ("identifiers:=ISBN:", &[1]),
    ("identifiers:=isbn:0441", &[1]),
    ("identifiers:=isbn:=0441", &[]),
    ("identifiers:=isbn:=9780441013593", &[1]),
    ("identifiers:~^isb:", &[1]),
    ("identifiers:~^sbn:", &[]),
    ("identifiers:isbn:true", &[1]),
    ("identifiers:=9780441013593", &[1]),
    ("identifiers:=978044101359", &[]),
    ("isbn:978", &[1]),
    ("978", &[]),
    ("comments:spice", &[1]),
    ("spice", &[1]),
    ("formats:txt", ALL),
    ("formats:=txt", ALL),
    ("formats:false", &[]),
    ("txt", ALL),
    ("id:3", &[3]),
    ("id:=3", &[3]),
    ("id:>4", &[5, 6]),
    ("size:>0", ALL),
    ("size:<1k", ALL),
    ("size:>1M", &[]),
    ("cover:false", ALL),
    ("#read:true", &[1, 2]),
    ("#read:false", &[3, 4, 5, 6]),
    ("#read:yes", &[1]),
    ("#read:no", &[2]),
    ("#pages:>400", &[1]),
    ("#pages:310", &[4]),
    ("#pages:true", &[1, 4]),
    ("#shelf:top", &[1]),
    ("#shelf:=top", &[]),
    (r#"#shelf:"=top shelf""#, &[1]),
    ("top", &[1]),
    ("opera", &[1]),
    ("#done:2024", &[4]),
    ("#done:false", &[1, 2, 3, 5, 6]),
    ("#genre:desert", &[1]),
    ("#genre:=desert", &[1]),
    ("#genre:space", &[1]),
    (r#"title:"Dune"#, &[]),
    ("title:", &[]),
    ("nosuchfield:x", &[]),
];

#[test]
fn results_match_calibre() {
    let books = library();
    for (query, expected) in CALIBRE_CASES {
        assert_eq!(found(&books, query), *expected, "{query}");
    }
}

#[test]
fn ratings_compare_in_whole_stars_like_calibre() {
    // Probed with Calibre 9.20: a book rated 4.5 is found by `rating:4` and `rating:<5`, not by
    // `rating:>4`, and `rating:4.5` is not a valid number.
    let mut books = library();
    books[2].rating = Rating::from_half_stars(9);

    assert!(found(&books, "rating:4").contains(&3));
    assert!(found(&books, "rating:<5").contains(&3));
    assert!(!found(&books, "rating:>4").contains(&3));
    assert!(!found(&books, "rating:4.5").contains(&3));
}

#[test]
fn empty_query_matches_everything() {
    let books = library();

    assert_eq!(found(&books, "  "), [1, 2, 3, 4, 5, 6]);
}

#[test]
fn relative_dates_follow_the_context() {
    let mut books = library();
    books[0].added = Some(time("2026-12-17T08:00:00Z"));
    books[1].added = Some(time("2026-12-08T08:00:00Z"));

    assert_eq!(found(&books, "date:yesterday"), [1]);
    assert_eq!(found(&books, "date:10daysago"), [2]);
    assert_eq!(found(&books, "date:<9daysago"), [2]);
    assert_eq!(found(&books, "date:thismonth").len(), 6);
}

#[test]
fn dates_use_the_local_calendar_day() {
    let books = library();
    // 1965-08-01 12:00 UTC is already 2 August at UTC+13 (e.g. Tonga).
    let plus_thirteen = TimeZone::fixed(jiff::tz::offset(13));
    let context = SearchContext::at(time("2026-12-18T12:00:00Z"), plus_thirteen);
    let query = Query::parse("pubdate:1965-08-02").expect("valid query");

    assert!(query.matches(&books[0], &context));
}

fn item(value: &str, field: &str) -> CategoryItem {
    CategoryItem {
        value: value.to_owned(),
        field: field.to_owned(),
    }
}

/// Saved searches, virtual libraries and user categories shaped like the ones probed with
/// `calibredb search`.
fn definitions() -> SearchDefinitions {
    let pairs = |entries: &[(&str, &str)]| {
        entries
            .iter()
            .map(|(name, query)| ((*name).to_owned(), (*query).to_owned()))
            .collect()
    };
    let category = |name: &str, items: Vec<CategoryItem>| UserCategory {
        name: name.to_owned(),
        items,
    };
    SearchDefinitions {
        saved_searches: pairs(&[
            ("Classics", "tags:classic"),
            ("My Search", "dune"),
            ("Loop", "search:Loop2"),
            ("Loop2", "search:loop"),
        ]),
        virtual_libraries: pairs(&[("SF", "tags:sf"), ("Old", "search:classics")]),
        user_categories: vec![
            category(
                "Fav",
                vec![
                    item("Frank Herbert", "authors"),
                    item("fantasy", "tags"),
                    item("Ghost", "tags"),
                ],
            ),
            category("Fav.Sub", vec![item("SF", "tags")]),
            category("Empty", Vec::new()),
            category(
                "Mixed",
                vec![
                    item("2", "rating"),
                    item("French", "languages"),
                    item("isbn:9780441013593", "identifiers"),
                    item("space opera", "#genre"),
                    item("x", "no such field"),
                ],
            ),
        ],
    }
}

fn found_with(books: &[Book], query: &str) -> Result<Vec<i64>, SearchError> {
    let parsed = Query::parse_with(query, &definitions())?;
    Ok(search(books, &parsed, &context())
        .into_iter()
        .map(BookId::get)
        .collect())
}

#[test]
fn saved_searches_and_virtual_libraries_follow_calibre() -> Result<(), SearchError> {
    let books = library();
    let cases: &[(&str, &[i64])] = &[
        ("search:Classics", &[1, 3, 4]),
        ("SEARCH:classics", &[1, 3, 4]),
        ("search:\"=classics\"", &[1, 3, 4]),
        ("search:\"My Search\"", &[1, 2]),
        ("vl:SF", &[1, 2]),
        ("VL:SF", &[1, 2]),
        ("vl:Old and not search:\"my search\"", &[3, 4]),
        ("vl:", &[]),
    ];
    for (query, expected) in cases {
        assert_eq!(found_with(&books, query)?, *expected, "{query}");
    }
    assert_eq!(
        found_with(&books, "search:Class"),
        Err(SearchError::UnknownSavedSearch("Class".to_owned()))
    );
    assert_eq!(
        found_with(&books, "vl:sf"),
        Err(SearchError::UnknownVirtualLibrary("sf".to_owned()))
    );
    assert_eq!(
        found_with(&books, "search:Loop"),
        Err(SearchError::Recursive("Loop".to_owned()))
    );
    assert!(matches!(
        Query::parse("search:Classics"),
        Err(SearchError::UnknownSavedSearch(_))
    ));
    Ok(())
}

#[test]
fn user_categories_follow_calibre() -> Result<(), SearchError> {
    let books = library();
    let cases: &[(&str, &[i64])] = &[
        ("@Fav:xx", &[1, 2, 4, 5]),
        ("@fav:anything", &[1, 2, 4, 5]),
        ("@Fav:x", &[]),
        ("@Fav:\"\"", &[]),
        ("not @Fav:x", ALL),
        ("@Fav:false", &[3, 6]),
        ("@Fav:FALSE", &[1, 2, 4, 5]),
        ("@Fav.Sub:xx", &[1, 2]),
        ("@Empty:xx", &[]),
        ("@Empty:false", ALL),
        ("@Nope:false", &[]),
        ("@Mixed:xx", &[1, 3, 5]),
        ("@Fav", &[]),
    ];
    for (query, expected) in cases {
        assert_eq!(found_with(&books, query)?, *expected, "{query}");
    }
    Ok(())
}
