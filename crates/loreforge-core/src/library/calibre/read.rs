//! Loading books from a Calibre library.

use std::collections::{BTreeMap, HashMap};

use indexmap::IndexMap;
use rusqlite::{Connection, Row};

use super::custom::merge_value;
use super::{CalibreLibrary, LibraryError, author_name_from_db, parse_timestamp};
use crate::library::ids::BookId;
use crate::library::model::{Author, Book, BookFile, Rating, SeriesEntry};

/// One query of the loader: `select` must start with the book id column, and `book_column` names
/// that column so the query can be narrowed to a single book.
#[derive(Debug, Clone, Copy)]
struct Query<'sql> {
    select: &'sql str,
    book_column: &'sql str,
    /// `ORDER BY` terms, or empty for no particular order.
    order: &'sql str,
}

impl Query<'_> {
    /// The SQL text for `scope`; a single book is selected through parameter `?1`.
    fn sql(self, scope: Scope<'_>) -> String {
        let Self {
            select,
            book_column,
            order,
        } = self;
        let filter = match scope {
            Scope::All => String::new(),
            Scope::Book(_) => format!(" WHERE {book_column} = ?1"),
            Scope::Books { .. } => {
                format!(" WHERE {book_column} IN (SELECT value FROM json_each(?1))")
            }
        };
        let order = if order.is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {order}")
        };
        format!("{select}{filter}{order}")
    }
}

/// Which books to load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope<'ids> {
    All,
    Book(BookId),
    /// Several books, as a JSON array of ids such as `[1,7]`, which SQLite's `json_each` reads,
    /// so each query runs once however many books there are.
    Books {
        /// The ids as JSON.
        json: &'ids str,
        /// How many ids there are.
        count: usize,
    },
}

const BOOKS: Query<'static> = Query {
    select: "SELECT id, title, sort, timestamp, pubdate, author_sort, path, uuid, has_cover, \
        last_modified FROM books",
    book_column: "id",
    order: "id",
};
const AUTHORS: Query<'static> = Query {
    select: "SELECT link.book, authors.id, authors.name, authors.sort \
        FROM books_authors_link AS link JOIN authors ON authors.id = link.author",
    book_column: "link.book",
    order: "link.id",
};
const TAGS: Query<'static> = Query {
    select: "SELECT link.book, tags.name FROM books_tags_link AS link \
        JOIN tags ON tags.id = link.tag",
    book_column: "link.book",
    order: "link.id",
};
const SERIES: Query<'static> = Query {
    select: "SELECT link.book, series.id, series.name, books.series_index \
        FROM books_series_link AS link JOIN series ON series.id = link.series \
        JOIN books ON books.id = link.book",
    book_column: "link.book",
    order: "",
};
const PUBLISHERS: Query<'static> = Query {
    select: "SELECT link.book, publishers.name FROM books_publishers_link AS link \
        JOIN publishers ON publishers.id = link.publisher",
    book_column: "link.book",
    order: "",
};
const RATINGS: Query<'static> = Query {
    select: "SELECT link.book, ratings.rating FROM books_ratings_link AS link \
        JOIN ratings ON ratings.id = link.rating",
    book_column: "link.book",
    order: "",
};
const LANGUAGES: Query<'static> = Query {
    select: "SELECT link.book, languages.lang_code FROM books_languages_link AS link \
        JOIN languages ON languages.id = link.lang_code",
    book_column: "link.book",
    order: "link.book, link.item_order, link.id",
};
const IDENTIFIERS: Query<'static> = Query {
    select: "SELECT book, type, val FROM identifiers",
    book_column: "book",
    order: "id",
};
const COMMENTS: Query<'static> = Query {
    select: "SELECT book, text FROM comments",
    book_column: "book",
    order: "",
};
const FILES: Query<'static> = Query {
    select: "SELECT book, format, uncompressed_size, name FROM data",
    book_column: "book",
    order: "id",
};

impl CalibreLibrary {
    /// Load every book in the library with all of its standard metadata.
    ///
    /// Runs one query per metadata table (about ten in total) regardless of library size, rather
    /// than one query per book.
    ///
    /// # Returns
    ///
    /// The books ordered by id.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if a query fails.
    pub fn books(&self) -> Result<Vec<Book>, LibraryError> {
        self.load(Scope::All)
    }

