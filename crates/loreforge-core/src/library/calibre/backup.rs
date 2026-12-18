//! Writing `metadata.opf` backups for books whose metadata changed.
//!
//! Calibre records each changed book in `metadata_dirtied` and later rewrites that book's
//! `metadata.opf`, which `calibredb restore_database` can rebuild a library from. LoreForge
//! writes the backup right after each change, and [`CalibreLibrary::backup_metadata`] catches up
//! on books changed elsewhere.
//!
//! LoreForge does not yet understand custom columns or user categories, which Calibre also stores
//! in each backup. In a library that uses either, backups are left to Calibre: the books stay
//! marked and Calibre writes complete backups the next time it opens the library.

use rusqlite::{Transaction, TransactionBehavior};

use super::opf::{self, LinkMaps};
use super::{CalibreLibrary, LibraryError, author_name_from_db};
use crate::library::ids::BookId;

/// File name of the backup inside a book folder.
pub const OPF_FILE: &str = "metadata.opf";

/// Links per category as [`opf::render`] expects them: Calibre's key, then the query returning
/// `(value, link)` rows for book `?1` in the book's order. Languages are absent because Calibre
/// leaves their links out of backups.
const LINK_QUERIES: [(&str, &str); 4] = [
    (
        "authors",
        "SELECT authors.name, authors.link FROM books_authors_link AS link \
         JOIN authors ON authors.id = link.author \
         WHERE link.book = ?1 AND authors.link != '' ORDER BY link.id",
    ),
    (
        "publisher",
        "SELECT publishers.name, publishers.link FROM books_publishers_link AS link \
         JOIN publishers ON publishers.id = link.publisher \
         WHERE link.book = ?1 AND publishers.link != ''",
    ),
    (
        "series",
        "SELECT series.name, series.link FROM books_series_link AS link \
         JOIN series ON series.id = link.series \
         WHERE link.book = ?1 AND series.link != ''",
    ),
    (
        "tags",
        "SELECT tags.name, tags.link FROM books_tags_link AS link \
         JOIN tags ON tags.id = link.tag \
         WHERE link.book = ?1 AND tags.link != '' ORDER BY link.id",
    ),
];

/// Whether the library holds data LoreForge cannot yet put in a backup.
const NEEDS_CALIBRE_SQL: &str = "SELECT EXISTS(SELECT 1 FROM custom_columns) \
    OR EXISTS(SELECT 1 FROM preferences WHERE key = 'user_categories' \
              AND NOT (json_valid(val) AND json(val) = '{}'))";

/// What [`CalibreLibrary::backup_metadata`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackupSummary {
    /// Backups written.
    pub written: usize,
    /// Backups that could not be written, for example because the book folder is missing. These
    /// books stay marked, so a later run retries them.
    pub failed: usize,
    /// Books left marked for Calibre because the library uses custom columns or user
    /// categories, which LoreForge cannot yet back up.
    pub left_for_calibre: usize,
}

