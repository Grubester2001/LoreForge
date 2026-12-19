//! Changing many books at once, as Calibre's "Edit metadata in bulk" dialog does.
//!
//! A [`BulkEdit`] lists the changes; [`CalibreLibrary::bulk_edit`] applies them to every chosen
//! book in one transaction, in the dialog's order: title and authors (swapped or re-cased),
//! authors, rating, publisher, series and numbering, publication date, description, languages,
//! tags, and last a search and replace (see [`SearchReplace`]), which sees the other changes.
//! Books whose title or first author changed are renamed on disk the way a single change
//! renames them, and every changed book's `metadata.opf` backup is rewritten.

use std::collections::HashMap;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};

use super::relocate::{MoveLog, relocate_book};
use super::search_replace::{NewValue, SearchField, SearchReplace};
use super::write::{
    PUBLISHERS, SERIES, SortColumn, TAGS, UNKNOWN, link_authors, mark_dirty, non_blank,
    replace_links, unique_names, write_comments, write_identifier, write_languages,
    write_published, write_rating, write_series_index, write_sort, write_title,
};
use super::{CalibreLibrary, LibraryError};
use crate::library::ids::BookId;
use crate::library::model::{Book, Rating};
use crate::text::{capitalize, split_authors, swap_case, titlecase};

/// What a bulk edit does to one field of every chosen book.
///
/// The type parameter `T` is the field's value type, e.g. `String` for a publisher.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum FieldChange<T> {
    /// Leave the field as each book has it.
    #[default]
    Keep,
    /// Remove the value.
    Clear,
    /// Give every book this value.
    Set(T),
}

/// A change of letter case for titles, as Calibre's bulk editor offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseChange {
    /// Title case by Calibre's rules: "The Lord of the Rings".
    TitleCase,
    /// First letter upper case, the rest lower case: "The lord of the rings".
    Capitalize,
    /// Every letter upper case.
    UpperCase,
    /// Every letter lower case.
    LowerCase,
    /// Every letter's case swapped.
    SwapCase,
}

impl CaseChange {
    /// `text` in this case.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_core::library::calibre::CaseChange;
    ///
    /// assert_eq!(CaseChange::TitleCase.apply("the lord of the rings"), "The Lord of the Rings");
    /// assert_eq!(CaseChange::Capitalize.apply("tHE hOBBIT"), "The hobbit");
    /// ```
    #[must_use]
    pub fn apply(self, text: &str) -> String {
        match self {
            Self::TitleCase => titlecase(text),
            Self::Capitalize => capitalize(text),
            Self::UpperCase => text.to_uppercase(),
            Self::LowerCase => text.to_lowercase(),
            Self::SwapCase => swap_case(text),
        }
    }
}

/// How books put in a series are numbered.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum SeriesNumbering {
    /// Every book becomes number 1, as Calibre does without automatic numbering.
    #[default]
    One,
    /// Each book keeps its number.
    Keep,
    /// The books, in the order given, take the next numbers after the highest already in the
    /// series ("Automatically number books in this series").
    Next,
    /// The books, in the order given, are numbered `start`, `start + step`, ... ("Force numbers
    /// to start with").
    StartAt {
        /// The first book's number.
        start: f64,
        /// The difference between consecutive numbers.
        step: f64,
    },
}

/// What a bulk edit does to the series of every chosen book.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum SeriesChange {
    /// Leave each book's series alone.
    #[default]
    Keep,
    /// Take every book out of its series and reset its number to 1, as Calibre does.
    Clear,
    /// Put every book in the series `name`, numbered by `numbering`.
    Set {
        /// The series name.
        name: String,
        /// How the books are numbered.
        numbering: SeriesNumbering,
    },
}

