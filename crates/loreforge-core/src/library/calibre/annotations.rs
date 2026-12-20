//! What a reader marks in a book: its bookmarks, kept in LoreForge's own database (see
//! [`sidecar`](super::sidecar)) rather than in Calibre's, for each format of each book, since a
//! place in an EPUB means nothing in the same book's PDF.

use rusqlite::params;

use super::sidecar::Sidecar;
use super::{CalibreLibrary, LibraryError};
use crate::library::ids::BookId;

/// The identity of a saved bookmark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BookmarkId(i64);

/// A named place in a book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    /// Its identity, for renaming or removing it.
    pub id: BookmarkId,
    /// The section it is in: a chapter of an EPUB's spine or a page of a PDF, from 0.
    pub section: usize,
    /// Where in the section, as the reader writes places (opaque here).
    pub anchor: String,
    /// The name it is listed under.
    pub title: String,
}

/// The bookmarks of one format of one book, with its own connection to the database, so a
/// reader can keep it while the library is used elsewhere.
#[derive(Debug)]
pub struct Annotations {
    /// The connection to LoreForge's database.
    sidecar: Sidecar,
    /// The book.
    book: BookId,
    /// The format, such as `EPUB`.
    format: String,
}

impl CalibreLibrary {
    /// Open the bookmarks of the `format` file of `book`.
    ///
    /// # Arguments
    ///
    /// * `book` - The book.
    /// * `format` - The format whose bookmarks to open, such as `EPUB`; case is ignored.
    ///
    /// # Returns
    ///
    /// The bookmarks, kept in this library's `loreforge.db`, or only in memory when there is
    /// nowhere to keep it (see [`Self::sidecar_path`]).
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Io`] if the database's folder cannot be made,
    /// [`LibraryError::SidecarTooNew`] if a newer LoreForge wrote it, and
    /// [`LibraryError::Database`] if SQLite fails.
    pub fn annotations(&self, book: BookId, format: &str) -> Result<Annotations, LibraryError> {
        Ok(Annotations {
            sidecar: self.open_sidecar()?,
            book,
            format: format.to_owned(),
        })
    }
}

impl Annotations {
    /// Every bookmark, in the order they were made.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if SQLite fails.
    pub fn bookmarks(&self) -> Result<Vec<Bookmark>, LibraryError> {
        let mut statement = self.sidecar.conn.prepare_cached(
            "SELECT id, section, anchor, title FROM bookmarks \
             WHERE book = ?1 AND format = ?2 ORDER BY id",
        )?;
        let rows = statement.query_map(params![self.book, self.format], |row| {
            Ok(Bookmark {
                id: BookmarkId(row.get(0)?),
                // A negative section is corrupt; it is read as the first.
                section: usize::try_from(row.get::<_, i64>(1)?).unwrap_or_default(),
                anchor: row.get(2)?,
                title: row.get(3)?,
            })
        })?;
        // `collect` into a `Result` stops at the first row that fails.
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Save a new bookmark.
    ///
    /// # Arguments
    ///
    /// * `section` - The section it is in.
    /// * `anchor` - Where in the section.
    /// * `title` - The name to list it under.
    ///
    /// # Returns
    ///
    /// The bookmark as saved.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if SQLite fails.
    pub fn add_bookmark(
        &self,
        section: usize,
        anchor: &str,
        title: &str,
    ) -> Result<Bookmark, LibraryError> {
        self.sidecar
            .conn
            .prepare_cached(
                "INSERT INTO bookmarks(book, format, section, anchor, title) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                self.book,
                self.format,
                i64::try_from(section).unwrap_or(i64::MAX),
                anchor,
                title
            ])?;
        Ok(Bookmark {
            id: BookmarkId(self.sidecar.conn.last_insert_rowid()),
            section,
            anchor: anchor.to_owned(),
            title: title.to_owned(),
        })
    }

    /// Rename the bookmark `id`; nothing happens if there is none.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if SQLite fails.
    pub fn rename_bookmark(&self, id: BookmarkId, title: &str) -> Result<(), LibraryError> {
        self.sidecar
            .conn
            .prepare_cached("UPDATE bookmarks SET title = ?2 WHERE id = ?1")?
            .execute(params![id.0, title])?;
        Ok(())
    }

    /// Remove the bookmark `id`; nothing happens if there is none.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if SQLite fails.
    pub fn remove_bookmark(&self, id: BookmarkId) -> Result<(), LibraryError> {
        self.sidecar
            .conn
            .prepare_cached("DELETE FROM bookmarks WHERE id = ?1")?
            .execute(params![id.0])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bookmarks of `format` of book 1 in a library whose LoreForge data is kept in `data`.
    fn annotations_in(
        library: &tempfile::TempDir,
        data: &tempfile::TempDir,
        format: &str,
    ) -> Result<Annotations, LibraryError> {
        CalibreLibrary::open(library.path(), super::super::OpenMode::ReadWrite)?
            .with_data_dir(data.path())
            .annotations(BookId::new(1), format)
    }

    /// A library folder with a Calibre database that has a library id.
    fn library_folder() -> Result<tempfile::TempDir, LibraryError> {
        let folder = tempfile::tempdir()?;
        let conn = rusqlite::Connection::open(folder.path().join(super::super::DATABASE_FILE))?;
        conn.execute_batch(super::super::test_support::CALIBRE_SCHEMA)?;
        conn.execute(
            "INSERT INTO library_id(uuid) VALUES ('6d7fe6e3-ed52-4ca4-bfef-8942f46aacd0')",
            [],
        )?;
        Ok(folder)
    }

    #[test]
    fn bookmarks_are_kept_between_sessions_in_order() -> Result<(), LibraryError> {
        let (library, data) = (library_folder()?, tempfile::tempdir()?);
        let annotations = annotations_in(&library, &data, "EPUB")?;
        let first = annotations.add_bookmark(3, "/4/2/1:0", "Start of three")?;
        annotations.add_bookmark(1, "@0.5", "Halfway")?;
        drop(annotations);

        let reopened = annotations_in(&library, &data, "epub")?;
        let bookmarks = reopened.bookmarks()?;

        assert_eq!(bookmarks.len(), 2);
        assert_eq!(bookmarks[0], first);
        assert_eq!(
            (bookmarks[1].section, bookmarks[1].anchor.as_str()),
            (1, "@0.5")
        );
        Ok(())
    }

    #[test]
    fn bookmarks_are_renamed_and_removed() -> Result<(), LibraryError> {
        let annotations =
            super::super::test_support::empty_library().annotations(BookId::new(1), "EPUB")?;
        let kept = annotations.add_bookmark(0, "", "Old")?;
        let gone = annotations.add_bookmark(0, "", "Gone")?;

        annotations.rename_bookmark(kept.id, "New")?;
        annotations.remove_bookmark(gone.id)?;

        let titles: Vec<String> = annotations
            .bookmarks()?
            .into_iter()
            .map(|bookmark| bookmark.title)
            .collect();
        assert_eq!(titles, ["New"]);
        Ok(())
    }

    #[test]
    fn each_format_and_book_has_its_own_bookmarks() -> Result<(), LibraryError> {
        let (library, data) = (library_folder()?, tempfile::tempdir()?);
        annotations_in(&library, &data, "EPUB")?.add_bookmark(0, "", "In the EPUB")?;

        let pdf = annotations_in(&library, &data, "PDF")?;
        let other_book = CalibreLibrary::open(library.path(), super::super::OpenMode::ReadWrite)?
            .with_data_dir(data.path())
            .annotations(BookId::new(2), "EPUB")?;

        assert_eq!(pdf.bookmarks()?, Vec::new());
        assert_eq!(other_book.bookmarks()?, Vec::new());
        Ok(())
    }
}
