//! Changing book metadata in a Calibre library.
//!
//! Every change runs in one transaction: either all of it lands or none of it does. Changing a
//! book's title or authors does not yet rename its folder; Calibre accepts folders whose names
//! no longer match, and renaming arrives with the folder-layout work.

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};

use super::{CalibreLibrary, LibraryError, author_name_to_db, format_timestamp};
use crate::library::ids::{AuthorId, BookId};
use crate::library::sort::{author_sort, join_author_sorts};

/// Title and author Calibre uses when none is given.
const UNKNOWN: &str = "Unknown";

impl CalibreLibrary {
    /// Change a book's title. The title sort is updated by the library's own trigger.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `title` - The new title; surrounding whitespace is removed, and an empty title becomes
    ///   "Unknown" as in Calibre.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_title(&mut self, book: BookId, title: &str) -> Result<(), LibraryError> {
        self.ensure_writable()?;
        let title = non_empty_or_unknown(title.trim());
        let transaction = self.conn.transaction()?;
        let changed = transaction.execute(
            "UPDATE books SET title = ?1 WHERE id = ?2",
            params![title, book],
        )?;
        if changed == 0 {
            return Err(LibraryError::BookNotFound(book));
        }
        mark_dirty(&transaction, book)?;
        transaction.commit()?;
        Ok(())
    }

    /// Replace a book's authors and recompute its author sort.
    ///
    /// Authors are matched to existing ones by name, ignoring ASCII case, as the database does.
    /// Authors left without any book are removed.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `names` - Author names in display order. Blank and repeated names are skipped; an empty
    ///   list becomes "Unknown" as in Calibre.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_authors(&mut self, book: BookId, names: &[&str]) -> Result<(), LibraryError> {
        self.ensure_writable()?;
        let mut names = unique_names(names);
        if names.is_empty() {
            names.push(UNKNOWN);
        }
        let transaction = self.conn.transaction()?;
        ensure_book_exists(&transaction, book)?;

        let previous: Vec<AuthorId> =
            linked_ids(&transaction, "books_authors_link", "author", book)?;
        transaction.execute("DELETE FROM books_authors_link WHERE book = ?1", [book])?;

        let mut sorts = Vec::with_capacity(names.len());
        for name in names {
            let stored_name = author_name_to_db(name);
            transaction
                .prepare_cached(
                    "INSERT INTO authors(name, sort) VALUES (?1, ?2) ON CONFLICT(name) DO NOTHING",
                )?
                .execute(params![stored_name, author_sort(name)])?;
            let (author, sort): (AuthorId, Option<String>) = transaction
                .prepare_cached("SELECT id, sort FROM authors WHERE name = ?1")?
                .query_row([&stored_name], |row| Ok((row.get(0)?, row.get(1)?)))?;
            transaction
                .prepare_cached("INSERT INTO books_authors_link(book, author) VALUES (?1, ?2)")?
                .execute(params![book, author])?;
            sorts.push(sort.unwrap_or_else(|| author_sort(name).into_owned()));
        }
        transaction.execute(
            "UPDATE books SET author_sort = ?1 WHERE id = ?2",
            params![join_author_sorts(sorts.iter().map(String::as_str)), book],
        )?;

        for author in previous {
            transaction
                .prepare_cached(
                    "DELETE FROM authors WHERE id = ?1 \
                     AND NOT EXISTS (SELECT 1 FROM books_authors_link WHERE author = ?1)",
                )?
                .execute([author])?;
        }
        mark_dirty(&transaction, book)?;
        transaction.commit()?;
        Ok(())
    }

    /// Replace a book's tags.
    ///
    /// Tags are matched to existing ones by name, ignoring ASCII case. Tags left without any book
    /// are removed.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `tags` - The new tags. Blank and repeated tags are skipped; an empty list removes all.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_tags(&mut self, book: BookId, tags: &[&str]) -> Result<(), LibraryError> {
        self.ensure_writable()?;
        let tags = unique_names(tags);
        let transaction = self.conn.transaction()?;
        ensure_book_exists(&transaction, book)?;

        let previous: Vec<i64> = linked_ids(&transaction, "books_tags_link", "tag", book)?;
        transaction.execute("DELETE FROM books_tags_link WHERE book = ?1", [book])?;
        for tag in tags {
            transaction
                .prepare_cached("INSERT INTO tags(name) VALUES (?1) ON CONFLICT(name) DO NOTHING")?
                .execute([tag])?;
            transaction
                .prepare_cached(
                    "INSERT INTO books_tags_link(book, tag) \
                     SELECT ?1, id FROM tags WHERE name = ?2",
                )?
                .execute(params![book, tag])?;
        }
        for tag in previous {
            transaction
                .prepare_cached(
                    "DELETE FROM tags WHERE id = ?1 \
                     AND NOT EXISTS (SELECT 1 FROM books_tags_link WHERE tag = ?1)",
                )?
                .execute([tag])?;
        }
        mark_dirty(&transaction, book)?;
        transaction.commit()?;
        Ok(())
    }
}

/// Record that a book's metadata changed, the way Calibre does: bump `last_modified` and queue
/// the book for an OPF backup rewrite.
fn mark_dirty(transaction: &Transaction<'_>, book: BookId) -> rusqlite::Result<()> {
    transaction
        .prepare_cached("UPDATE books SET last_modified = ?1 WHERE id = ?2")?
        .execute(params![format_timestamp(Timestamp::now()), book])?;
    transaction
        .prepare_cached("INSERT OR IGNORE INTO metadata_dirtied(book) VALUES (?1)")?
        .execute([book])?;
    Ok(())
}