/// Changes to apply to many books at once: built with the methods below, applied with
/// [`CalibreLibrary::bulk_edit`].
///
/// # Examples
///
/// ```
/// use loreforge_core::library::calibre::{BulkEdit, FieldChange, SeriesChange, SeriesNumbering};
///
/// let edit = BulkEdit::new()
///     .publisher(FieldChange::Set("Ace".to_owned()))
///     .series(SeriesChange::Set { name: "Dune".to_owned(), numbering: SeriesNumbering::Next })
///     .add_tags(["Science Fiction"])
///     .remove_tags(["unread"]);
/// assert!(!edit.is_empty());
/// ```
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BulkEdit {
    swap_title_and_author: bool,
    title_case: Option<CaseChange>,
    authors: Option<Vec<String>>,
    rating: FieldChange<Rating>,
    publisher: FieldChange<String>,
    series: SeriesChange,
    published: FieldChange<Timestamp>,
    comments: FieldChange<String>,
    languages: FieldChange<Vec<String>>,
    remove_all_tags: bool,
    add_tags: Vec<String>,
    remove_tags: Vec<String>,
    search_replace: Option<SearchReplace>,
}

impl BulkEdit {
    /// An edit that changes nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Make each book's authors its title and its title its authors (split as Calibre splits
    /// author lists), for books added with the two the wrong way round. Several authors become
    /// a title joined with " & ".
    #[must_use]
    pub const fn swap_title_and_author(mut self) -> Self {
        self.swap_title_and_author = true;
        self
    }

    /// Change the letter case of each book's title (applied to the new title after a swap).
    #[must_use]
    pub const fn title_case(mut self, case: CaseChange) -> Self {
        self.title_case = Some(case);
        self
    }

