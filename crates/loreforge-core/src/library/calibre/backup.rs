//! Writing `metadata.opf` backups for books whose metadata changed.
//!
//! Calibre records each changed book in `metadata_dirtied` and later rewrites that book's
//! `metadata.opf`, which `calibredb restore_database` can rebuild a library from. LoreForge
//! renders the backup right after each change and writes it on a background thread, so a change
//! returns without waiting for the disk; [`CalibreLibrary::backup_metadata`] catches up on books
//! changed elsewhere, and [`CalibreLibrary::flush_backups`] waits for the writes.
//!
//! A book's mark is cleared once its backup is on disk, and only if the book has not changed
//! since its backup was rendered (its `last_modified` is the same), so a change made meanwhile,
//! by LoreForge or by Calibre, is never left without a backup.

use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use rayon::prelude::*;
use rusqlite::{Transaction, TransactionBehavior};

use super::files::LibraryFiles;
use super::opf::{self, LinkMaps};
use super::read::ids_json;
use super::{CalibreLibrary, LibraryError, author_name_from_db};
use crate::library::ids::BookId;

/// File name of the backup inside a book folder.
pub const OPF_FILE: &str = "metadata.opf";

/// Links per category as [`opf::render`] expects them: Calibre's key, then the query returning
/// `(book, value, link)` rows for the books in the JSON array `?1`, in each book's order.
/// Languages are absent because Calibre leaves their links out of backups.
const LINK_QUERIES: [(&str, &str); 4] = [
    (
        "authors",
        "SELECT link.book, authors.name, authors.link FROM books_authors_link AS link \
         JOIN authors ON authors.id = link.author \
         WHERE link.book IN (SELECT value FROM json_each(?1)) AND authors.link != '' \
         ORDER BY link.id",
    ),
    (
        "publisher",
        "SELECT link.book, publishers.name, publishers.link FROM books_publishers_link AS link \
         JOIN publishers ON publishers.id = link.publisher \
         WHERE link.book IN (SELECT value FROM json_each(?1)) AND publishers.link != ''",
    ),
    (
        "series",
        "SELECT link.book, series.name, series.link FROM books_series_link AS link \
         JOIN series ON series.id = link.series \
         WHERE link.book IN (SELECT value FROM json_each(?1)) AND series.link != ''",
    ),
    (
        "tags",
        "SELECT link.book, tags.name, tags.link FROM books_tags_link AS link \
         JOIN tags ON tags.id = link.tag \
         WHERE link.book IN (SELECT value FROM json_each(?1)) AND tags.link != '' \
         ORDER BY link.id",
    ),
];

/// What writing backups did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackupSummary {
    /// Backups written.
    pub written: usize,
    /// Backups that could not be written, for example because the book folder is missing. These
    /// books stay marked, so a later run retries them.
    pub failed: usize,
}

/// One backup to write.
#[derive(Debug)]
struct Document {
    book: BookId,
    /// Where the backup goes.
    path: PathBuf,
    text: String,
    /// The book's `last_modified` as stored when the backup was rendered.
    stamp: Option<String>,
}

/// What became of one backup: its book, and its stamp if it was written.
type Outcome = (BookId, Option<Option<String>>);

/// The background thread that writes backups, started on first use.
#[derive(Debug)]
struct Worker {
    jobs: Sender<Vec<Document>>,
    results: Receiver<Vec<Outcome>>,
    handle: JoinHandle<()>,
}

/// Writes batches of backups on a background thread, in the order they are sent.
#[derive(Debug, Default)]
pub(super) struct BackupWriter {
    /// `OnceCell` starts the thread the first time a backup is sent, so a library that is only
    /// read never starts one.
    worker: OnceCell<Worker>,
    /// Batches sent whose outcomes have not been collected. `Cell` allows changing it through
    /// `&self`, as every change method that backs up holds only `&self` at that point.
    outstanding: Cell<usize>,
}

impl BackupWriter {
    /// Queue `batch` to be written with `files`.
    fn send(&self, files: &Arc<dyn LibraryFiles>, batch: Vec<Document>) {
        if batch.is_empty() {
            return;
        }
        let worker = self.worker.get_or_init(|| {
            let (jobs, job_queue) = mpsc::channel::<Vec<Document>>();
            let (result_queue, results) = mpsc::channel();
            let files = Arc::clone(files);
            let handle = std::thread::spawn(move || {
                // The loop ends when the library drops its sender.
                for batch in job_queue {
                    let outcomes: Vec<Outcome> = batch
                        .into_par_iter()
                        .map(|document| match files.write_atomically(&document.path, document.text.as_bytes()) {
                            Ok(()) => (document.book, Some(document.stamp)),
                            Err(error) => {
                                tracing::warn!(book = %document.book, %error, "could not write metadata backup");
                                (document.book, None)
                            }
                        })
                        .collect();
                    if result_queue.send(outcomes).is_err() {
                        break;
                    }
                }
            });
            Worker { jobs, results, handle }
        });
        if worker.jobs.send(batch).is_ok() {
            self.outstanding.set(self.outstanding.get() + 1);
        } else {
            tracing::warn!("the backup thread stopped; backups stay queued");
        }
    }

