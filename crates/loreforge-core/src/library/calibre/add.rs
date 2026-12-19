//! Adding books to a Calibre library.
//!
//! Each book gets a `books` row exactly like the one `calibredb add` writes, a folder named by
//! [`layout`](super::layout), and a copy of each of its files under Calibre's file name. The
//! original files are never moved or changed.
//!
//! Duplicates are found two ways before anything is written:
//!
//! * the same title and an author in common, compared loosely (case, accents, punctuation, a
//!   leading article and author name order are ignored), much like Calibre's own check;
//! * the same file contents as a file already in the library. Only files of exactly the same
//!   size are hashed, and the hashes of library files are cached in LoreForge's own database
//!   (see [`sidecar`](super::sidecar)), so most adds hash nothing at all.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::PathBuf;

use deunicode::deunicode_char;
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::cover::{COVER_FILE, JPEG_START};
use super::files::{ContentHash, FileStamp, LibraryFiles};
use super::layout::{book_folder, file_stem};
use super::write::{
    PUBLISHERS, SERIES, TAGS, UNKNOWN, link_authors, mark_dirty, non_blank, replace_links,
    unique_names, write_comments, write_identifier, write_languages, write_rating,
};
use super::{
    CalibreLibrary, LibraryError, UNDEFINED_DATE_TEXT, author_name_from_db, format_timestamp,
};
use crate::library::ids::BookId;
use crate::library::import::NewBook;

/// What to do with a book that looks like one already in the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Duplicates {
    /// Do not add it; report the existing book instead.
    #[default]
    Skip,
    /// Add it anyway.
    Add,
}

/// Why a book was taken for a duplicate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateReason {
    /// Same title and at least one author in common.
    TitleAndAuthor,
    /// One of its files has exactly the contents of a file already in the library.
    SameFile,
}

/// The result of adding one book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddOutcome {
    /// The book was added under this id.
    Added(BookId),
    /// The book was not added because it matches `existing`.
    Duplicate {
        /// The book already in the library.
        existing: BookId,
        /// What matched.
        reason: DuplicateReason,
    },
}

impl CalibreLibrary {
    /// Add books to the library, copying their files in.
    ///
    /// Each book is added in its own transaction: a failure (say, an unreadable file) leaves no
    /// trace of that book and does not stop the others. Books earlier in `books` count when
    /// looking for duplicates of later ones.
    ///
    /// # Arguments
    ///
    /// * `books` - The books to add, e.g. from [`scan_folder`](crate::library::import::scan_folder).
    /// * `duplicates` - Whether books matching an existing one are skipped or added anyway.
    ///
    /// # Returns
    ///
    /// One result per book, in order: what happened, or why that book could not be added.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`] for a read-only library, and
    /// [`LibraryError::Database`] if the existing books cannot be read.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use loreforge_core::library::calibre::{CalibreLibrary, Duplicates, OpenMode};
    /// use loreforge_core::library::import::{FileNamePattern, scan_folder};
    ///
    /// let mut library = CalibreLibrary::open("C:/Books/Calibre Library", OpenMode::ReadWrite)?;
    /// let found = scan_folder("C:/Downloads".as_ref(), true, &FileNamePattern::default())?;
    /// for outcome in library.add_books(&found, Duplicates::Skip)? {
    ///     println!("{outcome:?}");
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn add_books(
        &mut self,
        books: &[NewBook],
        duplicates: Duplicates,
    ) -> Result<Vec<Result<AddOutcome, LibraryError>>, LibraryError> {
        self.ensure_writable()?;
        let mut index = DuplicateIndex::load(&self.conn)?;
        Ok(books
            .iter()
            .map(|book| self.add_one(book, duplicates, &mut index))
            .collect())
    }

