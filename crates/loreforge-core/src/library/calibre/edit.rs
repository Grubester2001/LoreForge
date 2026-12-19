//! Changing several standard fields of one book at once, as Calibre's metadata editor saves
//! them: in one transaction, with one folder rename and one backup.

use jiff::Timestamp;

use super::bulk::FieldChange;
use super::write::{
    Folders, PUBLISHERS, SERIES, TAGS, UNKNOWN, link_authors, non_blank, replace_identifiers,
    replace_links, unique_names, write_comments, write_languages, write_published, write_rating,
    write_series_index, write_title,
};
use super::{CalibreLibrary, LibraryError};
use crate::library::ids::BookId;
use crate::library::model::Rating;

/// Changes to one book's standard fields, saved together by [`CalibreLibrary::edit_book`].
///
/// Fields left at their default (`None` or [`FieldChange::Keep`]) are not touched, so an edit
/// holds only what the person changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BookEdit {
    /// A new title.
    pub title: Option<String>,
    /// New authors in order; an empty list makes the author "Unknown", as Calibre does.
    pub authors: Option<Vec<String>>,
    /// New tags.
    pub tags: Option<Vec<String>>,
    /// A new series, or none.
    pub series: FieldChange<String>,
    /// A new position in the series.
    pub series_index: Option<f64>,
    /// A new publisher, or none.
    pub publisher: FieldChange<String>,
    /// A new rating, or none.
    pub rating: FieldChange<Rating>,
    /// New languages, as ISO 639 codes or English names.
    pub languages: Option<Vec<String>>,
    /// New identifiers as (type, value) pairs, replacing all the book's identifiers.
    pub identifiers: Option<Vec<(String, String)>>,
    /// A new description (HTML), or none.
    pub comments: FieldChange<String>,
    /// A new publication date, or none.
    pub published: FieldChange<Timestamp>,
}

impl BookEdit {
    /// Whether the edit changes nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl CalibreLibrary {
    /// Save every change in `edit` to `book` in one transaction. A new title or first author
    /// renames the book's folder and files once; the backup is rewritten once.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `edit` - What to change.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`],
    /// [`LibraryError::Database`], or [`LibraryError::Io`] if the files cannot be renamed (the
    /// database is then left unchanged).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use loreforge_core::library::calibre::{BookEdit, CalibreLibrary, FieldChange, OpenMode};
    /// use loreforge_core::library::ids::BookId;
    /// use std::path::Path;
    ///
    /// let mut library = CalibreLibrary::open(Path::new("Calibre Library"), OpenMode::ReadWrite)?;
    /// let edit = BookEdit {
    ///     title: Some("Dune".to_owned()),
    ///     series: FieldChange::Set("Dune".to_owned()),
    ///     series_index: Some(1.0),
    ///     ..BookEdit::default()
    /// };
    /// library.edit_book(BookId::new(1), &edit)?;
    /// # Ok::<(), loreforge_core::library::calibre::LibraryError>(())
    /// ```
    pub fn edit_book(&mut self, book: BookId, edit: &BookEdit) -> Result<(), LibraryError> {
        if edit.is_empty() {
            return Ok(());
        }
        let folders = if edit.title.is_some() || edit.authors.is_some() {
            Folders::Relocate
        } else {
            Folders::Keep
        };
        // The lists are borrowed as `&str` once, outside the transaction closure.
        let authors = edit.authors.as_deref().map(|names| {
            let mut names = unique_names(&names.iter().map(String::as_str).collect::<Vec<_>>());
            if names.is_empty() {
                names.push(UNKNOWN);
            }
            names
        });
        let tags = edit
            .tags
            .as_deref()
            .map(|tags| unique_names(&tags.iter().map(String::as_str).collect::<Vec<_>>()));
        self.change_book(book, folders, |transaction| {
            if let Some(title) = &edit.title {
                write_title(transaction, book, title)?;
            }
            if let Some(authors) = &authors {
                link_authors(transaction, book, authors)?;
            }
            if let Some(tags) = &tags {
                replace_links(transaction, book, TAGS, tags)?;
            }
            changed(&edit.series, |series| {
                let series = non_blank(series.map(String::as_str));
                replace_links(transaction, book, SERIES, series.as_slice())
            })?;
            if let Some(index) = edit.series_index {
                write_series_index(transaction, book, index)?;
            }
            changed(&edit.publisher, |publisher| {
                let publisher = non_blank(publisher.map(String::as_str));
                replace_links(transaction, book, PUBLISHERS, publisher.as_slice())
            })?;
            changed(&edit.rating, |rating| {
                write_rating(transaction, book, rating.copied())
            })?;
            if let Some(languages) = &edit.languages {
                write_languages(transaction, book, languages)?;
            }
            if let Some(identifiers) = &edit.identifiers {
                replace_identifiers(transaction, book, identifiers)?;
            }
            changed(&edit.comments, |comments| {
                write_comments(transaction, book, comments.map(String::as_str))
            })?;
            changed(&edit.published, |published| {
                write_published(transaction, book, published.copied())
            })
        })
    }
}