    /// Load one book with all of its standard metadata.
    ///
    /// # Arguments
    ///
    /// * `id` - The book to load.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::BookNotFound`] if no book has this id, and
    /// [`LibraryError::Database`] if a query fails.
    pub fn book(&self, id: BookId) -> Result<Book, LibraryError> {
        self.load(Scope::Book(id))?
            .pop()
            .ok_or(LibraryError::BookNotFound(id))
    }

    /// Load several books with all of their standard metadata, running each query once for all
    /// of them.
    ///
    /// # Returns
    ///
    /// The books that exist, ordered by id.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if a query fails.
    pub(super) fn books_by_id(&self, ids: &[BookId]) -> Result<Vec<Book>, LibraryError> {
        let json = ids_json(ids);
        self.load(Scope::Books {
            json: &json,
            count: ids.len(),
        })
    }

    /// [`Self::books_by_id`], by id.
    pub(super) fn books_by_id_map(
        &self,
        ids: &[BookId],
    ) -> Result<HashMap<BookId, Book>, LibraryError> {
        Ok(self
            .books_by_id(ids)?
            .into_iter()
            .map(|book| (book.id, book))
            .collect())
    }

    /// Load the books in `scope`.
    fn load(&self, scope: Scope<'_>) -> Result<Vec<Book>, LibraryError> {
        // One snapshot for all queries: consistent even if Calibre writes meanwhile, and the file
        // lock is taken once instead of once per query.
        let _snapshot = ReadSnapshot::begin(&self.conn)?;
        let mut books = self.load_book_rows(scope)?;
        // Map each id to its position in `books`, so related rows attach in O(1).
        let positions: HashMap<BookId, usize> = books
            .iter()
            .enumerate()
            .map(|(position, book)| (book.id, position))
            .collect();
        let mut loader = Loader {
            library: self,
            books: &mut books,
            positions: &positions,
            scope,
        };

        loader.attach(
            AUTHORS,
            |row| {
                Ok(Author {
                    id: row.get(1)?,
                    name: author_name_from_db(row.get(2)?),
                    sort: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                })
            },
            |book, author| book.authors.push(author),
        )?;
        loader.attach(TAGS, |row| row.get(1), |book, tag| book.tags.push(tag))?;
        loader.attach(
            SERIES,
            |row| {
                Ok(SeriesEntry {
                    id: row.get(1)?,
                    name: row.get(2)?,
                    index: row.get(3)?,
                })
            },
            |book, entry| book.series = Some(entry),
        )?;
        loader.attach(
            PUBLISHERS,
            |row| row.get(1),
            |book, name| book.publisher = Some(name),
        )?;
        loader.attach(
            RATINGS,
            |row| row.get::<_, Option<u8>>(1),
            |book, half_stars| book.rating = half_stars.and_then(Rating::from_half_stars),
        )?;
        loader.attach(
            LANGUAGES,
            |row| row.get(1),
            |book, code| book.languages.push(code),
        )?;
        loader.attach(
            IDENTIFIERS,
            |row| Ok((row.get(1)?, row.get(2)?)),
            |book, (scheme, value)| {
                book.identifiers.insert(scheme, value);
            },
        )?;
        loader.attach(
            COMMENTS,
            |row| row.get(1),
            |book, text| book.comments = Some(text),
        )?;
        loader.attach(
            FILES,
            |row| {
                Ok(BookFile {
                    format: row.get(1)?,
                    // SQLite integers are signed; a negative size would be corrupt data.
                    size_bytes: u64::try_from(row.get::<_, i64>(2)?).unwrap_or_default(),
                    file_stem: row.get(3)?,
                })
            },
            |book, file| book.files.push(file),
        )?;
        for column in self.custom_columns()? {
            let Some((select, book_column, order)) = column.select_sql() else {
                continue;
            };
            let query = Query {
                select: &select,
                book_column,
                order,
            };
            loader.attach(
                query,
                |row| column.value_from_row(row),
                |book, value| {
                    if let Some(value) = value {
                        merge_value(&mut book.custom, &column.label, value);
                    }
                },
            )?;
        }

        Ok(books)
    }

    /// Read the `books` table itself; related tables are attached afterwards.
    fn load_book_rows(&self, scope: Scope<'_>) -> Result<Vec<Book>, LibraryError> {
        let capacity = match scope {
            Scope::All => {
                let count: i64 = self
                    .conn
                    .query_row("SELECT COUNT(*) FROM books", [], |row| row.get(0))?;
                usize::try_from(count).unwrap_or_default()
            }
            Scope::Book(_) => 1,
            Scope::Books { count, .. } => count,
        };
        let mut books = Vec::with_capacity(capacity);
        let mut statement = self.conn.prepare_cached(&BOOKS.sql(scope))?;
        let mut rows = scope.query(&mut statement)?;
        while let Some(row) = rows.next()? {
            books.push(book_from_row(row)?);
        }
        Ok(books)
    }
}