    /// Add one book (see [`Self::add_books`]).
    fn add_one(
        &mut self,
        book: &NewBook,
        duplicates: Duplicates,
        index: &mut DuplicateIndex,
    ) -> Result<AddOutcome, LibraryError> {
        let title = match book.title.trim() {
            "" => UNKNOWN,
            title => title,
        };
        let author_refs: Vec<&str> = book.authors.iter().map(String::as_str).collect();
        let mut authors = unique_names(&author_refs);
        if authors.is_empty() {
            authors.push(UNKNOWN);
        }
        let sources = self.source_files(&book.files)?;

        let mut incoming_hashes: Vec<Option<ContentHash>> = vec![None; sources.len()];
        if duplicates == Duplicates::Skip {
            if let Some(existing) = index.same_title_and_author(&self.conn, title, &authors)? {
                return Ok(AddOutcome::Duplicate {
                    existing,
                    reason: DuplicateReason::TitleAndAuthor,
                });
            }
            for (source, hash) in sources.iter().zip(&mut incoming_hashes) {
                if let Some(existing) = self.same_contents(source, hash, index)? {
                    return Ok(AddOutcome::Duplicate {
                        existing,
                        reason: DuplicateReason::SameFile,
                    });
                }
            }
        }

        let (id, stored) = self.insert_book(title, &authors, book, &sources)?;
        self.backup_after_change(&[id]);
        // The hashes computed for the duplicate check describe the new copies too; keep them.
        for (file, hash) in stored.iter().zip(&incoming_hashes) {
            if let Some(hash) = hash {
                self.remember_hash(id, file, hash);
            }
        }
        index.insert(id, title, sources.iter().map(|source| source.size));
        Ok(AddOutcome::Added(id))
    }

    /// Check the book's files and work out their formats, keeping the first file per format.
    fn source_files(&self, paths: &[PathBuf]) -> Result<Vec<SourceFile>, LibraryError> {
        let mut sources: Vec<SourceFile> = Vec::with_capacity(paths.len());
        for path in paths {
            let format = path
                .extension()
                .map(|extension| extension.to_string_lossy().to_ascii_uppercase())
                .filter(|format| !format.is_empty())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("{} has no extension to tell its format", path.display()),
                    )
                })?;
            if sources.iter().any(|source| source.format == format) {
                continue;
            }
            let stamp = self.files.stamp(path)?;
            sources.push(SourceFile {
                path: path.clone(),
                format,
                size: stamp.size,
            });
        }
        if sources.is_empty() {
            return Err(LibraryError::NoFiles);
        }
        Ok(sources)
    }

    /// The book holding a file with the same contents as `source`, if any. `hash` caches the
    /// source's hash, which is only computed when some library file has the same size.
    fn same_contents(
        &mut self,
        source: &SourceFile,
        hash: &mut Option<ContentHash>,
        index: &DuplicateIndex,
    ) -> Result<Option<BookId>, LibraryError> {
        let candidates = index.files_of_size(self, source.size)?;
        for candidate in &candidates {
            // A file Calibre lists but that is missing or changed size cannot match.
            let Ok(stamp) = self.files.stamp(&candidate.path) else {
                continue;
            };
            if stamp.size != source.size {
                continue;
            }
            let source_hash = match hash {
                Some(known) => *known,
                None => *hash.insert(self.files.content_hash(&source.path)?),
            };
            if self.library_file_hash(candidate, stamp)? == source_hash {
                return Ok(Some(candidate.book));
            }
        }
        Ok(None)
    }

    /// The hash of a library file, from the sidecar cache when it is still valid.
    fn library_file_hash(
        &mut self,
        file: &StoredFile,
        stamp: FileStamp,
    ) -> Result<ContentHash, LibraryError> {
        if let Some(cached) = self
            .sidecar()?
            .cached_hash(file.book, &file.format, stamp)?
        {
            return Ok(cached);
        }
        let hash = self.files.content_hash(&file.path)?;
        self.sidecar()?
            .store_hash(file.book, &file.format, stamp, &hash)?;
        Ok(hash)
    }

    /// Cache the hash of a just-added file; failing only costs a recomputation later.
    fn remember_hash(&mut self, book: BookId, file: &StoredFile, hash: &ContentHash) {
        let result = match self.files.stamp(&file.path) {
            Ok(stamp) => self
                .sidecar()
                .and_then(|sidecar| sidecar.store_hash(book, &file.format, stamp, hash)),
            Err(error) => Err(error.into()),
        };
        if let Err(error) = result {
            tracing::warn!(%book, %error, "could not cache file hash");
        }
    }

    /// Create the book's rows (with `title`, `authors` and the rest of `book`'s metadata),
    /// folder and file copies in one transaction, undoing the copies if anything fails.
    fn insert_book(
        &mut self,
        title: &str,
        authors: &[&str],
        book: &NewBook,
        sources: &[SourceFile],
    ) -> Result<(BookId, Vec<StoredFile>), LibraryError> {
        let transaction = self.conn.transaction()?;
        let now = format_timestamp(Timestamp::now());
        // The insert trigger fills in the title sort and a fresh uuid.
        transaction.execute(
            "INSERT INTO books(title, series_index, author_sort, timestamp, pubdate, \
             last_modified, path, has_cover) VALUES (?1, ?2, '', ?3, ?4, ?3, '', 0)",
            params![
                title,
                book.series_index.unwrap_or(1.0),
                now,
                book.published
                    .map_or_else(|| UNDEFINED_DATE_TEXT.to_owned(), format_timestamp)
            ],
        )?;
        let id = BookId::new(transaction.last_insert_rowid());
        link_authors(&transaction, id, authors)?;
        if let Some(series) = non_blank(book.series.as_deref()) {
            replace_links(&transaction, id, SERIES, &[series])?;
        }
        if let Some(publisher) = non_blank(book.publisher.as_deref()) {
            replace_links(&transaction, id, PUBLISHERS, &[publisher])?;
        }
        let tags: Vec<&str> = book.tags.iter().map(String::as_str).collect();
        replace_links(&transaction, id, TAGS, &unique_names(&tags))?;
        write_languages(&transaction, id, &book.languages)?;
        write_rating(&transaction, id, book.rating)?;
        for (scheme, value) in &book.identifiers {
            write_identifier(&transaction, id, scheme, value)?;
        }
        write_comments(&transaction, id, book.comments.as_deref())?;
        // A sort given by the book file wins over the derived one, as in Calibre.
        if let Some(sort) = non_blank(book.title_sort.as_deref()) {
            transaction
                .prepare_cached("UPDATE books SET sort = ?1 WHERE id = ?2")?
                .execute(params![sort, id])?;
        }
        if let Some(sort) = non_blank(book.author_sort.as_deref()) {
            transaction
                .prepare_cached("UPDATE books SET author_sort = ?1 WHERE id = ?2")?
                .execute(params![sort, id])?;
        }
        let cover = book
            .cover
            .as_deref()
            .filter(|jpeg| jpeg.starts_with(&JPEG_START));
        if cover.is_some() {
            transaction
                .prepare_cached("UPDATE books SET has_cover = 1 WHERE id = ?1")?
                .execute([id])?;
        }

        let folder = book_folder(id, title, authors[0]);
        transaction.execute(
            "UPDATE books SET path = ?1 WHERE id = ?2",
            params![folder, id],
        )?;
        let mut copies = Copies::new(self.files.as_ref(), self.root.join(&folder));
        let stored = copies
            .copy_all(&transaction, id, &file_stem(title, authors[0]), sources)
            .and_then(|stored| {
                if let Some(jpeg) = cover {
                    copies.write_cover(jpeg)?;
                }
                Ok(stored)
            });
        let committed = stored.and_then(|stored| {
            mark_dirty(&transaction, id)?;
            transaction.commit()?;
            Ok(stored)
        });
        match committed {
            Ok(stored) => Ok((id, stored)),
            Err(error) => {
                // Dropping the uncommitted transaction rolls the rows back; remove the copies.
                copies.undo();
                Err(error)
            }
        }
    }
}

