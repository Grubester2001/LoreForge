//! Benchmarks for loading a large Calibre library.
//!
//! Builds a 100,000-book library (each book with two authors, three tags, a series, a publisher,
//! a rating, a language, an identifier, a description, a file, and values in two custom columns:
//! a yes/no column and a multi-value text column) and measures opening it and
//! loading every book (roadmap budget: under 2 seconds), and loading a single book, which every
//! edit does to write the book's `metadata.opf` backup, the duplicate check that runs before
//! adding books, searching every book (by words, fields, a regex and a user category), tagging
//! 1,000 books in one bulk edit, a bulk search and replace in 1,000 books and in 1,000 titles,
//! and reading metadata from 1,000 file names.
//!
//! Run with `cargo bench -p loreforge-core --bench library`.

use std::hint::black_box;
use std::path::Path;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use loreforge_core::library::calibre::{
    AddOutcome, BulkEdit, CalibreLibrary, DATABASE_FILE, Duplicates, OpenMode, SearchField,
    SearchReplace,
};
use loreforge_core::library::categories::categories;
use loreforge_core::library::ids::BookId;
use loreforge_core::library::import::{FileNamePattern, NewBook};
use loreforge_core::library::listing::{Column, Direction, Listing};
use loreforge_core::library::model::{CategoryItem, UserCategory};
use loreforge_core::library::search::{Query, SearchContext, SearchDefinitions, search};
use rusqlite::{Connection, params};

const BOOK_COUNT: i64 = 100_000;
const AUTHOR_COUNT: i64 = 20_000;
const TAG_COUNT: i64 = 500;
const SERIES_COUNT: i64 = 5_000;
const SCHEMA: &str = include_str!("../tests/fixtures/calibre_core_schema.sql");

/// Write a synthetic library to `root`. Triggers are dropped because they call Calibre's SQL
/// functions, which only `CalibreLibrary` registers, and sort keys are written directly instead.
fn build_library(root: &Path) -> rusqlite::Result<()> {
    let mut conn = Connection::open(root.join(DATABASE_FILE))?;
    conn.execute_batch(SCHEMA)?;
    conn.execute_batch(
        "DROP TRIGGER books_insert_trg; DROP TRIGGER books_update_trg;
         DROP TRIGGER books_pages_link_create_trigger; DROP TRIGGER series_insert_trg;
         DROP TRIGGER series_update_trg;",
    )?;
    let transaction = conn.transaction()?;
    create_shared_values(&transaction)?;
    {
        let mut book_row = transaction.prepare(
            "INSERT INTO books(id, title, sort, timestamp, pubdate, series_index, author_sort,
                               path, uuid, has_cover, last_modified)
             VALUES (?1, ?2, ?2, '2026-12-18 01:01:11.616909+00:00',
                     '2001-01-01 00:00:00+00:00', 1.0, ?3, ?4, ?5, 1,
                     '2026-12-18 01:01:13.320339+00:00')",
        )?;
        let mut related = transaction
            .prepare("INSERT INTO books_authors_link(book, author) VALUES (?1, ?2), (?1, ?3);")?;
        let mut tags = transaction.prepare(
            "INSERT INTO books_tags_link(book, tag) VALUES (?1, ?2), (?1, ?3), (?1, ?4)",
        )?;
        let mut rest =
            transaction.prepare("INSERT INTO books_series_link(book, series) VALUES (?1, ?2)")?;
        let mut singles = transaction
            .prepare("INSERT INTO books_publishers_link(book, publisher) VALUES (?1, 1)")?;
        let mut ratings =
            transaction.prepare("INSERT INTO books_ratings_link(book, rating) VALUES (?1, 1)")?;
        let mut languages = transaction
            .prepare("INSERT INTO books_languages_link(book, lang_code) VALUES (?1, 1)")?;
        let mut identifiers = transaction
            .prepare("INSERT INTO identifiers(book, type, val) VALUES (?1, 'isbn', ?2)")?;
        let mut comments = transaction.prepare(
            "INSERT INTO comments(book, text) VALUES (?1, '<p>A long description.</p>')",
        )?;
        let mut read_flags =
            transaction.prepare("INSERT INTO custom_column_1(book, value) VALUES (?1, ?1 % 2)")?;
        let mut shelves = transaction.prepare(
            "INSERT INTO books_custom_column_2_link(book, value) VALUES (?1, ?1 % 3 + 1)",
        )?;
        let mut files = transaction.prepare(
            "INSERT INTO data(book, format, uncompressed_size, name) VALUES (?1, 'EPUB', 1048576, ?2)",
        )?;
        for book in 1..=BOOK_COUNT {
            let first_author = book % AUTHOR_COUNT + 1;
            let second_author = (book + AUTHOR_COUNT / 2) % AUTHOR_COUNT + 1;
            let author_sort = format!("{first_author}, Author & {second_author}, Author");
            book_row.execute(params![
                book,
                format!("Book {book}"),
                author_sort,
                format!("Author {first_author}/Book {book} ({book})"),
                format!("00000000-0000-4000-8000-{book:012}"),
            ])?;
            related.execute(params![book, first_author, second_author])?;
            tags.execute(params![
                book,
                book % TAG_COUNT + 1,
                (book + 1) % TAG_COUNT + 1,
                (book + 2) % TAG_COUNT + 1
            ])?;
            rest.execute(params![book, book % SERIES_COUNT + 1])?;
            singles.execute([book])?;
            ratings.execute([book])?;
            languages.execute([book])?;
            identifiers.execute(params![book, format!("978{book:010}")])?;
            comments.execute([book])?;
            read_flags.execute([book])?;
            shelves.execute([book])?;
            files.execute(params![
                book,
                format!("Book {book} - Author {first_author}")
            ])?;
        }
    }
    transaction.commit()
}

