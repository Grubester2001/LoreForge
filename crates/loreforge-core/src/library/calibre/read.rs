//! Loading books from a Calibre library.

use std::collections::{BTreeMap, HashMap};

use rusqlite::Row;

use super::{CalibreLibrary, LibraryError, author_name_from_db, parse_timestamp};
use crate::library::ids::BookId;
use crate::library::model::{Author, Book, BookFile, Rating, SeriesEntry};

const BOOKS_SQL: &str = "SELECT id, title, sort, timestamp, pubdate, author_sort, path, uuid, \
    has_cover, last_modified FROM books ORDER BY id";
const AUTHORS_SQL: &str = "SELECT link.book, authors.id, authors.name, authors.sort \
    FROM books_authors_link AS link JOIN authors ON authors.id = link.author ORDER BY link.id";
const TAGS_SQL: &str = "SELECT link.book, tags.name \
    FROM books_tags_link AS link JOIN tags ON tags.id = link.tag ORDER BY link.id";
const SERIES_SQL: &str = "SELECT link.book, series.id, series.name, books.series_index \
    FROM books_series_link AS link JOIN series ON series.id = link.series \
    JOIN books ON books.id = link.book";
const PUBLISHERS_SQL: &str = "SELECT link.book, publishers.name \
    FROM books_publishers_link AS link JOIN publishers ON publishers.id = link.publisher";
const RATINGS_SQL: &str = "SELECT link.book, ratings.rating \
    FROM books_ratings_link AS link JOIN ratings ON ratings.id = link.rating";
const LANGUAGES_SQL: &str = "SELECT link.book, languages.lang_code \
    FROM books_languages_link AS link JOIN languages ON languages.id = link.lang_code \
    ORDER BY link.book, link.item_order, link.id";
const IDENTIFIERS_SQL: &str = "SELECT book, type, val FROM identifiers";
const COMMENTS_SQL: &str = "SELECT book, text FROM comments";
const FILES_SQL: &str = "SELECT book, format, uncompressed_size, name FROM data ORDER BY id";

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
        let mut books = self.load_book_rows()?;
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
        };

        loader.attach(
            AUTHORS_SQL,
            |row| {
                Ok(Author {
                    id: row.get(1)?,
                    name: author_name_from_db(row.get(2)?),
                    sort: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                })
            },
            |book, author| book.authors.push(author),
        )?;
        loader.attach(TAGS_SQL, |row| row.get(1), |book, tag| book.tags.push(tag))?;
        loader.attach(
            SERIES_SQL,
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
            PUBLISHERS_SQL,
            |row| row.get(1),
            |book, name| book.publisher = Some(name),
        )?;
        loader.attach(
            RATINGS_SQL,
            |row| row.get::<_, Option<u8>>(1),
            |book, half_stars| book.rating = half_stars.and_then(Rating::from_half_stars),
        )?;
        loader.attach(
            LANGUAGES_SQL,
            |row| row.get(1),
            |book, code| book.languages.push(code),
        )?;
        loader.attach(
            IDENTIFIERS_SQL,
            |row| Ok((row.get(1)?, row.get(2)?)),
            |book, (scheme, value)| {
                book.identifiers.insert(scheme, value);
            },
        )?;
        loader.attach(
            COMMENTS_SQL,
            |row| row.get(1),
            |book, text| book.comments = Some(text),
        )?;
        loader.attach(
            FILES_SQL,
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

        Ok(books)
    }

    /// Read the `books` table itself; related tables are attached afterwards.
    fn load_book_rows(&self) -> Result<Vec<Book>, LibraryError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM books", [], |row| row.get(0))?;
        let mut books = Vec::with_capacity(usize::try_from(count).unwrap_or_default());
        let mut statement = self.conn.prepare_cached(BOOKS_SQL)?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            books.push(book_from_row(row)?);
        }
        Ok(books)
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
        identifiers: BTreeMap::new(),
        comments: None,
        files: Vec::new(),
        path: row.get(6)?,
        has_cover: row.get::<_, Option<bool>>(8)?.unwrap_or(false),
        added: timestamp(3)?,
        published: timestamp(4)?,
        last_modified: timestamp(9)?,
    })
}

/// Attaches rows of related tables to the books they belong to.
struct Loader<'a> {
    library: &'a CalibreLibrary,
    books: &'a mut Vec<Book>,
    positions: &'a HashMap<BookId, usize>,
}

impl Loader<'_> {
    /// Run `sql` (whose first column is the book id), convert each row with `read`, and hand the
    /// result to `apply` together with its book. Rows for unknown books are skipped.
    fn attach<T>(
        &mut self,
        sql: &str,
        read: impl Fn(&Row<'_>) -> rusqlite::Result<T>,
        apply: impl Fn(&mut Book, T),
    ) -> Result<(), LibraryError> {
        let mut statement = self.library.conn.prepare_cached(sql)?;
        let mut rows = statement.query([])?;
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
}
