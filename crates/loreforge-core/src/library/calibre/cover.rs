//! Book covers in a Calibre library: `cover.jpg` in each book's folder, flagged by the
//! `has_cover` column.

use std::io;
use std::path::PathBuf;

use rusqlite::{OptionalExtension, params};

use super::write::mark_dirty;
use super::{CalibreLibrary, LibraryError};
use crate::library::ids::BookId;
use crate::library::model::Book;

/// File name of a book's cover inside its folder.
pub const COVER_FILE: &str = "cover.jpg";

/// The bytes every JPEG file starts with: the start-of-image marker and the next marker's `FF`.
pub(super) const JPEG_START: [u8; 3] = [0xFF, 0xD8, 0xFF];

impl CalibreLibrary {
    /// Where `book`'s cover is stored, or `None` if the book has no cover.
    ///
    /// # Arguments
    ///
    /// * `book` - A book loaded from this library.
    #[must_use]
    pub fn cover_path(&self, book: &Book) -> Option<PathBuf> {
        book.has_cover
            .then(|| self.root.join(&book.path).join(COVER_FILE))
    }

    /// Give `book` a new cover, replacing any it has, as Calibre's "Change cover" does with a
    /// JPEG: the image is stored as it is in `cover.jpg`, and the book is marked as changed.
    ///
    /// Convert other images to JPEG first (Calibre converts them at quality 90 on white).
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `jpeg` - The cover, a JPEG file's bytes.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::NotJpeg`] if `jpeg` is not a JPEG, [`LibraryError::ReadOnly`],
    /// [`LibraryError::BookNotFound`], [`LibraryError::Io`] if the file cannot be written (the
    /// database is then left unchanged), or [`LibraryError::Database`].
    pub fn set_cover(&mut self, book: BookId, jpeg: &[u8]) -> Result<(), LibraryError> {
        if !jpeg.starts_with(&JPEG_START) {
            return Err(LibraryError::NotJpeg);
        }
        self.change_cover(book, Some(jpeg))
    }

    /// Remove `book`'s cover, deleting `cover.jpg` if it exists.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], [`LibraryError::Io`]
    /// if the file cannot be deleted (the database is then left unchanged), or
    /// [`LibraryError::Database`].
    pub fn remove_cover(&mut self, book: BookId) -> Result<(), LibraryError> {
        self.change_cover(book, None)
    }

    /// Store or delete the cover file and set `has_cover` to match, in one transaction.
    ///
    /// The file changes before the commit, so a file error rolls the database back. A commit
    /// that fails afterwards leaves the new file with the old flag, which Calibre tolerates: it
    /// only shows `cover.jpg` when the flag is set.
    fn change_cover(&mut self, book: BookId, jpeg: Option<&[u8]>) -> Result<(), LibraryError> {
        self.ensure_writable()?;
        let transaction = self.conn.transaction()?;
        let folder: String = transaction
            .prepare_cached("SELECT path FROM books WHERE id = ?1")?
            .query_row([book], |row| row.get(0))
            .optional()?
            .ok_or(LibraryError::BookNotFound(book))?;
        transaction
            .prepare_cached("UPDATE books SET has_cover = ?1 WHERE id = ?2")?
            .execute(params![jpeg.is_some(), book])?;
        mark_dirty(&transaction, book)?;

        let folder = self.root.join(folder);
        let cover = folder.join(COVER_FILE);
        match jpeg {
            Some(jpeg) => {
                self.files.create_dir_all(&folder)?;
                self.files.write_atomically(&cover, jpeg)?;
            }
            None => match self.files.remove_file(&cover) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                // Removed, or there was nothing to remove.
                Ok(()) | Err(_) => {}
            },
        }
        transaction.commit()?;
        self.backup_after_change(&[book]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::library::calibre::test_support::empty_library_with_files;

    /// A tiny JPEG prefix; `set_cover` checks only the start.
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];

    fn library_with_book() -> (
        CalibreLibrary,
        std::sync::Arc<crate::library::calibre::test_support::MemoryFiles>,
        BookId,
    ) {
        let (library, files) = empty_library_with_files();
        library
            .conn
            .execute(
                "INSERT INTO books(title, path) VALUES ('Dune', 'a/Dune (1)')",
                [],
            )
            .expect("insert book");
        let book = BookId::new(library.conn.last_insert_rowid());
        (library, files, book)
    }

    fn has_cover(library: &CalibreLibrary, book: BookId) -> bool {
        library
            .conn
            .query_row("SELECT has_cover FROM books WHERE id = ?1", [book], |row| {
                row.get(0)
            })
            .expect("book row")
    }

    #[test]
    fn set_cover_writes_the_file_and_flag() -> Result<(), LibraryError> {
        let (mut library, files, book) = library_with_book();

        library.set_cover(book, JPEG)?;

        let cover = Path::new("library/a/Dune (1)/cover.jpg");
        assert!(files.paths().iter().any(|path| path == cover));
        assert!(has_cover(&library, book));
        let loaded = library.book(book)?;
        assert_eq!(library.cover_path(&loaded), Some(cover.to_path_buf()));
        Ok(())
    }

    #[test]
    fn remove_cover_deletes_the_file_and_clears_the_flag() -> Result<(), LibraryError> {
        let (mut library, files, book) = library_with_book();
        library.set_cover(book, JPEG)?;

        library.remove_cover(book)?;
        // Removing again finds no file, which is fine.
        library.remove_cover(book)?;

        assert!(!files.paths().iter().any(|path| path.ends_with(COVER_FILE)));
        assert!(!has_cover(&library, book));
        assert_eq!(library.cover_path(&library.book(book)?), None);
        Ok(())
    }

    #[test]
    fn non_jpeg_covers_are_refused() {
        let (mut library, _files, book) = library_with_book();

        let result = library.set_cover(book, b"\x89PNG\r\n\x1a\n");

        assert!(matches!(result, Err(LibraryError::NotJpeg)));
        assert!(!has_cover(&library, book));
    }

    #[test]
    fn a_failed_write_leaves_the_database_unchanged() {
        let (mut library, files, book) = library_with_book();
        *files
            .fail_path
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(PathBuf::from("library/a/Dune (1)/cover.jpg"));

        let result = library.set_cover(book, JPEG);

        assert!(matches!(result, Err(LibraryError::Io(_))));
        assert!(!has_cover(&library, book));
    }

    #[test]
    fn missing_books_are_reported() {
        let (mut library, _files, _book) = library_with_book();

        let result = library.set_cover(BookId::new(99), JPEG);

        assert!(matches!(result, Err(LibraryError::BookNotFound(_))));
    }
}