    /// The outcomes of the batches written so far; with `wait`, of every batch sent.
    fn collect(&self, wait: bool) -> Vec<Outcome> {
        let mut outcomes = Vec::new();
        let Some(worker) = self.worker.get() else {
            return outcomes;
        };
        while self.outstanding.get() > 0 {
            let batch = if wait {
                worker.results.recv().ok()
            } else {
                worker.results.try_recv().ok()
            };
            let Some(batch) = batch else {
                // Nothing finished yet, or the thread stopped (its batches are lost, so their
                // books stay marked).
                if wait {
                    self.outstanding.set(0);
                }
                break;
            };
            self.outstanding.set(self.outstanding.get() - 1);
            outcomes.extend(batch);
        }
        outcomes
    }
}

/// Dropping the writer lets its thread finish the queued batches, then waits for it.
impl Drop for BackupWriter {
    fn drop(&mut self) {
        if let Some(Worker {
            jobs,
            results,
            handle,
        }) = self.worker.take()
        {
            drop(jobs);
            drop(results);
            if handle.join().is_err() {
                tracing::warn!("the backup thread panicked");
            }
        }
    }
}

impl CalibreLibrary {
    /// Write `metadata.opf` for every book marked as changed, wait until every backup is on
    /// disk, and clear the marks.
    ///
    /// Changes made through LoreForge are backed up as they happen; this catches up on books
    /// changed by other programs or whose backup failed earlier.
    ///
    /// # Returns
    ///
    /// How many backups were written and how many failed (see [`BackupSummary`]), counting the
    /// backups of earlier changes that were still being written.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`] for a read-only library and [`LibraryError::Database`]
    /// if the marked books cannot be read. Failures for single books are counted in
    /// [`BackupSummary::failed`] instead.
    pub fn backup_metadata(&mut self) -> Result<BackupSummary, LibraryError> {
        self.ensure_writable()?;
        let mut summary = self.finish_backups(true)?;
        let marked: Vec<BookId> = self
            .conn
            .prepare_cached("SELECT book FROM metadata_dirtied ORDER BY book")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        summary.written += self.queue_backups(&marked)?;
        let finished = self.finish_backups(true)?;
        summary.written += finished.written;
        summary.failed += finished.failed;
        Ok(summary)
    }

    /// Wait until the backups of every change made so far are on disk, and clear the marks of
    /// the books backed up.
    ///
    /// # Returns
    ///
    /// How many of the waited-for backups were written and how many failed.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if the marks cannot be cleared.
    pub fn flush_backups(&self) -> Result<BackupSummary, LibraryError> {
        self.finish_backups(true)
    }

    /// Back up `books` right after a change. A failure only leaves a book marked, because the
    /// change itself has already been saved.
    pub(super) fn backup_after_change(&self, books: &[BookId]) {
        let queued = self
            .queue_backups(books)
            .and_then(|_| self.finish_backups(false));
        if let Err(error) = queued {
            tracing::warn!(%error, "could not back up metadata; the backups stay queued");
        }
    }

    /// Render the backups of `books` and send them to the background writer.
    ///
    /// # Returns
    ///
    /// How many of `books` no longer exist; their marks are cleared at once.
    fn queue_backups(&self, books: &[BookId]) -> Result<usize, LibraryError> {
        if books.is_empty() {
            return Ok(0);
        }
        // One read transaction, so every query sees the same state. `new_unchecked` takes
        // `&Connection` rather than `&mut`, so `self` can still be read inside it; it rolls
        // back (nothing to undo) when dropped.
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Deferred)?;
        let ids = ids_json(books);
        let records = self.books_by_id(books)?;
        let links = self.links(&ids)?;
        let stamps: HashMap<BookId, Option<String>> = transaction
            .prepare_cached(
                "SELECT id, last_modified FROM books WHERE id IN (SELECT value FROM json_each(?1))",
            )?
            .query_map([&ids], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let custom_columns = self.custom_columns()?;
        let user_categories = self.user_categories()?;
        // Rendering is pure computation, spread over every core with rayon; only plain data is
        // borrowed in the closure (the database connection cannot be shared between threads).
        let root = &self.root;
        let no_links = empty_links();
        let documents: Vec<Document> = records
            .par_iter()
            .map(|record| Document {
                book: record.id,
                path: root.join(&record.path).join(OPF_FILE),
                text: opf::render(
                    record,
                    links.get(&record.id).unwrap_or(&no_links),
                    &custom_columns,
                    &user_categories,
                ),
                stamp: stamps.get(&record.id).cloned().flatten(),
            })
            .collect();
        drop(transaction);
        // A deleted book needs no backup, only its mark dropped.
        let deleted: Vec<BookId> = books
            .iter()
            .copied()
            .filter(|book| {
                records
                    .binary_search_by_key(book, |record| record.id)
                    .is_err()
            })
            .collect();
        let mut unmark = self
            .conn
            .prepare_cached("DELETE FROM metadata_dirtied WHERE book = ?1")?;
        for book in &deleted {
            unmark.execute([book])?;
        }
        self.backups.send(&self.files, documents);
        Ok(deleted.len())
    }