/// `ids` as a JSON array such as `[1,7]`, for SQLite's `json_each`.
pub(super) fn ids_json(ids: &[BookId]) -> String {
    let mut json = String::with_capacity(ids.len() * 8 + 2);
    json.push('[');
    for (position, id) in ids.iter().enumerate() {
        if position > 0 {
            json.push(',');
        }
        json.push_str(&id.get().to_string());
    }
    json.push(']');
    json
}

/// Keeps every query of one load inside a single read transaction until dropped.
///
/// A savepoint rather than `BEGIN`, because it also nests inside a transaction that is already
/// open (as when a backup loads the book it is about to write).
struct ReadSnapshot<'connection>(&'connection Connection);

impl<'connection> ReadSnapshot<'connection> {
    fn begin(conn: &'connection Connection) -> rusqlite::Result<Self> {
        conn.execute_batch("SAVEPOINT loreforge_read")?;
        Ok(Self(conn))
    }
}

/// `Drop` runs when the value goes out of scope, like a Python context manager's `__exit__`.
impl Drop for ReadSnapshot<'_> {
    fn drop(&mut self) {
        // Nothing was written, so releasing cannot lose data; a failure here only means SQLite
        // already ended the transaction.
        let _ = self.0.execute_batch("RELEASE loreforge_read");
    }
}

impl Scope<'_> {
    /// Run `statement`, binding the book id or ids the scope names.
    fn query<'statement>(
        self,
        statement: &'statement mut rusqlite::CachedStatement<'_>,
    ) -> rusqlite::Result<rusqlite::Rows<'statement>> {
        match self {
            Self::All => statement.query([]),
            Self::Book(id) => statement.query([id]),
            Self::Books { json, .. } => statement.query([json]),
        }
    }
}

/// Build a [`Book`] from one `books` row, leaving related metadata empty.
fn book_from_row(row: &Row<'_>) -> rusqlite::Result<Book> {
    let title: String = row.get(1)?;
    let timestamp = |column: usize| -> rusqlite::Result<_> {
        Ok(row
            .get::<_, Option<String>>(column)?
            .as_deref()
            .and_then(parse_timestamp))
    };
    Ok(Book {
        id: row.get(0)?,
        uuid: row
            .get::<_, Option<String>>(7)?
            .and_then(|text| uuid::Uuid::parse_str(&text).ok()),
        title_sort: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        title,
        authors: Vec::new(),
        author_sort: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
        series: None,
        tags: Vec::new(),
        publisher: None,
        rating: None,
        languages: Vec::new(),
        identifiers: IndexMap::new(),
        comments: None,
        files: Vec::new(),
        path: row.get(6)?,
        has_cover: row.get::<_, Option<bool>>(8)?.unwrap_or(false),
        added: timestamp(3)?,
        published: timestamp(4)?,
        last_modified: timestamp(9)?,
        custom: BTreeMap::new(),
    })
}

/// Attaches rows of related tables to the books they belong to.
struct Loader<'a> {
    library: &'a CalibreLibrary,
    books: &'a mut Vec<Book>,
    positions: &'a HashMap<BookId, usize>,
    scope: Scope<'a>,
}