/// A file about to be added.
#[derive(Debug, Clone)]
struct SourceFile {
    path: PathBuf,
    /// Upper-case format, e.g. "EPUB".
    format: String,
    size: u64,
}

/// A file stored in the library.
#[derive(Debug, Clone)]
struct StoredFile {
    book: BookId,
    format: String,
    path: PathBuf,
}

/// The files copied into a new book's folder so far, so they can be removed again.
struct Copies<'files> {
    files: &'files dyn LibraryFiles,
    folder: PathBuf,
    copied: Vec<PathBuf>,
}

impl<'files> Copies<'files> {
    fn new(files: &'files dyn LibraryFiles, folder: PathBuf) -> Self {
        Self {
            files,
            folder,
            copied: Vec::new(),
        }
    }

    /// Copy every source into the folder as `stem.format` and record it in `data`.
    fn copy_all(
        &mut self,
        transaction: &Transaction<'_>,
        book: BookId,
        stem: &str,
        sources: &[SourceFile],
    ) -> Result<Vec<StoredFile>, LibraryError> {
        self.files.create_dir_all(&self.folder)?;
        let mut stored = Vec::with_capacity(sources.len());
        for source in sources {
            let target = self
                .folder
                .join(format!("{stem}.{}", source.format.to_ascii_lowercase()));
            self.files.copy_new(&source.path, &target)?;
            self.copied.push(target.clone());
            transaction
                .prepare_cached(
                    "INSERT INTO data(book, format, uncompressed_size, name) \
                     VALUES (?1, ?2, ?3, ?4)",
                )?
                .execute(params![
                    book,
                    source.format,
                    i64::try_from(source.size).unwrap_or(i64::MAX),
                    stem
                ])?;
            stored.push(StoredFile {
                book,
                format: source.format.clone(),
                path: target,
            });
        }
        Ok(stored)
    }