    /// Collect the outcomes of backups written so far (with `wait`, of all of them) and clear
    /// the marks of the books written and unchanged since their backups were rendered.
    pub(super) fn finish_backups(&self, wait: bool) -> Result<BackupSummary, LibraryError> {
        let outcomes = self.backups.collect(wait);
        let mut summary = BackupSummary::default();
        if outcomes.is_empty() {
            return Ok(summary);
        }
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        {
            let mut unmark = transaction.prepare_cached(
                "DELETE FROM metadata_dirtied WHERE book = ?1 \
                 AND (SELECT last_modified FROM books WHERE id = ?1) IS ?2",
            )?;
            for (book, stamp) in outcomes {
                match stamp {
                    Some(stamp) => {
                        summary.written += 1;
                        unmark.execute(rusqlite::params![book, stamp])?;
                    }
                    None => summary.failed += 1,
                }
            }
        }
        transaction.commit()?;
        Ok(summary)
    }

    /// The links attached to the values the books in the JSON array `ids` use, by book.
    fn links(&self, ids: &str) -> Result<HashMap<BookId, LinkMaps>, LibraryError> {
        let mut links: HashMap<BookId, LinkMaps> = HashMap::new();
        for (position, &(category, sql)) in LINK_QUERIES.iter().enumerate() {
            let mut statement = self.conn.prepare_cached(sql)?;
            let mut rows = statement.query([ids])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(1)?;
                let name = if category == "authors" {
                    author_name_from_db(name)
                } else {
                    name
                };
                links.entry(row.get(0)?).or_insert_with(empty_links)[position]
                    .1
                    .push((name, row.get(2)?));
            }
        }
        Ok(links)
    }
}

/// Every link category, with no links.
fn empty_links() -> LinkMaps {
    LINK_QUERIES
        .iter()
        .map(|&(category, _)| (category, Vec::new()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::library::calibre::custom::test_support::create_column;
    use crate::library::calibre::files::LibraryFiles;
    use crate::library::calibre::test_support::{MemoryFiles, empty_library_with_files, read_only};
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

        library.flush_backups()?;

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
    fn a_change_made_while_writing_keeps_the_mark() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        library.set_tags(BOOK, &["scifi"])?;
        library.flush_backups()?;
        // Queue the book's backup directly, so nothing collects its outcome yet (a change
        // would collect it as soon as the writer finished, which can be before it returns).
        library
            .conn
            .execute("INSERT INTO metadata_dirtied (book) VALUES (1)", [])?;
        library.queue_backups(&[BOOK])?;
        // Another program changes the book before the backup's mark is cleared.
        library.conn.execute(
            "UPDATE books SET last_modified = '2030-01-01 00:00:00+00:00' WHERE id = 1",
            [],
        )?;

        let summary = library.flush_backups()?;

        assert_eq!(
            summary,
            BackupSummary {
                written: 1,
                failed: 0
            }
        );
        assert!(files.text(Path::new(OPF)).is_some());
        assert_eq!(marked(&library), 1);
        library.backup_metadata()?;
        assert_eq!(marked(&library), 0);
        Ok(())
    }

    #[test]
    fn dropping_the_library_finishes_its_backups() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();

        library.set_tags(BOOK, &["scifi"])?;
        drop(library);

        let opf = files.text(Path::new(OPF)).expect("backup written");
        assert!(opf.contains("<dc:subject>scifi</dc:subject>"));
        Ok(())
    }

    #[test]
    fn renamed_book_backup_lands_in_new_folder() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();

        library.set_title(BOOK, "Dune Messiah")?;

        library.flush_backups()?;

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

        library.flush_backups()?;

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

        library.flush_backups()?;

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

        library.flush_backups()?;

        let opf = files.text(Path::new(OPF)).expect("backup written");
        assert!(!opf.contains("user_categories"));
        Ok(())
    }

    #[test]
    fn read_only_library_refuses_catch_up() {
        let (library, _files) = library_with_dune();
        let mut library = read_only(library);

        assert!(matches!(
            library.backup_metadata(),
            Err(LibraryError::ReadOnly)
        ));
    }
}