impl Loader<'_> {
    /// Run `query` (whose first column is the book id), convert each row with `read`, and hand
    /// the result to `apply` together with its book. Rows for unknown books are skipped.
    fn attach<T>(
        &mut self,
        query: Query<'_>,
        read: impl Fn(&Row<'_>) -> rusqlite::Result<T>,
        apply: impl Fn(&mut Book, T),
    ) -> Result<(), LibraryError> {
        let mut statement = self.library.conn.prepare_cached(&query.sql(self.scope))?;
        let mut rows = self.scope.query(&mut statement)?;
        while let Some(row) = rows.next()? {
            let book_id: BookId = row.get(0)?;
            if let Some(&position) = self.positions.get(&book_id) {
                apply(&mut self.books[position], read(row)?);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::calibre::test_support::empty_library;

    /// Rows shaped exactly like those `calibredb add` writes for a fully tagged book.
    const DUNE: &str = "
        INSERT INTO books(id, title, timestamp, pubdate, series_index, author_sort, path, has_cover,
                          last_modified)
            VALUES (1, 'Dune', '2026-12-18 01:01:11.616909+00:00', '0101-01-01 00:00:00+00:00',
                    1.0, 'Herbert, Frank', 'Frank Herbert/Dune (1)', 1,
                    '2026-12-18 01:01:13.320339+00:00');
        INSERT INTO books(id, title, path) VALUES (2, 'Untagged', 'Nobody/Untagged (2)');
        INSERT INTO authors(id, name, sort) VALUES (1, 'Frank Herbert', 'Herbert, Frank');
        INSERT INTO books_authors_link(book, author) VALUES (1, 1);
        INSERT INTO tags(id, name) VALUES (1, 'scifi'), (2, 'classic');
        INSERT INTO books_tags_link(book, tag) VALUES (1, 1), (1, 2);
        INSERT INTO series(id, name) VALUES (1, 'Dune');
        INSERT INTO books_series_link(book, series) VALUES (1, 1);
        UPDATE books SET series_index = 1.5 WHERE id = 1;
        INSERT INTO publishers(id, name) VALUES (1, 'Ace');
        INSERT INTO books_publishers_link(book, publisher) VALUES (1, 1);
        INSERT INTO ratings(id, rating) VALUES (1, 8);
        INSERT INTO books_ratings_link(book, rating) VALUES (1, 1);
        INSERT INTO languages(id, lang_code) VALUES (1, 'eng'), (2, 'fra');
        INSERT INTO books_languages_link(book, lang_code, item_order) VALUES (1, 2, 1), (1, 1, 0);
        INSERT INTO identifiers(book, type, val) VALUES (1, 'isbn', '9780441013593');
        INSERT INTO comments(book, text) VALUES (1, '<p>Spice</p>');
        INSERT INTO data(book, format, uncompressed_size, name)
            VALUES (1, 'EPUB', 1024, 'Dune - Frank Herbert');
    ";

    #[test]
    fn loads_every_standard_field() -> Result<(), LibraryError> {
        let library = empty_library();
        library.conn.execute_batch(DUNE)?;

        let books = library.books()?;

        assert_eq!(books.len(), 2);
        let dune = &books[0];
        assert_eq!(dune.id, BookId::new(1));
        assert!(dune.uuid.is_some(), "uuid comes from the insert trigger");
        assert_eq!(dune.title, "Dune");
        assert_eq!(dune.authors[0].name, "Frank Herbert");
        assert_eq!(dune.author_sort, "Herbert, Frank");
        let series = dune.series.as_ref().expect("series");
        assert_eq!((series.name.as_str(), series.index), ("Dune", 1.5));
        assert_eq!(dune.tags, ["scifi", "classic"]);
        assert_eq!(dune.publisher.as_deref(), Some("Ace"));
        assert_eq!(dune.rating.map(Rating::half_stars), Some(8));
        assert_eq!(dune.languages, ["eng", "fra"]);
        assert_eq!(dune.identifiers["isbn"], "9780441013593");
        assert_eq!(dune.comments.as_deref(), Some("<p>Spice</p>"));
        assert_eq!(dune.files[0].format, "EPUB");
        assert_eq!(dune.files[0].size_bytes, 1024);
        assert_eq!(dune.path, "Frank Herbert/Dune (1)");
        assert!(dune.has_cover);
        assert!(dune.added.is_some());
        assert_eq!(dune.published, None, "year-101 placeholder means no date");
        Ok(())
    }

    #[test]
    fn books_without_metadata_load_with_empty_fields() -> Result<(), LibraryError> {
        let library = empty_library();
        library.conn.execute_batch(DUNE)?;

        let untagged = library.books()?.remove(1);

        assert!(untagged.authors.is_empty() && untagged.tags.is_empty());
        assert_eq!(untagged.series, None);
        assert_eq!(untagged.rating, None);
        Ok(())
    }

    #[test]
    fn single_book_matches_full_load() -> Result<(), LibraryError> {
        let library = empty_library();
        library.conn.execute_batch(DUNE)?;
        let all = library.books()?;

        let dune = library.book(BookId::new(1))?;
        let untagged = library.book(BookId::new(2))?;

        assert_eq!(dune, all[0]);
        assert_eq!(untagged, all[1]);
        Ok(())
    }

    #[test]
    fn single_missing_book_is_reported() {
        let library = empty_library();

        let result = library.book(BookId::new(7));

        assert!(matches!(result, Err(LibraryError::BookNotFound(id)) if id == BookId::new(7)));
    }
}