    /// Give every book these authors (in order), replacing what a swap gave them.
    #[must_use]
    pub fn authors<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        self.authors = Some(names.into_iter().map(Into::into).collect());
        self
    }

    /// Set or clear every book's rating.
    #[must_use]
    pub const fn rating(mut self, change: FieldChange<Rating>) -> Self {
        self.rating = change;
        self
    }

    /// Set or clear every book's publisher.
    #[must_use]
    pub fn publisher(mut self, change: FieldChange<String>) -> Self {
        self.publisher = change;
        self
    }

    /// Put every book in a series, or take them out.
    #[must_use]
    pub fn series(mut self, change: SeriesChange) -> Self {
        self.series = change;
        self
    }

    /// Set or clear every book's publication date.
    #[must_use]
    pub const fn published(mut self, change: FieldChange<Timestamp>) -> Self {
        self.published = change;
        self
    }

    /// Set or clear every book's description.
    #[must_use]
    pub fn comments(mut self, change: FieldChange<String>) -> Self {
        self.comments = change;
        self
    }

    /// Set (ISO 639 codes, primary first) or clear every book's languages.
    #[must_use]
    pub fn languages(mut self, change: FieldChange<Vec<String>>) -> Self {
        self.languages = change;
        self
    }

    /// Remove every tag before adding the [`Self::add_tags`] ones.
    #[must_use]
    pub const fn remove_all_tags(mut self) -> Self {
        self.remove_all_tags = true;
        self
    }

    /// Add these tags to every book.
    #[must_use]
    pub fn add_tags<S: Into<String>>(mut self, tags: impl IntoIterator<Item = S>) -> Self {
        self.add_tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Remove these tags (ignoring case) from every book, including any just added.
    #[must_use]
    pub fn remove_tags<S: Into<String>>(mut self, tags: impl IntoIterator<Item = S>) -> Self {
        self.remove_tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// After the other changes, search and replace in every book, as Calibre's "Search &
    /// replace" tab does.
    #[must_use]
    pub fn search_replace(mut self, search: SearchReplace) -> Self {
        self.search_replace = Some(search);
        self
    }

    /// Whether the edit changes nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether applying the edit needs each book's current title, authors or tags.
    fn reads_books(&self) -> bool {
        self.swap_title_and_author || self.title_case.is_some() || self.edits_tags()
    }

    /// Whether the edit can change titles or authors, and so rename book folders.
    fn may_rename(&self) -> bool {
        self.swap_title_and_author
            || self.title_case.is_some()
            || self.authors.is_some()
            || self.search_replace.as_ref().is_some_and(|search| {
                matches!(
                    search.destination(),
                    SearchField::Title | SearchField::Authors
                )
            })
    }

    /// Whether the edit changes tags.
    fn edits_tags(&self) -> bool {
        self.remove_all_tags || !self.add_tags.is_empty() || !self.remove_tags.is_empty()
    }

    /// The new title and authors of `book`, where they change.
    fn names(&self, book: Option<&Book>) -> (Option<String>, Option<Vec<String>>) {
        let mut title = None;
        let mut authors = None;
        if let Some(book) = book {
            if self.swap_title_and_author {
                let joined = book
                    .authors
                    .iter()
                    .map(|author| author.name.replace('&', "&&"))
                    .collect::<Vec<_>>()
                    .join(" & ");
                title = Some(
                    self.title_case
                        .map_or_else(|| joined.clone(), |case| case.apply(&joined)),
                );
                authors = Some(split_authors(&book.title));
            } else if let Some(case) = self.title_case {
                title = Some(case.apply(&book.title));
            }
        }
        if let Some(names) = &self.authors {
            authors = Some(names.clone());
        }
        (title, authors)
    }

    /// `book`'s tags after this edit, from its current `tags`.
    fn tags<'a>(&'a self, tags: &'a [String]) -> Vec<&'a str> {
        let removed: Vec<String> = self
            .remove_tags
            .iter()
            .map(|tag| tag.trim().to_lowercase())
            .collect();
        let kept = if self.remove_all_tags { &[][..] } else { tags };
        let combined: Vec<&str> = kept
            .iter()
            .chain(&self.add_tags)
            .map(String::as_str)
            .filter(|tag| !removed.contains(&tag.trim().to_lowercase()))
            .collect();
        unique_names(&combined)
    }
}

impl CalibreLibrary {
    /// Apply `edit` to every book in `books`, all in one transaction.
    ///
    /// # Arguments
    ///
    /// * `books` - The books to change, in the order series numbering follows.
    /// * `edit` - The changes.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`] for the first book
    /// that does not exist, [`LibraryError::SearchReplace`] if the search and replace fails for
    /// a book (a result that is not a rating, or a regular expression that gives up),
    /// [`LibraryError::PathConflict`] or [`LibraryError::Io`] if a renamed book's folder cannot
    /// be moved, or [`LibraryError::Database`]. On any error nothing is changed: the
    /// transaction rolls back and folders already renamed are moved back.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use loreforge_core::library::calibre::{BulkEdit, CalibreLibrary, CaseChange, OpenMode};
    /// use loreforge_core::library::ids::BookId;
    ///
    /// let mut library = CalibreLibrary::open("C:/Books/Calibre Library", OpenMode::ReadWrite)?;
    /// let chosen = [BookId::new(3), BookId::new(7)];
    /// library.bulk_edit(&chosen, &BulkEdit::new().title_case(CaseChange::TitleCase))?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn bulk_edit(&mut self, books: &[BookId], edit: &BulkEdit) -> Result<(), LibraryError> {
        self.ensure_writable()?;
        if edit.is_empty() {
            return Ok(());
        }
        if edit.may_rename() {
            // A folder must not move while its backup is being written into it.
            self.finish_backups(true)?;
        }
        // Each book's current state, read before the transaction, only when the edit needs it.
        let current = if edit.reads_books() {
            self.books_by_id_map(books)?
        } else {
            HashMap::new()
        };
        // An unchecked transaction borrows the connection shared rather than exclusively, so the
        // search and replace can load books (which reads in a nested savepoint) while it is
        // open. Nothing else uses the connection meanwhile: `bulk_edit` holds `&mut self`.
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Deferred)?;
        let mut moves: Vec<MoveLog> = Vec::new();
        let applied = apply_all(&transaction, edit, books, &current).and_then(|mut renamed| {
            if let Some(search) = &edit.search_replace {
                // The books as the other changes left them, loaded together.
                let changed = self.books_by_id_map(books)?;
                for (&book, renamed) in books.iter().zip(&mut renamed) {
                    let record = changed.get(&book).ok_or(LibraryError::BookNotFound(book))?;
                    let value = search.new_value(record)?;
                    *renamed |= write_new_value(&transaction, book, &value)?;
                }
            }
            for (&book, _) in books.iter().zip(renamed).filter(|(_, renamed)| *renamed) {
                moves.push(relocate_book(
                    &transaction,
                    self.files.as_ref(),
                    &self.root,
                    book,
                )?);
            }
            Ok(())
        });
        match applied.and_then(|()| Ok(transaction.commit()?)) {
            Ok(()) => moves
                .into_iter()
                .for_each(|log| log.finish(self.files.as_ref())),
            Err(error) => {
                moves
                    .into_iter()
                    .rev()
                    .for_each(|log| log.undo(self.files.as_ref()));
                return Err(error);
            }
        }
        self.backup_after_change(books);
        Ok(())
    }
}