    /// Write the book's `cover.jpg`.
    fn write_cover(&mut self, jpeg: &[u8]) -> Result<(), LibraryError> {
        let path = self.folder.join(COVER_FILE);
        self.files.write_atomically(&path, jpeg)?;
        self.copied.push(path);
        Ok(())
    }

    /// Remove the copies and the folders they created, if now empty. Best effort: the error
    /// that caused the undo is the one worth reporting.
    fn undo(self) {
        for path in &self.copied {
            let _ = self.files.remove_file(path);
        }
        let _ = self.files.remove_dir_if_empty(&self.folder);
        if let Some(author_folder) = self.folder.parent() {
            let _ = self.files.remove_dir_if_empty(author_folder);
        }
    }
}

/// What is already in the library, for finding duplicates without a query per book.
///
/// Holds only 64-bit hashes of loose title keys and file sizes, so indexing a large library is
/// cheap; the few books that match are then checked in full against the database, which also
/// rules out hash collisions.
#[derive(Debug, Default)]
struct DuplicateIndex {
    /// Hash of a loose title key to the books with that key.
    titles: HashMap<u64, Vec<BookId>>,
    /// File size to the books holding a file of that size.
    sizes: HashMap<u64, Vec<BookId>>,
}

impl DuplicateIndex {
    /// Index every book's title and file sizes.
    fn load(conn: &Connection) -> Result<Self, LibraryError> {
        let mut index = Self::default();
        let mut key = String::new();
        let mut statement = conn.prepare("SELECT id, title FROM books")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            // `get_ref` borrows the text from SQLite instead of copying it into a new String.
            let title = row.get_ref(1)?.as_str().unwrap_or_default();
            title_key_into(title, &mut key);
            index
                .titles
                .entry(hash_of(&key))
                .or_default()
                .push(row.get(0)?);
        }
        let mut statement = conn.prepare("SELECT book, uncompressed_size FROM data")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            if let Ok(size) = u64::try_from(row.get::<_, i64>(1)?) {
                index.sizes.entry(size).or_default().push(row.get(0)?);
            }
        }
        Ok(index)
    }

    /// A book with the same loose title and at least one loose author in common.
    fn same_title_and_author(
        &self,
        conn: &Connection,
        title: &str,
        authors: &[&str],
    ) -> Result<Option<BookId>, LibraryError> {
        let mut wanted_title = String::new();
        title_key_into(title, &mut wanted_title);
        let Some(candidates) = self.titles.get(&hash_of(&wanted_title)) else {
            return Ok(None);
        };
        let wanted_authors: Vec<String> = authors.iter().map(|author| author_key(author)).collect();
        let mut existing_title = String::new();
        for &book in candidates {
            let title: Option<String> = conn
                .prepare_cached("SELECT title FROM books WHERE id = ?1")?
                .query_row([book], |row| row.get(0))
                .optional()?;
            let Some(title) = title else { continue };
            title_key_into(&title, &mut existing_title);
            if existing_title != wanted_title {
                continue;
            }
            let names: Vec<String> = conn
                .prepare_cached(
                    "SELECT authors.name FROM books_authors_link AS link \
                     JOIN authors ON authors.id = link.author WHERE link.book = ?1",
                )?
                .query_map([book], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if names
                .into_iter()
                .any(|name| wanted_authors.contains(&author_key(&author_name_from_db(name))))
            {
                return Ok(Some(book));
            }
        }
        Ok(None)
    }

    /// The library files of exactly `size` bytes.
    fn files_of_size(
        &self,
        library: &CalibreLibrary,
        size: u64,
    ) -> Result<Vec<StoredFile>, LibraryError> {
        let Some(books) = self.sizes.get(&size) else {
            return Ok(Vec::new());
        };
        let mut files = Vec::new();
        let mut statement = library.conn.prepare_cached(
            "SELECT data.format, data.name, books.path FROM data \
             JOIN books ON books.id = data.book \
             WHERE data.book = ?1 AND data.uncompressed_size = ?2",
        )?;
        for &book in books {
            let mut rows =
                statement.query(params![book, i64::try_from(size).unwrap_or(i64::MAX)])?;
            while let Some(row) = rows.next()? {
                let format: String = row.get(0)?;
                let name: String = row.get(1)?;
                let folder: String = row.get(2)?;
                let path = library
                    .root
                    .join(folder)
                    .join(format!("{name}.{}", format.to_ascii_lowercase()));
                files.push(StoredFile { book, format, path });
            }
        }
        Ok(files)
    }

    /// Record a newly added book so later books in the same batch are checked against it.
    fn insert(&mut self, book: BookId, title: &str, sizes: impl Iterator<Item = u64>) {
        let mut key = String::new();
        title_key_into(title, &mut key);
        self.titles.entry(hash_of(&key)).or_default().push(book);
        for size in sizes {
            self.sizes.entry(size).or_default().push(book);
        }
    }
}