/// Insert the values books link to (authors, tags, series, publisher, rating, language) and
/// create the two custom columns.
fn create_shared_values(transaction: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    for author in 1..=AUTHOR_COUNT {
        transaction.execute(
            "INSERT INTO authors(id, name, sort) VALUES (?1, ?2, ?3)",
            params![
                author,
                format!("Author {author}"),
                format!("{author}, Author")
            ],
        )?;
    }
    for tag in 1..=TAG_COUNT {
        transaction.execute(
            "INSERT INTO tags(id, name) VALUES (?1, ?2)",
            params![tag, format!("tag {tag}")],
        )?;
    }
    for series in 1..=SERIES_COUNT {
        transaction.execute(
            "INSERT INTO series(id, name, sort) VALUES (?1, ?2, ?2)",
            params![series, format!("Series {series}")],
        )?;
    }
    // Two custom columns laid out as Calibre creates them.
    transaction.execute_batch(
        "INSERT INTO custom_columns(id, label, name, datatype, mark_for_delete, editable, display,
                                    is_multiple, normalized)
             VALUES (1, 'read', 'Read', 'bool', 0, 1, '{}', 0, 0),
                    (2, 'shelves', 'Shelves', 'text', 0, 1, '{}', 1, 1);
         CREATE TABLE custom_column_1(id INTEGER PRIMARY KEY AUTOINCREMENT, book INTEGER,
                                      value BOOL NOT NULL, UNIQUE(book));
         CREATE TABLE custom_column_2(id INTEGER PRIMARY KEY AUTOINCREMENT,
                                      value TEXT NOT NULL COLLATE NOCASE,
                                      link TEXT NOT NULL DEFAULT '', UNIQUE(value));
         CREATE TABLE books_custom_column_2_link(id INTEGER PRIMARY KEY AUTOINCREMENT,
                                                 book INTEGER NOT NULL, value INTEGER NOT NULL,
                                                 UNIQUE(book, value));
         CREATE INDEX books_custom_column_2_link_bidx ON books_custom_column_2_link (book);
         INSERT INTO custom_column_2(id, value)
             VALUES (1, 'shelf a'), (2, 'shelf b'), (3, 'shelf c');",
    )?;
    transaction.execute_batch(
        "INSERT INTO publishers(id, name) VALUES (1, 'Ace');
         INSERT INTO ratings(id, rating) VALUES (1, 8);
         INSERT INTO languages(id, lang_code) VALUES (1, 'eng');",
    )?;
    Ok(())
}