/// Apply `edit` (all but its search and replace) to each of `books` (using its state in `current`)
/// inside `transaction`.
///
/// # Returns
///
/// For each book, whether its title or authors changed, so that it must be renamed.
fn apply_all(
    transaction: &Transaction<'_>,
    edit: &BulkEdit,
    books: &[BookId],
    current: &HashMap<BookId, Book>,
) -> Result<Vec<bool>, LibraryError> {
    for &book in books {
        transaction
            .prepare_cached("SELECT 1 FROM books WHERE id = ?1")?
            .query_row([book], |_row| Ok(()))
            .optional()?
            .ok_or(LibraryError::BookNotFound(book))?;
    }
    let mut numbers = SeriesNumbers::new(transaction, &edit.series)?;
    let mut renamed = Vec::with_capacity(books.len());
    for &book in books {
        let current = current.get(&book);
        let (title, authors) = edit.names(current);
        if let Some(title) = &title {
            write_title(transaction, book, title)?;
        }
        if let Some(authors) = &authors {
            write_authors(transaction, book, authors)?;
        }
        match edit.rating {
            FieldChange::Keep => {}
            FieldChange::Clear => write_rating(transaction, book, None)?,
            FieldChange::Set(rating) => write_rating(transaction, book, Some(rating))?,
        }
        match &edit.publisher {
            FieldChange::Keep => {}
            FieldChange::Clear => replace_links::<&str>(transaction, book, PUBLISHERS, &[])?,
            FieldChange::Set(name) => {
                let name = non_blank(Some(name));
                replace_links(transaction, book, PUBLISHERS, name.as_slice())?;
            }
        }
        match &edit.series {
            SeriesChange::Keep => {}
            SeriesChange::Clear => {
                replace_links::<&str>(transaction, book, SERIES, &[])?;
                write_series_index(transaction, book, 1.0)?;
            }
            SeriesChange::Set { name, .. } => {
                let name = non_blank(Some(name));
                replace_links(transaction, book, SERIES, name.as_slice())?;
            }
        }
        if let Some(index) = numbers.next() {
            write_series_index(transaction, book, index)?;
        }
        match edit.published {
            FieldChange::Keep => {}
            FieldChange::Clear => write_published(transaction, book, None)?,
            FieldChange::Set(date) => write_published(transaction, book, Some(date))?,
        }
        match &edit.comments {
            FieldChange::Keep => {}
            FieldChange::Clear => write_comments(transaction, book, None)?,
            FieldChange::Set(text) => write_comments(transaction, book, Some(text))?,
        }
        match &edit.languages {
            FieldChange::Keep => {}
            FieldChange::Clear => write_languages::<&str>(transaction, book, &[])?,
            FieldChange::Set(codes) => write_languages(transaction, book, codes)?,
        }
        if edit.edits_tags() {
            let tags = current.map_or(&[][..], |book| book.tags.as_slice());
            replace_links(transaction, book, TAGS, &edit.tags(tags))?;
        }
        mark_dirty(transaction, book)?;
        renamed.push(title.is_some() || authors.is_some());
    }
    Ok(renamed)
}