/// Fail with [`LibraryError::BookNotFound`] unless `book` exists.
fn ensure_book_exists(transaction: &Transaction<'_>, book: BookId) -> Result<(), LibraryError> {
    transaction
        .prepare_cached("SELECT 1 FROM books WHERE id = ?1")?
        .query_row([book], |_row| Ok(()))
        .optional()?
        .ok_or(LibraryError::BookNotFound(book))
}

/// Ids linked to `book` through a `books_*_link` table.
///
/// `table` and `column` are compile-time constants from this module, never user input.
fn linked_ids<T: rusqlite::types::FromSql>(
    transaction: &Transaction<'_>,
    table: &str,
    column: &str,
    book: BookId,
) -> rusqlite::Result<Vec<T>> {
    transaction
        .prepare_cached(&format!("SELECT {column} FROM {table} WHERE book = ?1"))?
        .query_map([book], |row| row.get(0))?
        .collect()
}

/// `text`, or "Unknown" when it is empty.
const fn non_empty_or_unknown(text: &str) -> &str {
    if text.is_empty() { UNKNOWN } else { text }
}

/// Trim names and drop blanks and repeats (ignoring ASCII case, like SQLite's `NOCASE`),
/// keeping the first spelling and the original order.
fn unique_names<'a>(names: &[&'a str]) -> Vec<&'a str> {
    let mut unique: Vec<&str> = Vec::with_capacity(names.len());
    for name in names.iter().map(|name| name.trim()) {
        if !name.is_empty() && !unique.iter().any(|seen| seen.eq_ignore_ascii_case(name)) {
            unique.push(name);
        }
    }
    unique
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::calibre::OpenMode;
    use crate::library::calibre::test_support::empty_library;

    fn library_with_book(title: &str) -> (CalibreLibrary, BookId) {
        let library = empty_library();
        library
            .conn
            .execute(
                "INSERT INTO books(title, path) VALUES (?1, 'a/b (1)')",
                [title],
            )
            .expect("insert book");
        let id = BookId::new(library.conn.last_insert_rowid());
        (library, id)
    }

    fn only_book(library: &CalibreLibrary) -> crate::library::model::Book {
        library
            .books()
            .expect("books load")
            .pop()
            .expect("one book")
    }

    fn count(library: &CalibreLibrary, table: &str) -> i64 {
        library
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count rows")
    }

    #[test]
    fn set_title_updates_sort_and_marks_dirty() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Old");

        library.set_title(id, "  The Hobbit ")?;

        let book = only_book(&library);
        assert_eq!(book.title, "The Hobbit");
        assert_eq!(book.title_sort, "Hobbit, The");
        assert!(book.last_modified.is_some());
        assert_eq!(count(&library, "metadata_dirtied"), 1);
        Ok(())
    }

    #[test]
    fn empty_title_becomes_unknown() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Old");

        library.set_title(id, "   ")?;

        assert_eq!(only_book(&library).title, "Unknown");
        Ok(())
    }

    #[test]
    fn missing_book_is_reported() {
        let mut library = empty_library();

        let result = library.set_title(BookId::new(99), "Title");

        assert!(matches!(result, Err(LibraryError::BookNotFound(id)) if id.get() == 99));
    }

    #[test]
    fn read_only_library_rejects_changes() {
        let (mut library, id) = library_with_book("Old");
        library.mode = OpenMode::ReadOnly;

        assert!(matches!(
            library.set_tags(id, &["x"]),
            Err(LibraryError::ReadOnly)
        ));
    }

    #[test]
    fn set_authors_keeps_order_and_joins_sorts() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("The Hobbit");

        library.set_authors(
            id,
            &[
                "J. R. R. Tolkien",
                "Christopher Tolkien",
                "j. r. r. tolkien",
            ],
        )?;

        let book = only_book(&library);
        let names: Vec<&str> = book.authors.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["J. R. R. Tolkien", "Christopher Tolkien"]);
        assert_eq!(book.author_sort, "Tolkien, J. R. R. & Tolkien, Christopher");
        Ok(())
    }

    #[test]
    fn set_authors_reuses_existing_sort_and_removes_orphans() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Dune");
        library.set_authors(id, &["Frank Herbert"])?;
        library.conn.execute(
            "INSERT INTO authors(name, sort) VALUES ('Brian Herbert', 'Herbert, B.')",
            [],
        )?;

        library.set_authors(id, &["Brian Herbert"])?;

        assert_eq!(only_book(&library).author_sort, "Herbert, B.");
        assert_eq!(count(&library, "authors"), 1);
        Ok(())
    }

    #[test]
    fn no_authors_becomes_unknown() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Anonymous");

        library.set_authors(id, &[" "])?;

        assert_eq!(only_book(&library).authors[0].name, "Unknown");
        Ok(())
    }

    #[test]
    fn set_tags_replaces_dedupes_and_removes_orphans() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Dune");
        library.set_tags(id, &["scifi", "old"])?;

        library.set_tags(id, &["SciFi", "classic", "scifi", ""])?;

        assert_eq!(only_book(&library).tags, ["scifi", "classic"]);
        assert_eq!(count(&library, "tags"), 2);
        Ok(())
    }

    #[test]
    fn failed_change_rolls_back() {
        let (mut library, _id) = library_with_book("Dune");

        let result = library.set_tags(BookId::new(99), &["new"]);

        assert!(result.is_err());
        assert_eq!(count(&library, "tags"), 0);
    }

    #[test]
    fn unique_names_trims_and_ignores_ascii_case() {
        assert_eq!(unique_names(&[" a ", "A", "", "b"]), ["a", "b"]);
    }
}