fn bench_load_library(c: &mut Criterion) {
    let folder = tempfile::tempdir().expect("temp dir");
    build_library(folder.path()).expect("build synthetic library");

    let mut group = c.benchmark_group("library_100k");
    group
        .sample_size(10)
        .measurement_time(Duration::from_secs(20));
    group.bench_function("open_and_load_all_books", |b| {
        b.iter(|| {
            let library =
                CalibreLibrary::open(folder.path(), OpenMode::ReadOnly).expect("open library");
            black_box(library.books().expect("load books"))
        });
    });
    let library = CalibreLibrary::open(folder.path(), OpenMode::ReadOnly).expect("open library");
    group.bench_function("load_one_book", |b| {
        b.iter(|| {
            black_box(
                library
                    .book(BookId::new(BOOK_COUNT / 2))
                    .expect("load book"),
            )
        });
    });

    // A duplicate of book 50,000 (whose first author is "Author 1"), so nothing is written and
    // every iteration measures indexing the library plus the check itself.
    let source = folder.path().join("Book 50000.epub");
    std::fs::write(&source, b"book").expect("write sample file");
    let duplicate = NewBook {
        title: "Book 50000".to_owned(),
        authors: vec!["Author 1".to_owned()],
        files: vec![source],
        ..NewBook::default()
    };
    let mut writable =
        CalibreLibrary::open(folder.path(), OpenMode::ReadWrite).expect("open library");
    let books = library.books().expect("load books");
    let context = SearchContext::now();
    for (name, text) in [
        ("search_word_all_fields", "author 1234"),
        (
            "search_fields_and_numbers",
            r#"tags:"=tag 7" and rating:>=4 and not series:"=series 3""#,
        ),
        ("search_regex", "title:~^book 9+$"),
    ] {
        let query = Query::parse(text).expect("valid query");
        group.bench_function(name, |b| {
            b.iter(|| black_box(search(&books, &query, &context)));
        });
    }
    // A user category of 1,000 authors plus a few tags, the shape a large hand-built
    // "Favourites" has.
    let favourites = UserCategory {
        name: "Favourites".to_owned(),
        items: (1..=1000)
            .map(|author| (format!("Author {}", author * 7), "authors"))
            .chain((1..=10).map(|tag| (format!("tag {tag}"), "tags")))
            .map(|(value, field)| CategoryItem {
                value,
                field: field.to_owned(),
            })
            .collect(),
    };
    let definitions = SearchDefinitions {
        user_categories: vec![favourites],
        ..SearchDefinitions::default()
    };
    let query = Query::parse_with("@Favourites:true", &definitions).expect("valid query");
    group.bench_function("search_user_category_1010_items", |b| {
        b.iter(|| black_box(search(&books, &query, &context)));
    });

    bench_listing(&mut group, &books, &context);

    group.bench_function("duplicate_check_one_book", |b| {
        b.iter(|| {
            let outcomes = writable
                .add_books(std::slice::from_ref(&duplicate), Duplicates::Skip)
                .expect("check duplicates");
            assert!(matches!(outcomes[..], [Ok(AddOutcome::Duplicate { .. })]));
            black_box(outcomes)
        });
    });
    bench_bulk_edit_and_file_names(&mut group, &mut writable, &books, folder.path());
    group.finish();
}