/// Link `book` to `authors` (trimmed, repeats dropped), or to "Unknown" when none are left.
fn write_authors(
    transaction: &Transaction<'_>,
    book: BookId,
    authors: &[String],
) -> Result<(), LibraryError> {
    let names: Vec<&str> = authors.iter().map(String::as_str).collect();
    let mut names = unique_names(&names);
    if names.is_empty() {
        names.push(UNKNOWN);
    }
    link_authors(transaction, book, &names)?;
    Ok(())
}

/// Write a search and replace result to `book`, as Calibre stores the same value.
///
/// # Returns
///
/// Whether the title or authors changed, so that the book must be renamed.
fn write_new_value(
    transaction: &Transaction<'_>,
    book: BookId,
    value: &NewValue<'_>,
) -> Result<bool, LibraryError> {
    let names = |values: &[String]| -> Vec<String> {
        let borrowed: Vec<&str> = values.iter().map(String::as_str).collect();
        unique_names(&borrowed)
            .into_iter()
            .map(str::to_owned)
            .collect()
    };
    match value {
        NewValue::Title(title) => {
            write_title(transaction, book, title)?;
            return Ok(true);
        }
        NewValue::Authors(authors) => {
            write_authors(transaction, book, authors)?;
            return Ok(true);
        }
        NewValue::TitleSort(sort) => write_sort(transaction, book, SortColumn::Title, sort)?,
        NewValue::AuthorSort(sort) => write_sort(transaction, book, SortColumn::Authors, sort)?,
        NewValue::Tags(tags) => replace_links(transaction, book, TAGS, &names(tags))?,
        NewValue::Series(name) => {
            replace_links(transaction, book, SERIES, non_blank(Some(name)).as_slice())?;
        }
        NewValue::Publisher(name) => {
            replace_links(
                transaction,
                book,
                PUBLISHERS,
                non_blank(Some(name)).as_slice(),
            )?;
        }
        NewValue::Comments(text) => write_comments(transaction, book, Some(text))?,
        NewValue::Languages(codes) => write_languages(transaction, book, codes)?,
        NewValue::Identifier { kind, value } => write_identifier(transaction, book, kind, value)?,
        NewValue::Rating(rating) => write_rating(transaction, book, *rating)?,
    }
    Ok(false)
}

/// The series numbers to give the books of a bulk edit, one by one in order.
#[derive(Debug, Clone, Copy)]
enum SeriesNumbers {
    /// Numbers are left alone.
    Keep,
    /// Every book gets the same number.
    Same(f64),
    /// Each book gets the next whole number after the highest so far (`None`: an empty series).
    Next(Option<f64>),
    /// `start`, `start + step`, ...
    Stepped { next: f64, step: f64 },
}

impl SeriesNumbers {
    /// The numbering `change` asks for; `Next` starts from the highest number of the books
    /// already in the series (series names compared ignoring case, as Calibre does).
    fn new(transaction: &Transaction<'_>, change: &SeriesChange) -> rusqlite::Result<Self> {
        let SeriesChange::Set { name, numbering } = change else {
            return Ok(Self::Keep);
        };
        Ok(match *numbering {
            SeriesNumbering::One => Self::Same(1.0),
            SeriesNumbering::Keep => Self::Keep,
            SeriesNumbering::StartAt { start, step } => Self::Stepped { next: start, step },
            SeriesNumbering::Next => {
                let wanted = name.trim().to_lowercase();
                let mut statement = transaction.prepare_cached(
                    "SELECT series.name, books.series_index FROM books_series_link AS link \
                     JOIN series ON series.id = link.series JOIN books ON books.id = link.book",
                )?;
                let mut highest: Option<f64> = None;
                let mut rows = statement.query([])?;
                while let Some(row) = rows.next()? {
                    let series: String = row.get(0)?;
                    let index: f64 = row.get::<_, Option<f64>>(1)?.unwrap_or(1.0);
                    if series.to_lowercase() == wanted {
                        highest = Some(highest.map_or(index, |highest| highest.max(index)));
                    }
                }
                Self::Next(highest)
            }
        })
    }

