//! Writing `metadata.opf` backups for books whose metadata changed.
//!
//! Calibre records each changed book in `metadata_dirtied` and later rewrites that book's
//! `metadata.opf`, which `calibredb restore_database` can rebuild a library from. LoreForge
//! writes the backup right after each change, and [`CalibreLibrary::backup_metadata`] catches up
//! on books changed elsewhere.

use std::path::PathBuf;

use rayon::prelude::*;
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

/// What [`CalibreLibrary::backup_metadata`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackupSummary {
    /// Backups written.
    pub written: usize,
    /// Backups that could not be written, for example because the book folder is missing. These
    /// books stay marked, so a later run retries them.
    pub failed: usize,
}

impl CalibreLibrary {
    /// Write `metadata.opf` for every book marked as changed, then clear its mark.
    ///
    /// Changes made through LoreForge are backed up as they happen; this catches up on books
    /// changed by other programs or whose backup failed earlier.
    ///
    /// # Returns
    ///
    /// How many backups were written and how many failed (see [`BackupSummary`]).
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
        self.backup_books(&marked)
    }

    /// Back up `books` right after a change. A failure only leaves a book marked, because the
    /// change itself has already been saved.
    pub(super) fn backup_after_change(&self, books: &[BookId]) {
        match self.backup_books(books) {
            Ok(summary) if summary.failed > 0 => {
                tracing::warn!(failed = summary.failed, "some metadata backups stay queued");
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "could not write metadata backups; they stay queued");
            }
        }
    }

    /// Write the backups of `books` and clear their marks.
    ///
    /// Holds the database write lock throughout, so a change made meanwhile by another program
    /// waits and marks the book again afterwards instead of being lost. The documents are read
    /// one by one, then written to disk in parallel.
    fn backup_books(&self, books: &[BookId]) -> Result<BackupSummary, LibraryError> {
        // `new_unchecked` takes `&Connection` rather than `&mut`, so `self.book` can run inside
        // the transaction. The transaction rolls back if dropped without `commit`.
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let custom_columns = self.custom_columns()?;
        let user_categories = self.user_categories()?;
        let mut summary = BackupSummary::default();
        // Each book's document and where it goes; `None` for a deleted book, which needs no
        // backup, only its mark dropped.
        let mut documents: Vec<(BookId, Option<(PathBuf, String)>)> =
            Vec::with_capacity(books.len());
        for &book in books {
            let record = match self.book(book) {
                Ok(record) => record,
                Err(LibraryError::BookNotFound(_)) => {
                    documents.push((book, None));
                    continue;
                }
                Err(error) => {
                    tracing::warn!(%book, %error, "could not read book for its metadata backup");
                    summary.failed += 1;
                    continue;
                }
            };
            let document = opf::render(
                &record,
                &self.links(book)?,
                &custom_columns,
                &user_categories,
            );
            documents.push((
                book,
                Some((self.root.join(&record.path).join(OPF_FILE), document)),
            ));
        }
        // `par_iter` spreads the file writes over every core (rayon). Only the file system is
        // borrowed in the closure: it is `Sync`, while the database connection is not.
        let files = self.files.as_ref();
        let written: Vec<(BookId, bool)> = documents
            .par_iter()
            .map(|(book, document)| {
                let Some((path, text)) = document else {
                    return (*book, false);
                };
                if let Err(error) = files.write_atomically(path, text.as_bytes()) {
                    tracing::warn!(%book, %error, "could not write metadata backup");
                    return (*book, true);
                }
                (*book, false)
            })
            .collect();
        let mut unmark =
            transaction.prepare_cached("DELETE FROM metadata_dirtied WHERE book = ?1")?;
        for (book, failed) in written {
            if failed {
                summary.failed += 1;
            } else {
                summary.written += 1;
                unmark.execute([book])?;
            }
        }
        drop(unmark);
        transaction.commit()?;
        Ok(summary)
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
    use crate::library::calibre::custom::test_support::create_column;
    use crate::library::calibre::files::LibraryFiles;
    use crate::library::calibre::test_support::{MemoryFiles, empty_library_with_files};
    use crate::library::model::CustomValue;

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
    fn custom_columns_are_backed_up() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        create_column(&library.conn, 1, ("read", "Read"), "bool", false, "{}");

        library.set_custom(BOOK, "read", Some(&CustomValue::Bool(true)))?;

        let opf = files.text(Path::new(OPF)).expect("backup written");
        assert!(opf.contains("<meta name=\"calibre:user_metadata:#read\""));
        assert!(opf.contains("&quot;#value#&quot;: true"));
        assert_eq!(marked(&library), 0);
        Ok(())
    }

    #[test]
    fn user_categories_are_backed_up_with_the_books_items() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        library.conn.execute_batch(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories',
                 '{\"Fav\": [[\"Herbert, Frank\", \"authors\", 0], [\"scifi\", \"tags\", 0],
                   [\"SCIFI\", \"tags\", 0], [\"4\", \"rating\", 0]], \"Empty\": []}');",
        )?;

        library.set_tags(BOOK, &["scifi"])?;

        let opf = files.text(Path::new(OPF)).expect("backup written");
        assert!(opf.contains(
            "<meta name=\"calibre:user_categories\" content=\"{&quot;Fav&quot;: \
             [[&quot;Herbert, Frank&quot;, &quot;authors&quot;], [&quot;scifi&quot;, \
             &quot;tags&quot;]], &quot;Empty&quot;: []}\"/>"
        ));
        assert_eq!(marked(&library), 0);
        Ok(())
    }

    #[test]
    fn empty_user_categories_write_no_entry() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        library.conn.execute_batch(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', '{ }');",
        )?;

        library.set_tags(BOOK, &["scifi"])?;

        let opf = files.text(Path::new(OPF)).expect("backup written");
        assert!(!opf.contains("user_categories"));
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