/// Call `write` with the new value (`None` to clear the field) unless `change` keeps it.
fn changed<T>(
    change: &FieldChange<T>,
    write: impl FnOnce(Option<&T>) -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    match change {
        FieldChange::Keep => Ok(()),
        FieldChange::Clear => write(None),
        FieldChange::Set(value) => write(Some(value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::calibre::test_support::empty_library_with_files;
    use crate::library::model::Book;

    /// A library (on an in-memory file system) with one book titled "Old", by "Someone".
    fn library_with_book() -> (CalibreLibrary, BookId) {
        let (mut library, files) = empty_library_with_files();
        files.add_file_with(std::path::Path::new("in/old.txt"), b"old");
        let id = library
            .add_books(
                &[crate::library::import::NewBook {
                    title: "Old".to_owned(),
                    authors: vec!["Someone".to_owned()],
                    files: vec!["in/old.txt".into()],
                    ..crate::library::import::NewBook::default()
                }],
                crate::library::calibre::Duplicates::Add,
            )
            .expect("add the book")
            .remove(0)
            .expect("the book is added");
        let crate::library::calibre::AddOutcome::Added(id) = id else {
            panic!("expected a new book, got {id:?}");
        };
        (library, id)
    }

    fn reload(library: &CalibreLibrary, id: BookId) -> Book {
        library.book(id).expect("load the book")
    }

    #[test]
    fn every_field_is_saved_at_once() {
        let (mut library, id) = library_with_book();
        let published: Timestamp = "1965-08-01T12:00:00Z".parse().expect("valid time");
        let edit = BookEdit {
            title: Some("Dune".to_owned()),
            authors: Some(vec!["Frank Herbert".to_owned()]),
            tags: Some(vec![
                "Fiction".to_owned(),
                "fiction".to_owned(),
                "SF".to_owned(),
            ]),
            series: FieldChange::Set("Dune".to_owned()),
            series_index: Some(1.0),
            publisher: FieldChange::Set("Ace".to_owned()),
            rating: FieldChange::Set(Rating::from_half_stars(9).expect("valid rating")),
            languages: Some(vec!["English".to_owned()]),
            identifiers: Some(vec![("isbn".to_owned(), "9780441013593".to_owned())]),
            comments: FieldChange::Set("<p>Spice.</p>".to_owned()),
            published: FieldChange::Set(published),
        };

        library.edit_book(id, &edit).expect("save the edit");
        library.flush_backups().expect("write the backup");

        let book = reload(&library, id);
        assert_eq!(book.title, "Dune");
        assert_eq!(book.authors[0].name, "Frank Herbert");
        assert_eq!(book.author_sort, "Herbert, Frank");
        assert_eq!(book.tags, ["Fiction", "SF"]);
        let series = book.series.expect("a series");
        assert_eq!((series.name.as_str(), series.index), ("Dune", 1.0));
        assert_eq!(book.publisher.as_deref(), Some("Ace"));
        assert_eq!(book.rating.map(Rating::half_stars), Some(9));
        assert_eq!(book.languages, ["eng"]);
        assert_eq!(
            book.identifiers.get("isbn").map(String::as_str),
            Some("9780441013593")
        );
        assert_eq!(book.comments.as_deref(), Some("<p>Spice.</p>"));
        assert_eq!(book.published, Some(published));
        assert!(
            book.path.starts_with("Frank Herbert/Dune ("),
            "{}",
            book.path
        );
    }

    #[test]
    fn untouched_fields_are_kept_and_cleared_ones_removed() {
        let (mut library, id) = library_with_book();
        library
            .edit_book(
                id,
                &BookEdit {
                    publisher: FieldChange::Set("Ace".to_owned()),
                    tags: Some(vec!["SF".to_owned()]),
                    ..BookEdit::default()
                },
            )
            .expect("first edit");

        library
            .edit_book(
                id,
                &BookEdit {
                    publisher: FieldChange::Clear,
                    ..BookEdit::default()
                },
            )
            .expect("second edit");

        let book = reload(&library, id);
        assert_eq!(book.title, "Old");
        assert_eq!(book.tags, ["SF"]);
        assert_eq!(book.publisher, None);
    }

    #[test]
    fn an_empty_edit_changes_nothing_and_no_authors_means_unknown() {
        let (mut library, id) = library_with_book();
        let before = reload(&library, id);

        library
            .edit_book(id, &BookEdit::default())
            .expect("empty edit");
        assert_eq!(reload(&library, id), before);
        assert!(BookEdit::default().is_empty());

        library
            .edit_book(
                id,
                &BookEdit {
                    authors: Some(Vec::new()),
                    ..BookEdit::default()
                },
            )
            .expect("clear the authors");
        assert_eq!(reload(&library, id).authors[0].name, "Unknown");
    }
}