/// A 64-bit hash of `key` for the in-memory index.
fn hash_of(key: &str) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish()
}

/// Write the loose form of `text` into `out` (replacing its contents): ASCII lower case words
/// separated by single spaces, with accents transliterated and punctuation dropped.
fn loose_text_into(text: &str, out: &mut String) {
    out.clear();
    let mut gap = false;
    for character in text.chars() {
        if character.is_ascii() {
            push_loose(out, &mut gap, character);
        } else if let Some(ascii) = deunicode_char(character) {
            ascii
                .chars()
                .for_each(|transliterated| push_loose(out, &mut gap, transliterated));
        } else {
            gap = true;
        }
    }
}

/// Append one ASCII character to a loose key: letters and digits in lower case, anything else
/// as a word break.
fn push_loose(out: &mut String, gap: &mut bool, character: char) {
    if character.is_ascii_alphanumeric() {
        if *gap && !out.is_empty() {
            out.push(' ');
        }
        *gap = false;
        out.push(character.to_ascii_lowercase());
    } else {
        *gap = true;
    }
}

/// A title compared loosely (see [`loose_text_into`]), also ignoring a leading article.
fn title_key_into(title: &str, out: &mut String) {
    loose_text_into(title, out);
    // The space after the article only exists when another word follows, so a title that is
    // only "The" keeps it.
    let article = ["a ", "an ", "the "]
        .into_iter()
        .find(|article| out.starts_with(article));
    if let Some(article) = article {
        out.drain(..article.len());
    }
}

