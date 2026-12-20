//! What a reader marks in a book: its bookmarks and its highlights (with notes), kept in
//! LoreForge's own database (see [`sidecar`](super::sidecar)) rather than in Calibre's, for each
//! format of each book, since a place in an EPUB means nothing in the same book's PDF.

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

/// The identity of a saved highlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HighlightId(i64);

/// The colour a highlight is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HighlightColour {
    /// Yellow, the default.
    #[default]
    Yellow,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Pink.
    Pink,
}

impl HighlightColour {
    /// Every colour, in the order they are offered.
    pub const ALL: [Self; 4] = [Self::Yellow, Self::Green, Self::Blue, Self::Pink];

    /// The colour's name, as shown and saved: `Yellow`, `Green`, `Blue` or `Pink`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Pink => "Pink",
        }
    }

    /// The colour named `name` (case is ignored); yellow for a name it does not know.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|colour| colour.name().eq_ignore_ascii_case(name))
            .unwrap_or_default()
    }
}

/// A highlighted range of a book's text, with the reader's note on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlight {
    /// Its identity, for changing or removing it.
    pub id: HighlightId,
    /// The section it is in: a chapter of an EPUB's spine, from 0.
    pub section: usize,
    /// Where it starts in the section, as the reader writes places (opaque here).
    pub start: String,
    /// Where it ends, likewise.
    pub end: String,
    /// The text highlighted.
    pub text: String,
    /// Its colour.
    pub colour: HighlightColour,
    /// The reader's note on it; empty if there is none.
    pub note: String,
}

/// A highlight to save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewHighlight<'a> {
    /// The section it is in.
    pub section: usize,
    /// Where it starts in the section.
    pub start: &'a str,
    /// Where it ends.
    pub end: &'a str,
    /// The text highlighted.
    pub text: &'a str,
    /// Its colour.
    pub colour: HighlightColour,
}

/// The bookmarks and highlights of one format of one book, with its own connection to the database, so a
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
    /// Open the bookmarks and highlights of the `format` file of `book`.
    ///
    /// # Arguments
    ///
    /// * `book` - The book.
    /// * `format` - The format whose annotations to open, such as `EPUB`; case is ignored.
    ///
    /// # Returns
    ///
    /// The annotations, kept in this library's `loreforge.db`, or only in memory when there is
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

    /// Every highlight, in the order they were made.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if SQLite fails.
    pub fn highlights(&self) -> Result<Vec<Highlight>, LibraryError> {
        let mut statement = self.sidecar.conn.prepare_cached(
            "SELECT id, section, start, end, text, colour, note FROM highlights \
             WHERE book = ?1 AND format = ?2 ORDER BY id",
        )?;
        let rows = statement.query_map(params![self.book, self.format], |row| {
            Ok(Highlight {
                id: HighlightId(row.get(0)?),
                // A negative section is corrupt; it is read as the first.
                section: usize::try_from(row.get::<_, i64>(1)?).unwrap_or_default(),
                start: row.get(2)?,
                end: row.get(3)?,
                text: row.get(4)?,
                colour: HighlightColour::from_name(&row.get::<_, String>(5)?),
                note: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Save a new highlight, with no note.
    ///
    /// # Returns
    ///
    /// The highlight as saved.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if SQLite fails.
    pub fn add_highlight(&self, new: &NewHighlight<'_>) -> Result<Highlight, LibraryError> {
        self.sidecar
            .conn
            .prepare_cached(
                "INSERT INTO highlights(book, format, section, start, end, text, colour) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .execute(params![
                self.book,
                self.format,
                i64::try_from(new.section).unwrap_or(i64::MAX),
                new.start,
                new.end,
                new.text,
                new.colour.name()
            ])?;
        Ok(Highlight {
            id: HighlightId(self.sidecar.conn.last_insert_rowid()),
            section: new.section,
            start: new.start.to_owned(),
            end: new.end.to_owned(),
            text: new.text.to_owned(),
            colour: new.colour,
            note: String::new(),
        })
    }

    /// Change the note and colour of the highlight `id`; nothing happens if there is none.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if SQLite fails.
    pub fn edit_highlight(
        &self,
        id: HighlightId,
        note: &str,
        colour: HighlightColour,
    ) -> Result<(), LibraryError> {
        self.sidecar
            .conn
            .prepare_cached("UPDATE highlights SET note = ?2, colour = ?3 WHERE id = ?1")?
            .execute(params![id.0, note, colour.name()])?;
        Ok(())
    }

    /// Remove the highlight `id`; nothing happens if there is none.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if SQLite fails.
    pub fn remove_highlight(&self, id: HighlightId) -> Result<(), LibraryError> {
        self.sidecar
            .conn
            .prepare_cached("DELETE FROM highlights WHERE id = ?1")?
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
    fn highlights_keep_their_text_colour_and_note() -> Result<(), LibraryError> {
        let (library, data) = (library_folder()?, tempfile::tempdir()?);
        let annotations = annotations_in(&library, &data, "EPUB")?;
        let saved = annotations.add_highlight(&NewHighlight {
            section: 2,
            start: "/4/2/1:0",
            end: "/4/2/1:9",
            text: "The spice",
            colour: HighlightColour::Green,
        })?;
        let gone = annotations.add_highlight(&NewHighlight {
            section: 0,
            start: "/4/2/1:0",
            end: "/4/2/1:1",
            text: "T",
            colour: HighlightColour::Blue,
        })?;
        annotations.edit_highlight(saved.id, "Remember this", HighlightColour::Pink)?;
        annotations.remove_highlight(gone.id)?;
        drop(annotations);

        let highlights = annotations_in(&library, &data, "EPUB")?.highlights()?;

        assert_eq!(
            highlights,
            [Highlight {
                note: "Remember this".to_owned(),
                colour: HighlightColour::Pink,
                ..saved
            }]
        );
        Ok(())
    }

    #[test]
    fn colours_are_read_by_name() {
        for colour in HighlightColour::ALL {
            assert_eq!(HighlightColour::from_name(colour.name()), colour);
        }
        assert_eq!(HighlightColour::from_name("pink"), HighlightColour::Pink);
        assert_eq!(HighlightColour::from_name("mauve"), HighlightColour::Yellow);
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