/// The book list: a click on a heading sorts all 100,000 books, and a search filters them.
fn bench_listing(
    group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
    books: &[loreforge_core::library::model::Book],
    context: &SearchContext,
) {
    for column in [
        Column::Title,
        Column::Authors,
        Column::Series,
        Column::Added,
    ] {
        group.bench_function(
            format!("listing_sort_100k_by_{column:?}").to_lowercase(),
            |b| {
                let mut listing = Listing::new(books);
                b.iter(|| {
                    listing.sort_by(books, column, Direction::Ascending);
                    black_box(listing.rows().len())
                });
            },
        );
    }
    // The tag browser counts every author, tag, series... of all 100,000 books.
    group.bench_function("categories_100k", |b| {
        b.iter(|| black_box(categories(books)));
    });
    let query = Query::parse("tag:tag7").expect("valid query");
    group.bench_function("listing_filter_100k_sorted_by_title", |b| {
        let mut listing = Listing::new(books);
        listing.sort_by(books, Column::Title, Direction::Ascending);
        b.iter(|| {
            listing.filter(books, Some(&query), context);
            black_box(listing.rows().len())
        });
    });
}

/// Tagging 1,000 books in one bulk edit, and reading metadata from 1,000 file names.
fn bench_bulk_edit_and_file_names(
    group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
    writable: &mut CalibreLibrary,
    books: &[loreforge_core::library::model::Book],
    root: &Path,
) {
    // Tag 1,000 books and untag them again, so every iteration starts from the same library.
    // Their folders exist, so the edit writes their `metadata.opf` backups as it would for real.
    let chosen: Vec<BookId> = (1..=1000).map(BookId::new).collect();
    for book in &books[..1000] {
        std::fs::create_dir_all(root.join(&book.path)).expect("create book folder");
    }
    let tag = BulkEdit::new().add_tags(["bench"]);
    let untag = BulkEdit::new().remove_tags(["bench"]);
    group.bench_function("bulk_tag_and_untag_1000_books", |b| {
        b.iter(|| {
            writable.bulk_edit(&chosen, &tag).expect("tag books");
            writable.bulk_edit(&chosen, &untag).expect("untag books");
        });
    });
    // The same, waiting until every backup is on disk.
    group.bench_function("bulk_tag_and_untag_1000_books_with_backups_written", |b| {
        b.iter(|| {
            writable.bulk_edit(&chosen, &tag).expect("tag books");
            writable.bulk_edit(&chosen, &untag).expect("untag books");
            writable.flush_backups().expect("backups written")
        });
    });
    // Search and replace in the same books: add " Press" to each publisher, then take it off.
    let add_press = SearchReplace::regex(SearchField::Publisher, "^(.+)$", r"\1 Press")
        .build()
        .expect("valid search");
    let remove_press = SearchReplace::characters(SearchField::Publisher, " Press", "")
        .build()
        .expect("valid search");
    let add = BulkEdit::new().search_replace(add_press.clone());
    let remove = BulkEdit::new().search_replace(remove_press);
    group.bench_function("bulk_search_and_replace_1000_books", |b| {
        b.iter(|| {
            writable.bulk_edit(&chosen, &add).expect("add suffix");
            writable.bulk_edit(&chosen, &remove).expect("remove suffix");
        });
    });
    group.bench_function("search_and_replace_1000_titles", |b| {
        b.iter(|| {
            for book in &books[..1000] {
                black_box(add_press.replace(&book.title).expect("replaces"));
            }
        });
    });
    let pattern = FileNamePattern::new(
        r"(?P<series>.+?) (?P<series_index>[\d.]+) - (?P<title>.+) - (?P<author>.+)",
    )
    .expect("valid pattern");
    let names: Vec<String> = (0..1000)
        .map(|number| format!("Saga {number} - Book_{number} - Author {number} and Someone Else"))
        .collect();
    group.bench_function("read_1000_file_names", |b| {
        b.iter(|| {
            for name in &names {
                black_box(pattern.read(name));
            }
        });
    });
}

criterion_group!(benches, bench_load_library);
criterion_main!(benches);