    /// The next book's number, or `None` to leave it.
    fn next(&mut self) -> Option<f64> {
        match self {
            Self::Keep => None,
            Self::Same(number) => Some(*number),
            Self::Next(highest) => {
                // A book's new number is above every number in the series, its old one
                // included, so the highest so far is always the last number given.
                let number = highest.map_or(1.0, |highest| highest.floor() + 1.0);
                *highest = Some(number);
                Some(number)
            }
            Self::Stepped { next, step } => {
                let number = *next;
                *next += *step;
                Some(number)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, PoisonError};

    use super::*;
    use crate::library::calibre::add::AddOutcome;
    use crate::library::calibre::files::LibraryFiles;
    use crate::library::calibre::test_support::{MemoryFiles, empty_library_with_files};
    use crate::library::calibre::{
        Duplicates, SearchField, SearchReplace, SearchReplaceError, WriteMode,
    };
    use crate::library::import::NewBook;

    /// A library holding one book per `(title, authors)`, added in order (ids 1, 2, ...).
    fn library_with(books: &[(&str, &[&str])]) -> (CalibreLibrary, Arc<MemoryFiles>, Vec<BookId>) {
        let (mut library, files) = empty_library_with_files();
        let new_books: Vec<NewBook> = books
            .iter()
            .enumerate()
            .map(|(number, (title, authors))| {
                let path = PathBuf::from(format!("in/{number}.epub"));
                files.add_file_with(&path, number.to_string().as_bytes());
                NewBook {
                    title: (*title).to_owned(),
                    authors: authors.iter().map(|&author| author.to_owned()).collect(),
                    files: vec![path],
                    ..NewBook::default()
                }
            })
            .collect();
        let ids = library
            .add_books(&new_books, Duplicates::Add)
            .expect("add books")
            .into_iter()
            .map(|outcome| match outcome {
                Ok(AddOutcome::Added(id)) => id,
                other => panic!("expected an added book, got {other:?}"),
            })
            .collect();
        (library, files, ids)
    }

    fn author_names(book: &Book) -> Vec<&str> {
        book.authors
            .iter()
            .map(|author| author.name.as_str())
            .collect()
    }

    #[test]
    fn swapping_title_and_author_renames_the_book() -> Result<(), LibraryError> {
        let (mut library, files, ids) =
            library_with(&[("Frank Herbert", &["Dune"]), ("A & B", &["X and Y", "Z"])]);

        library.bulk_edit(&ids, &BulkEdit::new().swap_title_and_author())?;

        let first = library.book(ids[0])?;
        assert_eq!(
            (first.title.as_str(), author_names(&first)),
            ("Dune", vec!["Frank Herbert"])
        );
        assert_eq!(first.path, "Frank Herbert/Dune (1)");
        assert!(files.exists(Path::new(
            "library/Frank Herbert/Dune (1)/Dune - Frank Herbert.epub"
        )));
        let second = library.book(ids[1])?;
        assert_eq!(second.title, "X and Y & Z");
        assert_eq!(author_names(&second), ["A", "B"]);
        Ok(())
    }

    #[test]
    fn search_and_replace_sees_other_changes_and_renames() -> Result<(), LibraryError> {
        let (mut library, files, ids) =
            library_with(&[("Dune (Saga 2)", &["Frank Herbert"]), ("Plain", &["X"])]);
        let search = SearchReplace::regex(SearchField::Title, r"^(.*) \((\w+) \d+\)$", r"\1")
            .build()
            .expect("valid search");
        let to_series = SearchReplace::regex(SearchField::Tags, "^new$", "Moved")
            .destination(SearchField::Series, WriteMode::Replace)
            .build()
            .expect("valid search");

        library.bulk_edit(&ids, &BulkEdit::new().search_replace(search))?;
        library.bulk_edit(
            &ids,
            &BulkEdit::new().add_tags(["new"]).search_replace(to_series),
        )?;

        let first = library.book(ids[0])?;
        assert_eq!(first.title, "Dune");
        assert_eq!(first.path, "Frank Herbert/Dune (1)");
        assert!(files.exists(Path::new(
            "library/Frank Herbert/Dune (1)/Dune - Frank Herbert.epub"
        )));
        assert_eq!(library.book(ids[1])?.title, "Plain");
        // The tag added by the same edit was searched.
        assert!(library.books()?.iter().all(|book| {
            book.series
                .as_ref()
                .is_some_and(|series| series.name == "Moved")
        }));
        Ok(())
    }

    #[test]
    fn a_failed_search_and_replace_changes_nothing() -> Result<(), LibraryError> {
        let (mut library, _files, ids) = library_with(&[("Dune", &["Frank Herbert"])]);
        let rating = SearchReplace::regex(SearchField::Title, ".+", "eleven")
            .destination(SearchField::Rating, WriteMode::Replace)
            .build()
            .expect("valid search");

        let result = library.bulk_edit(
            &ids,
            &BulkEdit::new().add_tags(["x"]).search_replace(rating),
        );

        assert!(matches!(
            result,
            Err(LibraryError::SearchReplace(
                SearchReplaceError::InvalidRating { .. }
            ))
        ));
        assert_eq!(library.book(ids[0])?.tags, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn title_case_and_authors_apply_to_every_book() -> Result<(), LibraryError> {
        let (mut library, _files, ids) = library_with(&[
            ("the lord of the rings", &["x"]),
            ("A TALE OF TWO CITIES", &["y"]),
        ]);

        library.bulk_edit(
            &ids,
            &BulkEdit::new()
                .title_case(CaseChange::TitleCase)
                .authors(["Jane Doe", "jane doe"]),
        )?;

        let books = library.books()?;
        assert_eq!(books[0].title, "The Lord of the Rings");
        assert_eq!(books[1].title, "A Tale of Two Cities");
        assert!(books.iter().all(|book| author_names(book) == ["Jane Doe"]));
        Ok(())
    }

    #[test]
    fn tags_are_added_then_removed_ignoring_case() -> Result<(), LibraryError> {
        let (mut library, _files, ids) = library_with(&[("One", &["A"]), ("Two", &["A"])]);
        library.set_tags(ids[0], &["Fiction", "old"])?;
        library.set_tags(ids[1], &["keep"])?;

        library.bulk_edit(
            &ids,
            &BulkEdit::new()
                .add_tags(["New", "new", "OLD", "Zed"])
                .remove_tags(["old", "zed"]),
        )?;

        assert_eq!(library.book(ids[0])?.tags, ["Fiction", "New"]);
        assert_eq!(library.book(ids[1])?.tags, ["keep", "New"]);
        library.bulk_edit(&ids, &BulkEdit::new().remove_all_tags().add_tags(["Only"]))?;
        assert!(library.books()?.iter().all(|book| book.tags == ["Only"]));
        Ok(())
    }

    #[test]
    fn series_numbering_follows_calibre() -> Result<(), LibraryError> {
        let (mut library, _files, ids) = library_with(&[
            ("One", &["A"]),
            ("Two", &["A"]),
            ("Three", &["A"]),
            ("Four", &["A"]),
        ]);
        library.set_series(ids[0], Some("Saga"))?;
        library.set_series_index(ids[0], 3.5)?;
        let set = |numbering| SeriesChange::Set {
            name: "saga".to_owned(),
            numbering,
        };
        let index = |library: &CalibreLibrary, book| {
            library
                .book(book)
                .map(|book| book.series.map(|series| series.index))
        };

        library.bulk_edit(
            &ids[1..3],
            &BulkEdit::new().series(set(SeriesNumbering::Next)),
        )?;
        assert_eq!(index(&library, ids[1])?, Some(4.0));
        assert_eq!(index(&library, ids[2])?, Some(5.0));

        let stepped = SeriesNumbering::StartAt {
            start: 10.0,
            step: 0.5,
        };
        library.bulk_edit(&ids[2..], &BulkEdit::new().series(set(stepped)))?;
        assert_eq!(index(&library, ids[2])?, Some(10.0));
        assert_eq!(index(&library, ids[3])?, Some(10.5));

        library.bulk_edit(
            &ids[3..],
            &BulkEdit::new().series(set(SeriesNumbering::One)),
        )?;
        assert_eq!(index(&library, ids[3])?, Some(1.0));

        library.bulk_edit(&ids[..1], &BulkEdit::new().series(SeriesChange::Clear))?;
        let cleared = library.book(ids[0])?;
        assert_eq!(cleared.series, None);
        Ok(())
    }

    #[test]
    fn plain_fields_are_set_and_cleared() -> Result<(), LibraryError> {
        let (mut library, _files, ids) = library_with(&[("One", &["A"]), ("Two", &["B"])]);
        let published: Timestamp = "1965-08-01T00:00:00Z".parse().expect("valid timestamp");
        let rating = Rating::from_half_stars(8).expect("valid rating");

        library.bulk_edit(
            &ids,
            &BulkEdit::new()
                .rating(FieldChange::Set(rating))
                .publisher(FieldChange::Set("Ace".to_owned()))
                .published(FieldChange::Set(published))
                .comments(FieldChange::Set("<p>Shared.</p>".to_owned()))
                .languages(FieldChange::Set(vec!["ENG".to_owned(), "fra".to_owned()])),
        )?;

        for book in library.books()? {
            assert_eq!(book.rating, Some(rating));
            assert_eq!(book.publisher.as_deref(), Some("Ace"));
            assert_eq!(book.published, Some(published));
            assert_eq!(book.comments.as_deref(), Some("<p>Shared.</p>"));
            assert_eq!(book.languages, ["eng", "fra"]);
        }
        library.bulk_edit(
            &ids,
            &BulkEdit::new()
                .rating(FieldChange::Clear)
                .publisher(FieldChange::Clear)
                .published(FieldChange::Clear)
                .comments(FieldChange::Clear)
                .languages(FieldChange::Clear),
        )?;
        for book in library.books()? {
            assert_eq!(
                (book.rating, book.publisher, book.published, book.comments),
                (None, None, None, None)
            );
            assert_eq!(book.languages, Vec::<String>::new());
        }
        Ok(())
    }

    #[test]
    fn a_missing_book_changes_nothing() -> Result<(), LibraryError> {
        let (mut library, _files, ids) = library_with(&[("One", &["A"])]);
        let edit = BulkEdit::new().title_case(CaseChange::UpperCase);

        let missing = library.bulk_edit(&[ids[0], BookId::new(99)], &edit);

        assert!(matches!(missing, Err(LibraryError::BookNotFound(_))));
        assert_eq!(library.book(ids[0])?.title, "One");
        Ok(())
    }

    #[test]
    fn a_failed_rename_rolls_everything_back() -> Result<(), LibraryError> {
        let (mut library, files, ids) = library_with(&[("One", &["A"]), ("Two", &["A"])]);
        // The second book's folder cannot move, after the first book's already has.
        *files
            .fail_path
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(PathBuf::from("library/B/Two (2)"));

        let failed = library.bulk_edit(&ids, &BulkEdit::new().authors(["B"]));

        assert!(failed.is_err());
        let books = library.books()?;
        assert!(books.iter().all(|book| author_names(book) == ["A"]));
        assert_eq!(books[0].path, "A/One (1)");
        assert!(
            files.exists(Path::new("library/A/One (1)/One - A.epub")),
            "first move undone"
        );
        Ok(())
    }

    #[test]
    fn case_changes() {
        assert_eq!(CaseChange::UpperCase.apply("Dune"), "DUNE");
        assert_eq!(CaseChange::LowerCase.apply("Dune"), "dune");
        assert_eq!(CaseChange::SwapCase.apply("Dune"), "dUNE");
        assert!(BulkEdit::new().is_empty());
    }
}