impl CalibreLibrary {
    /// Write `metadata.opf` for every book marked as changed, then clear its mark.
    ///
    /// Changes made through LoreForge are backed up as they happen; this catches up on books
    /// changed by other programs or whose backup failed earlier.
    ///
    /// # Returns
    ///
    /// How many backups were written, failed, or left for Calibre (see [`BackupSummary`]).
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`] for a read-only library and [`LibraryError::Database`]
    /// if the list of marked books cannot be read. Failures for single books are counted in
    /// [`BackupSummary::failed`] instead.
    pub fn backup_metadata(&mut self) -> Result<BackupSummary, LibraryError> {
        self.ensure_writable()?;
        let marked: Vec<BookId> = self
            .conn
            .prepare_cached("SELECT book FROM metadata_dirtied ORDER BY book")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut summary = BackupSummary::default();
        if self.backups_need_calibre()? {
            summary.left_for_calibre = marked.len();
            return Ok(summary);
        }
        for book in marked {
            match self.backup_book(book) {
                Ok(()) => summary.written += 1,
                Err(error) => {
                    tracing::warn!(%book, %error, "could not write metadata backup");
                    summary.failed += 1;
                }
            }
        }
        Ok(summary)
    }

    /// Back up `book` right after a change. A failure only leaves the book marked, because the
    /// change itself has already been saved.
    pub(super) fn backup_after_change(&self, book: BookId) {
        let result = self.backups_need_calibre().and_then(|needs_calibre| {
            if needs_calibre {
                Ok(())
            } else {
                self.backup_book(book)
            }
        });
        if let Err(error) = result {
            tracing::warn!(%book, %error, "could not write metadata backup; it stays queued");
        }
    }

    /// Whether backups must be left to Calibre (see the module documentation).
    fn backups_need_calibre(&self) -> Result<bool, LibraryError> {
        Ok(self
            .conn
            .prepare_cached(NEEDS_CALIBRE_SQL)?
            .query_row([], |row| row.get(0))?)
    }

    /// Write one book's backup and clear its mark.
    ///
    /// Holds the database write lock throughout, so a change made meanwhile by another program
    /// waits and marks the book again afterwards instead of being lost.
    fn backup_book(&self, book: BookId) -> Result<(), LibraryError> {
        // `new_unchecked` takes `&Connection` rather than `&mut`, so `self.book` can run inside
        // the transaction. The transaction rolls back if dropped without `commit`.
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        match self.book(book) {
            Ok(record) => {
                let document = opf::render(&record, &self.links(book)?);
                let path = self.root.join(&record.path).join(OPF_FILE);
                self.files.write_atomically(&path, document.as_bytes())?;
            }
            // A deleted book needs no backup; just drop its mark.
            Err(LibraryError::BookNotFound(_)) => {}
            Err(error) => return Err(error),
        }
        transaction
            .prepare_cached("DELETE FROM metadata_dirtied WHERE book = ?1")?
            .execute([book])?;
        transaction.commit()?;
        Ok(())
    }

    /// The links attached to the values `book` uses.
    fn links(&self, book: BookId) -> Result<LinkMaps, LibraryError> {
        LINK_QUERIES
            .iter()
            .map(|&(category, sql)| {
                let entries = self
                    .conn
                    .prepare_cached(sql)?
                    .query_map([book], |row| {
                        let name: String = row.get(0)?;
                        let name = if category == "authors" {
                            author_name_from_db(name)
                        } else {
                            name
                        };
                        Ok((name, row.get(1)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                Ok((category, entries))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::library::calibre::OpenMode;
    use crate::library::calibre::files::LibraryFiles;
    use crate::library::calibre::test_support::{MemoryFiles, empty_library_with_files};

    const BOOK: BookId = BookId::new(1);
    const OPF: &str = "library/Frank Herbert/Dune (1)/metadata.opf";

    fn library_with_dune() -> (CalibreLibrary, std::sync::Arc<MemoryFiles>) {
        let (library, files) = empty_library_with_files();
        library
            .conn
            .execute_batch(
                "INSERT INTO books(id, title, path, author_sort)
                     VALUES (1, 'Dune', 'Frank Herbert/Dune (1)', 'Herbert, Frank');
                 INSERT INTO authors(id, name, sort, link)
                     VALUES (1, 'Herbert| Frank', 'Herbert, Frank', 'https://dune.test');
                 INSERT INTO books_authors_link(book, author) VALUES (1, 1);",
            )
            .expect("fixture rows");
        files.add_file(Path::new(
            "library/Frank Herbert/Dune (1)/Dune - Frank Herbert.epub",
        ));
        (library, files)
    }

    fn marked(library: &CalibreLibrary) -> i64 {
        library
            .conn
            .query_row("SELECT COUNT(*) FROM metadata_dirtied", [], |row| {
                row.get(0)
            })
            .expect("count")
    }

    #[test]
    fn change_writes_backup_and_clears_mark() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();

        library.set_tags(BOOK, &["scifi"])?;

        let opf = files.text(Path::new(OPF)).expect("backup written");
        assert!(opf.contains("<dc:subject>scifi</dc:subject>"));
        assert!(opf.contains("<dc:creator opf:file-as=\"Herbert, Frank\" opf:role=\"aut\">Herbert, Frank</dc:creator>"));
        assert!(opf.contains(
            "{&quot;authors&quot;: {&quot;Herbert, Frank&quot;: &quot;https://dune.test&quot;}}"
        ));
        assert_eq!(marked(&library), 0);
        Ok(())
    }

    #[test]
    fn renamed_book_backup_lands_in_new_folder() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();

        library.set_title(BOOK, "Dune Messiah")?;

        let opf = files
            .text(Path::new(
                "library/Herbert, Frank/Dune Messiah (1)/metadata.opf",
            ))
            .expect("backup in the renamed folder");
        assert!(opf.contains("<dc:title>Dune Messiah</dc:title>"));
        Ok(())
    }

    #[test]
    fn failed_write_keeps_mark_and_change() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        *files.fail_path.lock().expect("lock") = Some(OPF.into());

        library.set_tags(BOOK, &["scifi"])?;

        assert_eq!(library.book(BOOK)?.tags, ["scifi"], "change kept");
        assert_eq!(marked(&library), 1, "backup still queued");
        Ok(())
    }

    #[test]
    fn catch_up_backs_up_marked_books_and_drops_deleted_ones() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        library
            .conn
            .execute_batch("INSERT INTO metadata_dirtied(book) VALUES (1), (99);")?;

        let summary = library.backup_metadata()?;

        assert_eq!(
            summary,
            BackupSummary {
                written: 2,
                ..BackupSummary::default()
            }
        );
        assert!(files.exists(Path::new(OPF)));
        assert_eq!(marked(&library), 0);
        Ok(())
    }

    #[test]
    fn catch_up_counts_failures_and_retries_later() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        library
            .conn
            .execute_batch("INSERT INTO metadata_dirtied(book) VALUES (1);")?;
        *files.fail_path.lock().expect("lock") = Some(OPF.into());

        let first = library.backup_metadata()?;
        *files.fail_path.lock().expect("lock") = None;
        let second = library.backup_metadata()?;

        assert_eq!((first.written, first.failed), (0, 1));
        assert_eq!((second.written, second.failed), (1, 0));
        Ok(())
    }

    #[test]
    fn custom_columns_leave_backups_to_calibre() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        library.conn.execute_batch(
            "INSERT INTO custom_columns(label, name, datatype, mark_for_delete, editable,
                                        display, is_multiple, normalized)
                 VALUES ('read', 'Read', 'bool', 0, 1, '{}', 0, 1);",
        )?;

        library.set_tags(BOOK, &["scifi"])?;
        let summary = library.backup_metadata()?;

        assert!(!files.exists(Path::new(OPF)));
        assert_eq!(summary.left_for_calibre, 1);
        assert_eq!(marked(&library), 1);
        Ok(())
    }

    #[test]
    fn user_categories_leave_backups_to_calibre() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        library.conn.execute_batch(
            "INSERT OR REPLACE INTO preferences(key, val)
                 VALUES ('user_categories', '{\"Fav\": [[\"Frank Herbert\", \"authors\", 0]]}');",
        )?;

        library.set_tags(BOOK, &["scifi"])?;

        assert!(!files.exists(Path::new(OPF)));
        assert_eq!(marked(&library), 1);
        Ok(())
    }

    #[test]
    fn empty_user_categories_allow_backups() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        library.conn.execute_batch(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', '{ }');",
        )?;

        library.set_tags(BOOK, &["scifi"])?;

        assert!(files.exists(Path::new(OPF)));
        Ok(())
    }

    #[test]
    fn read_only_library_refuses_catch_up() -> Result<(), LibraryError> {
        let (library, _files) = library_with_dune();
        let mut library = CalibreLibrary::from_connection(
            library.conn,
            library.root,
            library.files,
            OpenMode::ReadOnly,
        )?;

        assert!(matches!(
            library.backup_metadata(),
            Err(LibraryError::ReadOnly)
        ));
        Ok(())
    }
}