/// An author compared loosely; word order is ignored too, so "Herbert, Frank" matches
/// "Frank Herbert".
fn author_key(author: &str) -> String {
    let mut loose = String::new();
    loose_text_into(author, &mut loose);
    let mut words: Vec<&str> = loose.split(' ').collect();
    words.sort_unstable();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::library::calibre::test_support::{MemoryFiles, empty_library_with_files};
    use crate::library::model::Rating;

    fn library() -> (CalibreLibrary, Arc<MemoryFiles>) {
        let (library, files) = empty_library_with_files();
        files.add_file_with(Path::new("in/Dune - Frank Herbert.epub"), b"spice");
        files.add_file_with(Path::new("in/Dune - Frank Herbert.pdf"), b"spice pdf");
        files.add_file_with(Path::new("in/copy.epub"), b"spice");
        files.add_file_with(Path::new("in/other.epub"), b"sand!");
        (library, files)
    }

    fn new_book(files: &[&str]) -> NewBook {
        NewBook::from_files(files.iter().map(PathBuf::from).collect())
    }

    fn added(outcome: Result<AddOutcome, LibraryError>) -> BookId {
        match outcome {
            Ok(AddOutcome::Added(id)) => id,
            other => panic!("expected an added book, got {other:?}"),
        }
    }

    #[test]
    fn adds_book_like_calibre() -> Result<(), LibraryError> {
        let (mut library, files) = library();

        let outcomes = library.add_books(
            &[new_book(&[
                "in/Dune - Frank Herbert.epub",
                "in/Dune - Frank Herbert.pdf",
            ])],
            Duplicates::Skip,
        )?;

        let id = added(outcomes.into_iter().next().expect("one outcome"));
        let book = library.book(id)?;
        assert_eq!(book.title, "Dune");
        assert_eq!(book.title_sort, "Dune");
        assert_eq!(book.authors[0].name, "Frank Herbert");
        assert_eq!(book.author_sort, "Herbert, Frank");
        assert_eq!(book.path, "Frank Herbert/Dune (1)");
        assert!(book.uuid.is_some());
        assert!(book.added.is_some());
        assert_eq!(book.published, None);
        let formats: Vec<&str> = book.files.iter().map(|file| file.format.as_str()).collect();
        assert_eq!(formats, ["EPUB", "PDF"]);
        assert_eq!(book.files[0].size_bytes, 5);
        let folder = Path::new("library/Frank Herbert/Dune (1)");
        assert_eq!(
            files
                .text(&folder.join("Dune - Frank Herbert.epub"))
                .as_deref(),
            Some("spice")
        );
        assert!(files.exists(&folder.join("Dune - Frank Herbert.pdf")));
        assert!(files.exists(&folder.join("metadata.opf")), "backup written");
        assert!(
            files.exists(Path::new("in/Dune - Frank Herbert.epub")),
            "source kept"
        );
        Ok(())
    }

    #[test]
    fn same_title_and_author_is_a_duplicate() -> Result<(), LibraryError> {
        let (mut library, _files) = library();
        let first = new_book(&["in/Dune - Frank Herbert.epub"]);
        let mut second = new_book(&["in/other.epub"]);
        second.title = "the  DUNE!".to_owned();
        second.authors = vec!["Herbert, Frank".to_owned()];

        let outcomes = library.add_books(&[first, second], Duplicates::Skip)?;

        let Ok(AddOutcome::Added(id)) = outcomes[0] else {
            panic!("first book added: {:?}", outcomes[0]);
        };
        assert!(matches!(
            outcomes[1],
            Ok(AddOutcome::Duplicate { existing, reason: DuplicateReason::TitleAndAuthor })
                if existing == id
        ));
        assert_eq!(library.books()?.len(), 1);
        Ok(())
    }

    #[test]
    fn same_contents_is_a_duplicate_and_hashes_only_size_matches() -> Result<(), LibraryError> {
        let (mut library, files) = library();
        let original = new_book(&["in/Dune - Frank Herbert.epub"]);
        let different = new_book(&["in/other.epub"]);
        let copy = new_book(&["in/copy.epub"]);

        let first = library.add_books(&[original], Duplicates::Skip)?;
        let hashes_before = files.hash_calls.load(Ordering::Relaxed);
        let rest = library.add_books(&[different, copy], Duplicates::Skip)?;

        let id = added(first.into_iter().next().expect("one outcome"));
        assert!(matches!(rest[0], Ok(AddOutcome::Added(_))));
        assert!(matches!(
            rest[1],
            Ok(AddOutcome::Duplicate { existing, reason: DuplicateReason::SameFile })
                if existing == id
        ));
        // "sand!" has the size of the library's "spice", so both were hashed (2). The exact
        // copy then needed only its own hash (3): the library file's came from the cache.
        assert_eq!(files.hash_calls.load(Ordering::Relaxed) - hashes_before, 3);
        Ok(())
    }

    #[test]
    fn duplicates_can_be_added_anyway() -> Result<(), LibraryError> {
        let (mut library, _files) = library();
        let book = new_book(&["in/Dune - Frank Herbert.epub"]);

        let outcomes = library.add_books(&[book.clone(), book], Duplicates::Add)?;

        assert!(
            outcomes
                .iter()
                .all(|outcome| matches!(outcome, Ok(AddOutcome::Added(_))))
        );
        assert_eq!(library.book(BookId::new(2))?.path, "Frank Herbert/Dune (2)");
        Ok(())
    }

    #[test]
    fn failed_copy_leaves_no_trace_and_others_continue() -> Result<(), LibraryError> {
        let (mut library, files) = library();
        *files.fail_path.lock().expect("lock") = Some(PathBuf::from(
            "library/Frank Herbert/Dune (1)/Dune - Frank Herbert.pdf",
        ));

        let outcomes = library.add_books(
            &[
                new_book(&[
                    "in/Dune - Frank Herbert.epub",
                    "in/Dune - Frank Herbert.pdf",
                ]),
                new_book(&["in/other.epub"]),
            ],
            Duplicates::Skip,
        )?;

        assert!(outcomes[0].is_err());
        assert!(matches!(outcomes[1], Ok(AddOutcome::Added(_))));
        let books = library.books()?;
        assert_eq!(books.len(), 1, "failed book rolled back");
        assert!(
            !files.exists(Path::new("library/Frank Herbert")),
            "copies removed"
        );
        Ok(())
    }

    #[test]
    fn missing_files_and_unknown_formats_are_reported() -> Result<(), LibraryError> {
        let (mut library, files) = library();
        files.add_file_with(Path::new("in/README"), b"x");

        let outcomes = library.add_books(
            &[
                NewBook::default(),
                new_book(&["in/missing.epub"]),
                new_book(&["in/README"]),
            ],
            Duplicates::Skip,
        )?;

        assert!(matches!(outcomes[0], Err(LibraryError::NoFiles)));
        assert!(matches!(outcomes[1], Err(LibraryError::Io(_))));
        assert!(matches!(outcomes[2], Err(LibraryError::Io(_))));
        assert_eq!(library.books()?.len(), 0);
        Ok(())
    }

    #[test]
    fn file_name_metadata_is_stored() -> Result<(), LibraryError> {
        /// The start of a JPEG file, enough to be stored as a cover.
        const COVER: [u8; 7] = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
        let (mut library, files) = library();
        let published = "1969-10-15T00:00:00Z".parse().expect("valid timestamp");
        let book = NewBook {
            title: "Dune Messiah".to_owned(),
            authors: vec!["Frank Herbert".to_owned()],
            series: Some("Dune".to_owned()),
            series_index: Some(2.0),
            publisher: Some("Putnam".to_owned()),
            published: Some(published),
            identifiers: [("isbn".to_owned(), "978-0399101403".to_owned())].into(),
            comments: Some("The sequel.".to_owned()),
            title_sort: Some("Messiah, Dune".to_owned()),
            author_sort: Some("Herbert, F.".to_owned()),
            tags: vec!["sf".to_owned(), "SF".to_owned()],
            languages: vec!["eng".to_owned()],
            rating: Rating::from_half_stars(8),
            cover: Some(COVER.to_vec()),
            files: vec![PathBuf::from("in/other.epub")],
        };

        let id = added(library.add_books(&[book], Duplicates::Skip)?.remove(0));

        let stored = library.book(id)?;
        let series = stored.series.clone().expect("a series");
        assert_eq!((series.name.as_str(), series.index), ("Dune", 2.0));
        assert_eq!(stored.publisher.as_deref(), Some("Putnam"));
        assert_eq!(stored.published, Some(published));
        assert_eq!(stored.identifiers["isbn"], "978-0399101403");
        assert_eq!(stored.comments.as_deref(), Some("The sequel."));
        assert_eq!(stored.title_sort, "Messiah, Dune");
        assert_eq!(stored.author_sort, "Herbert, F.");
        assert_eq!(stored.tags, ["sf"]);
        assert_eq!(stored.languages, ["eng"]);
        assert_eq!(stored.rating, Rating::from_half_stars(8));
        let cover = library.cover_path(&stored).expect("a cover");
        assert_eq!(files.bytes(&cover).as_deref(), Some(&COVER[..]));
        Ok(())
    }

    #[test]
    fn unknown_title_and_author_fall_back_like_calibre() -> Result<(), LibraryError> {
        let (mut library, _files) = library();
        let book = NewBook {
            title: "  ".to_owned(),
            authors: Vec::new(),
            files: vec![PathBuf::from("in/other.epub")],
            ..NewBook::default()
        };

        let id = added(library.add_books(&[book], Duplicates::Skip)?.remove(0));

        let stored = library.book(id)?;
        assert_eq!(
            (stored.title.as_str(), stored.authors[0].name.as_str()),
            ("Unknown", "Unknown")
        );
        assert_eq!(stored.path, "Unknown/Unknown (1)");
        Ok(())
    }

    fn title_key(title: &str) -> String {
        let mut key = String::new();
        title_key_into(title, &mut key);
        key
    }

    #[test]
    fn loose_keys_ignore_case_accents_articles_and_order() {
        assert_eq!(title_key("The Dune: Messiah!"), "dune messiah");
        assert_eq!(title_key("  Émile -- Zola  "), "emile zola");
        assert_eq!(title_key("The"), "the", "a lone article is the title");
        assert_eq!(title_key("Theory"), "theory");
        assert_eq!(author_key("Herbert, Frank"), author_key("frank HERBERT"));
    }
}
