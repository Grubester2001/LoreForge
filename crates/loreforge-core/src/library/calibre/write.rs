//! Changing book metadata in a Calibre library.
//!
//! Every change runs in one transaction: either all of it lands or none of it does. Each change
//! also records the book as dirty (see [`mark_dirty`]) and, like Calibre, deletes authors, tags,
//! series, publishers, ratings and languages that no book uses any more.
//!
//! Changing a book's title or first author also renames its folder and files the way Calibre
//! would. After each change the book's `metadata.opf` backup is rewritten.

use std::borrow::Cow;

use jiff::Timestamp;
use rusqlite::types::FromSql;
use rusqlite::{OptionalExtension, ToSql, Transaction, params};

use super::relocate::relocate_book;
use super::{
    CalibreLibrary, LibraryError, UNDEFINED_DATE_TEXT, author_name_from_db, author_name_to_db,
    format_timestamp,
};
use crate::library::ids::{AuthorId, BookId};
use crate::library::model::Rating;
use crate::library::sort::{author_sort, join_author_sorts};
use crate::text::language_code;

/// Title and author Calibre uses when none is given.
pub(super) const UNKNOWN: &str = "Unknown";

/// How one kind of shared value (a tag, a series, ...) is stored: a value table holding each
/// distinct value once, and a link table joining books to values.
///
/// The names are compile-time constants or built from a custom column's integer id, never user
/// input, so building SQL from them is safe. `'names` is the lifetime of the borrowed names.
#[derive(Debug, Clone, Copy)]
pub(super) struct LinkSpec<'names> {
    pub(super) link_table: &'names str,
    pub(super) link_column: &'names str,
    pub(super) value_table: &'names str,
    pub(super) value_column: &'names str,
    /// Whether the link table has an `item_order` column recording the value order.
    pub(super) ordered: bool,
}

pub(super) const TAGS: LinkSpec<'static> = LinkSpec {
    link_table: "books_tags_link",
    link_column: "tag",
    value_table: "tags",
    value_column: "name",
    ordered: false,
};
pub(super) const SERIES: LinkSpec<'static> = LinkSpec {
    link_table: "books_series_link",
    link_column: "series",
    value_table: "series",
    value_column: "name",
    ordered: false,
};
pub(super) const PUBLISHERS: LinkSpec<'static> = LinkSpec {
    link_table: "books_publishers_link",
    link_column: "publisher",
    value_table: "publishers",
    value_column: "name",
    ordered: false,
};
pub(super) const RATINGS: LinkSpec<'static> = LinkSpec {
    link_table: "books_ratings_link",
    link_column: "rating",
    value_table: "ratings",
    value_column: "rating",
    ordered: false,
};
pub(super) const LANGUAGES: LinkSpec<'static> = LinkSpec {
    link_table: "books_languages_link",
    link_column: "lang_code",
    value_table: "languages",
    value_column: "lang_code",
    ordered: true,
};

impl CalibreLibrary {
    /// Change a book's title and its title sort.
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
        self.change_book(book, Folders::Relocate, |transaction| {
            write_title(transaction, book, title)
        })
    }

    /// Replace a book's authors and recompute its author sort.
    ///
    /// Authors are matched to existing ones by name, ignoring ASCII case, as the database does.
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
        let mut names = unique_names(names);
        if names.is_empty() {
            names.push(UNKNOWN);
        }
        self.change_book(book, Folders::Relocate, |transaction| {
            link_authors(transaction, book, &names)
        })
    }

    /// Replace a book's tags.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `tags` - The new tags. Blank and repeated tags (ignoring ASCII case) are skipped; an
    ///   empty list removes all tags.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_tags(&mut self, book: BookId, tags: &[&str]) -> Result<(), LibraryError> {
        let tags = unique_names(tags);
        self.change_book(book, Folders::Keep, |transaction| {
            replace_links(transaction, book, TAGS, &tags)
        })
    }

    /// Put a book in a series, or take it out of its series.
    ///
    /// Taking a book out of a series keeps its series index, as Calibre does.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `series` - The series name, or `None` (or a blank name) for no series.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_series(&mut self, book: BookId, series: Option<&str>) -> Result<(), LibraryError> {
        let series = non_blank(series);
        self.change_book(book, Folders::Keep, |transaction| {
            replace_links(transaction, book, SERIES, series.as_slice())
        })
    }

    /// Set a book's position in its series.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `index` - The position; fractional values such as 1.5 are allowed.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_series_index(&mut self, book: BookId, index: f64) -> Result<(), LibraryError> {
        self.change_book(book, Folders::Keep, |transaction| {
            write_series_index(transaction, book, index)
        })
    }

    /// Set or clear a book's publisher.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `publisher` - The publisher name, or `None` (or a blank name) for none.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_publisher(
        &mut self,
        book: BookId,
        publisher: Option<&str>,
    ) -> Result<(), LibraryError> {
        let publisher = non_blank(publisher);
        self.change_book(book, Folders::Keep, |transaction| {
            replace_links(transaction, book, PUBLISHERS, publisher.as_slice())
        })
    }

    /// Set or clear a book's rating.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `rating` - The rating, or `None` for unrated. A rating of zero half-stars also clears
    ///   it, as in Calibre.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_rating(&mut self, book: BookId, rating: Option<Rating>) -> Result<(), LibraryError> {
        self.change_book(book, Folders::Keep, |transaction| {
            write_rating(transaction, book, rating)
        })
    }

    /// Replace a book's languages.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `codes` - Languages, primary first: ISO 639 codes such as `"eng"` or `"en"`, or English
    ///   names such as `"French"`. Each is stored as its ISO 639-3 code, as Calibre stores it;
    ///   unknown languages and repeats are skipped.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_languages(&mut self, book: BookId, codes: &[&str]) -> Result<(), LibraryError> {
        self.change_book(book, Folders::Keep, |transaction| {
            write_languages(transaction, book, codes)
        })
    }

    /// Replace a book's external identifiers (ISBN, ASIN, ...).
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `identifiers` - `(scheme, value)` pairs such as `("isbn", "9780441013593")`. Schemes are
    ///   lower-cased with `:` and `,` removed, as Calibre requires; pairs with a blank scheme or
    ///   value are skipped, and a repeated scheme keeps its last value.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_identifiers(
        &mut self,
        book: BookId,
        identifiers: &[(&str, &str)],
    ) -> Result<(), LibraryError> {
        self.change_book(book, Folders::Keep, |transaction| {
            replace_identifiers(transaction, book, identifiers)
        })
    }

    /// Set or clear a book's description.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `comments` - The description (usually HTML), or `None` (or blank text) to remove it.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_comments(
        &mut self,
        book: BookId,
        comments: Option<&str>,
    ) -> Result<(), LibraryError> {
        self.change_book(book, Folders::Keep, |transaction| {
            write_comments(transaction, book, comments)
        })
    }

    /// Set or clear a book's publication date.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `published` - The date, or `None`, which is stored as Calibre's "undefined date".
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`], [`LibraryError::BookNotFound`], or
    /// [`LibraryError::Database`].
    pub fn set_published(
        &mut self,
        book: BookId,
        published: Option<Timestamp>,
    ) -> Result<(), LibraryError> {
        self.change_book(book, Folders::Keep, |transaction| {
            write_published(transaction, book, published)
        })
    }

    /// Run `apply` on `book` inside one transaction, mark the book dirty and commit, then write
    /// its `metadata.opf` backup.
    ///
    /// Shared by every setter: checks the library is writable and the book exists first, and
    /// rolls everything back if any step fails (the transaction is dropped without commit). With
    /// [`Folders::Relocate`], the book's folder and files are also renamed to match its new title
    /// and first author; the renames are reversed if the change does not commit.
    pub(super) fn change_book(
        &mut self,
        book: BookId,
        folders: Folders,
        apply: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<()>,
    ) -> Result<(), LibraryError> {
        self.ensure_writable()?;
        if folders == Folders::Relocate {
            // A folder must not move while its backup is being written into it.
            self.finish_backups(true)?;
        }
        let transaction = self.conn.transaction()?;
        transaction
            .prepare_cached("SELECT 1 FROM books WHERE id = ?1")?
            .query_row([book], |_row| Ok(()))
            .optional()?
            .ok_or(LibraryError::BookNotFound(book))?;
        apply(&transaction)?;
        let moves = match folders {
            Folders::Relocate => Some(relocate_book(
                &transaction,
                self.files.as_ref(),
                &self.root,
                book,
            )?),
            Folders::Keep => None,
        };
        let committed = mark_dirty(&transaction, book).and_then(|()| transaction.commit());
        match (committed, moves) {
            (Ok(()), Some(moves)) => moves.finish(self.files.as_ref()),
            (Ok(()), None) => {}
            (Err(error), moves) => {
                if let Some(moves) = moves {
                    moves.undo(self.files.as_ref());
                }
                return Err(error.into());
            }
        }
        self.backup_after_change(&[book]);
        Ok(())
    }
}

/// Whether a change can affect the book's folder and file names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Folders {
    /// The change alters the title or first author: rename folder and files to match.
    Relocate,
    /// The change does not affect names.
    Keep,
}

/// Link `book` to exactly the authors `names` (in order, already deduplicated and non-empty),
/// creating authors that do not exist yet, recompute its author sort, and delete previously
/// linked authors no book uses any more.
///
/// As in Calibre, `&` in a name is stored as `;` (it separates authors), and a name that
/// differs from an existing author only in letter case renames that author for every book. The
/// other books' author sorts are recomputed with the new name's sort (the author's own stored
/// sort is kept, as Calibre keeps it) and they are marked changed.
pub(super) fn link_authors(
    transaction: &Transaction<'_>,
    book: BookId,
    names: &[&str],
) -> rusqlite::Result<()> {
    let previous: Vec<AuthorId> = linked_ids(transaction, "books_authors_link", "author", book)?;
    transaction
        .prepare_cached("DELETE FROM books_authors_link WHERE book = ?1")?
        .execute([book])?;

    let mut sorts = Vec::with_capacity(names.len());
    for &name in names {
        let name = if name.contains('&') {
            Cow::Owned(name.replace('&', ";"))
        } else {
            Cow::Borrowed(name)
        };
        let stored_name = author_name_to_db(&name);
        transaction
            .prepare_cached(
                "INSERT INTO authors(name, sort) VALUES (?1, ?2) ON CONFLICT(name) DO NOTHING",
            )?
            .execute(params![stored_name, author_sort(&name)])?;
        let renamed = rename_case(transaction, "authors", "name", &stored_name)?;
        let (author, sort): (AuthorId, Option<String>) = transaction
            .prepare_cached("SELECT id, sort FROM authors WHERE name = ?1")?
            .query_row([&stored_name], |row| Ok((row.get(0)?, row.get(1)?)))?;
        transaction
            .prepare_cached("INSERT INTO books_authors_link(book, author) VALUES (?1, ?2)")?
            .execute(params![book, author])?;
        if renamed {
            let new_sort = author_sort(&name).into_owned();
            let others: Vec<BookId> =
                linked_books(transaction, "books_authors_link", "author", author)?;
            for other in others.into_iter().filter(|&other| other != book) {
                refresh_author_sort(transaction, other, author, &new_sort)?;
            }
            sorts.push(new_sort);
        } else {
            sorts.push(sort.unwrap_or_else(|| author_sort(&name).into_owned()));
        }
    }
    transaction
        .prepare_cached("UPDATE books SET author_sort = ?1 WHERE id = ?2")?
        .execute(params![
            join_author_sorts(sorts.iter().map(String::as_str)),
            book
        ])?;
    delete_orphans(
        transaction,
        "authors",
        "books_authors_link",
        "author",
        &previous,
    )
}

/// Give the value `value_column = value` its spelling `value` when it is stored with different
/// letter case (value columns compare ignoring ASCII case, like Calibre's `NOCASE` columns).
///
/// # Returns
///
/// Whether the value was renamed.
fn rename_case<V: ToSql>(
    transaction: &Transaction<'_>,
    value_table: &str,
    value_column: &str,
    value: V,
) -> rusqlite::Result<bool> {
    let changed = transaction
        .prepare_cached(&format!(
            "UPDATE {value_table} SET {value_column} = ?1 \
             WHERE {value_column} = ?1 AND {value_column} <> ?1 COLLATE BINARY"
        ))?
        .execute([value])?;
    Ok(changed > 0)
}

/// The books linked to the value `id` through `link_table`.
fn linked_books(
    transaction: &Transaction<'_>,
    link_table: &str,
    link_column: &str,
    id: impl ToSql,
) -> rusqlite::Result<Vec<BookId>> {
    transaction
        .prepare_cached(&format!(
            "SELECT book FROM {link_table} WHERE {link_column} = ?1"
        ))?
        .query_map([id], |row| row.get(0))?
        .collect()
}

/// Recompute `book`'s author sort after the author `renamed` changed case, giving that author
/// the sort `renamed_sort` and the others their stored sorts, and mark the book changed.
fn refresh_author_sort(
    transaction: &Transaction<'_>,
    book: BookId,
    renamed: AuthorId,
    renamed_sort: &str,
) -> rusqlite::Result<()> {
    let sorts: Vec<String> = transaction
        .prepare_cached(
            "SELECT authors.id, authors.sort, authors.name FROM books_authors_link AS link \
             JOIN authors ON authors.id = link.author WHERE link.book = ?1 ORDER BY link.id",
        )?
        .query_map([book], |row| {
            let author: AuthorId = row.get(0)?;
            if author == renamed {
                return Ok(renamed_sort.to_owned());
            }
            let sort: Option<String> = row.get(1)?;
            let name: String = row.get(2)?;
            Ok(sort.unwrap_or_else(|| author_sort(&author_name_from_db(name)).into_owned()))
        })?
        .collect::<rusqlite::Result<_>>()?;
    transaction
        .prepare_cached("UPDATE books SET author_sort = ?1 WHERE id = ?2")?
        .execute(params![
            join_author_sorts(sorts.iter().map(String::as_str)),
            book
        ])?;
    mark_dirty(transaction, book)
}

/// Set `book`'s title (trimmed, and "Unknown" when empty, as in Calibre) and its title sort.
///
/// The sort is set here, as Calibre sets it, because the library's own trigger compares titles
/// ignoring case and so misses a change of case.
pub(super) fn write_title(
    transaction: &Transaction<'_>,
    book: BookId,
    title: &str,
) -> rusqlite::Result<()> {
    transaction
        .prepare_cached("UPDATE books SET title = ?1, sort = title_sort(?1) WHERE id = ?2")?
        .execute(params![non_empty_or_unknown(title.trim()), book])?;
    Ok(())
}

/// A sort column of the `books` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SortColumn {
    /// The title sort, `books.sort`.
    Title,
    /// The author sort, `books.author_sort`.
    Authors,
}

/// Set one of `book`'s sorts to `sort`, trimmed.
pub(super) fn write_sort(
    transaction: &Transaction<'_>,
    book: BookId,
    column: SortColumn,
    sort: &str,
) -> rusqlite::Result<()> {
    let sql = match column {
        SortColumn::Title => "UPDATE books SET sort = ?1 WHERE id = ?2",
        SortColumn::Authors => "UPDATE books SET author_sort = ?1 WHERE id = ?2",
    };
    transaction
        .prepare_cached(sql)?
        .execute(params![sort.trim(), book])?;
    Ok(())
}

/// Set `book`'s position in its series.
pub(super) fn write_series_index(
    transaction: &Transaction<'_>,
    book: BookId,
    index: f64,
) -> rusqlite::Result<()> {
    transaction
        .prepare_cached("UPDATE books SET series_index = ?1 WHERE id = ?2")?
        .execute(params![index, book])?;
    Ok(())
}

/// Set or clear `book`'s rating; zero half-stars clears it, as in Calibre.
pub(super) fn write_rating(
    transaction: &Transaction<'_>,
    book: BookId,
    rating: Option<Rating>,
) -> rusqlite::Result<()> {
    let half_stars = rating
        .map(Rating::half_stars)
        .filter(|&half_stars| half_stars > 0);
    replace_links(transaction, book, RATINGS, half_stars.as_slice())
}

/// Replace `book`'s languages with `codes`, each read as Calibre reads a language (a code such
/// as `en`, `fra` or `pt-BR`, or an English name such as `German`) and stored as its ISO 639-3
/// code; unknown languages and repeats are skipped.
pub(super) fn write_languages<S: AsRef<str>>(
    transaction: &Transaction<'_>,
    book: BookId,
    codes: &[S],
) -> rusqlite::Result<()> {
    let mut canonical: Vec<String> = Vec::with_capacity(codes.len());
    for code in codes.iter().filter_map(|code| language_code(code.as_ref())) {
        if !canonical.contains(&code) {
            canonical.push(code);
        }
    }
    replace_links(transaction, book, LANGUAGES, &canonical)
}

/// Replace all of `book`'s identifiers with `identifiers`, (type, value) pairs.
pub(super) fn replace_identifiers<S: AsRef<str>, V: AsRef<str>>(
    transaction: &Transaction<'_>,
    book: BookId,
    identifiers: &[(S, V)],
) -> rusqlite::Result<()> {
    transaction.execute("DELETE FROM identifiers WHERE book = ?1", [book])?;
    identifiers.iter().try_for_each(|(scheme, value)| {
        write_identifier(transaction, book, scheme.as_ref(), value.as_ref())
    })
}

/// Add, replace or (given a blank value) remove one of `book`'s identifiers. The scheme is
/// lower-cased with `:` and `,` removed, as Calibre requires; a blank scheme is skipped.
pub(super) fn write_identifier(
    transaction: &Transaction<'_>,
    book: BookId,
    scheme: &str,
    value: &str,
) -> rusqlite::Result<()> {
    let scheme: String = scheme
        .trim()
        .chars()
        .filter(|character| !matches!(character, ':' | ','))
        .flat_map(char::to_lowercase)
        .collect();
    let value = value.trim();
    if scheme.is_empty() {
        return Ok(());
    }
    if value.is_empty() {
        transaction
            .prepare_cached("DELETE FROM identifiers WHERE book = ?1 AND type = ?2")?
            .execute(params![book, scheme])?;
    } else {
        // An upsert keeps a changed identifier in its place (its row id), as Calibre does.
        transaction
            .prepare_cached(
                "INSERT INTO identifiers(book, type, val) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(book, type) DO UPDATE SET val = excluded.val",
            )?
            .execute(params![book, scheme, value])?;
    }
    Ok(())
}

/// Set or clear `book`'s description; blank text clears it.
pub(super) fn write_comments(
    transaction: &Transaction<'_>,
    book: BookId,
    comments: Option<&str>,
) -> rusqlite::Result<()> {
    match comments.filter(|text| !text.trim().is_empty()) {
        Some(text) => transaction
            .prepare_cached(
                "INSERT INTO comments(book, text) VALUES (?1, ?2) \
                 ON CONFLICT(book) DO UPDATE SET text = excluded.text",
            )?
            .execute(params![book, text])?,
        None => transaction
            .prepare_cached("DELETE FROM comments WHERE book = ?1")?
            .execute([book])?,
    };
    Ok(())
}

/// Set `book`'s publication date; `None` stores Calibre's "undefined date".
pub(super) fn write_published(
    transaction: &Transaction<'_>,
    book: BookId,
    published: Option<Timestamp>,
) -> rusqlite::Result<()> {
    let text = published.map_or_else(|| UNDEFINED_DATE_TEXT.to_owned(), format_timestamp);
    transaction
        .prepare_cached("UPDATE books SET pubdate = ?1 WHERE id = ?2")?
        .execute(params![text, book])?;
    Ok(())
}

/// Link `book` to exactly `values` (in order), creating values that do not exist yet and
/// deleting previously linked values that no book uses any more. A value that differs from a
/// stored one only in letter case renames it, as in Calibre, and every other book linked to it
/// is marked changed.
pub(super) fn replace_links<V: ToSql>(
    transaction: &Transaction<'_>,
    book: BookId,
    spec: LinkSpec<'_>,
    values: &[V],
) -> rusqlite::Result<()> {
    let LinkSpec {
        link_table,
        link_column,
        value_table,
        value_column,
        ordered,
    } = spec;
    let previous: Vec<i64> = linked_ids(transaction, link_table, link_column, book)?;
    transaction
        .prepare_cached(&format!("DELETE FROM {link_table} WHERE book = ?1"))?
        .execute([book])?;

    if !values.is_empty() {
        let mut insert_value = transaction.prepare_cached(&format!(
            "INSERT INTO {value_table}({value_column}) VALUES (?1) \
             ON CONFLICT({value_column}) DO NOTHING"
        ))?;
        let mut insert_link = transaction.prepare_cached(&if ordered {
            format!(
                "INSERT INTO {link_table}(book, {link_column}, item_order) \
                 SELECT ?1, id, ?3 FROM {value_table} WHERE {value_column} = ?2"
            )
        } else {
            format!(
                "INSERT INTO {link_table}(book, {link_column}) \
                 SELECT ?1, id FROM {value_table} WHERE {value_column} = ?2"
            )
        })?;
        for (position, value) in values.iter().enumerate() {
            insert_value.execute([value])?;
            if rename_case(transaction, value_table, value_column, value)? {
                let id: i64 = transaction
                    .prepare_cached(&format!(
                        "SELECT id FROM {value_table} WHERE {value_column} = ?1"
                    ))?
                    .query_row([value], |row| row.get(0))?;
                for other in linked_books(transaction, link_table, link_column, id)? {
                    mark_dirty(transaction, other)?;
                }
            }
            if ordered {
                let order = i64::try_from(position).unwrap_or(i64::MAX);
                insert_link.execute(params![book, value, order])?;
            } else {
                insert_link.execute(params![book, value])?;
            }
        }
    }
    delete_orphans(transaction, value_table, link_table, link_column, &previous)
}

/// Delete each of `candidates` from `value_table` unless some book still links to it.
fn delete_orphans<T: ToSql>(
    transaction: &Transaction<'_>,
    value_table: &str,
    link_table: &str,
    link_column: &str,
    candidates: &[T],
) -> rusqlite::Result<()> {
    if candidates.is_empty() {
        return Ok(());
    }
    let mut delete = transaction.prepare_cached(&format!(
        "DELETE FROM {value_table} WHERE id = ?1 \
         AND NOT EXISTS (SELECT 1 FROM {link_table} WHERE {link_column} = ?1)"
    ))?;
    for candidate in candidates {
        delete.execute([candidate])?;
    }
    Ok(())
}

/// Record that a book's metadata changed, the way Calibre does: bump `last_modified` and queue
/// the book for an OPF backup rewrite.
pub(super) fn mark_dirty(transaction: &Transaction<'_>, book: BookId) -> rusqlite::Result<()> {
    transaction
        .prepare_cached("UPDATE books SET last_modified = ?1 WHERE id = ?2")?
        .execute(params![format_timestamp(Timestamp::now()), book])?;
    transaction
        .prepare_cached("INSERT OR IGNORE INTO metadata_dirtied(book) VALUES (?1)")?
        .execute([book])?;
    Ok(())
}

/// Ids linked to `book` through a `books_*_link` table.
fn linked_ids<T: FromSql>(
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

/// The trimmed text, or `None` when it is missing or blank.
pub(super) fn non_blank(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// Trim names and drop blanks and repeats (ignoring ASCII case, like SQLite's `NOCASE`),
/// keeping the first spelling and the original order.
pub(super) fn unique_names<'a>(names: &[&'a str]) -> Vec<&'a str> {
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
    use crate::library::model::Book;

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

    fn only_book(library: &CalibreLibrary) -> Book {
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

    /// A second book in `library`, for changes that reach other books.
    fn add_book(library: &CalibreLibrary, title: &str) -> BookId {
        library
            .conn
            .execute(
                "INSERT INTO books(title, path) VALUES (?1, 'c/d (2)')",
                [title],
            )
            .expect("insert book");
        BookId::new(library.conn.last_insert_rowid())
    }

    fn dirty_books(library: &CalibreLibrary) -> Vec<i64> {
        library
            .conn
            .prepare("SELECT book FROM metadata_dirtied ORDER BY book")
            .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
            .expect("read dirty books")
    }

    #[test]
    fn a_change_of_case_renames_the_tag_for_every_book() -> Result<(), LibraryError> {
        let (mut library, first) = library_with_book("One");
        let second = add_book(&library, "Two");
        library.set_tags(first, &["Sci", "Keep"])?;
        library.conn.execute("DELETE FROM metadata_dirtied", [])?;

        library.set_tags(second, &["sci"])?;

        assert_eq!(library.book(first)?.tags, ["sci", "Keep"]);
        assert_eq!(library.book(second)?.tags, ["sci"]);
        assert_eq!(count(&library, "tags"), 2);
        assert_eq!(dirty_books(&library), [first.get(), second.get()]);
        Ok(())
    }

    #[test]
    fn a_change_of_case_renames_the_author_for_every_book() -> Result<(), LibraryError> {
        let (mut library, first) = library_with_book("One");
        let second = add_book(&library, "Two");
        library.set_authors(first, &["Bo Body", "X"])?;
        library.conn.execute("DELETE FROM metadata_dirtied", [])?;

        library.set_authors(second, &["bo body"])?;

        let first_book = library.book(first)?;
        let names: Vec<&str> = first_book.authors.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["bo body", "X"]);
        // As in Calibre: the books' sorts follow the new name, the author's stored sort stays.
        assert_eq!(first_book.author_sort, "body, bo & X");
        assert_eq!(library.book(second)?.author_sort, "body, bo");
        assert_eq!(first_book.authors[0].sort, "Body, Bo");
        assert_eq!(dirty_books(&library), [first.get(), second.get()]);
        Ok(())
    }

    #[test]
    fn ampersands_in_author_names_become_semicolons() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("One");

        library.set_authors(id, &["P & Q", "R"])?;

        let book = only_book(&library);
        let names: Vec<&str> = book.authors.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["P ; Q", "R"]);
        assert_eq!(book.author_sort, "Q, P ; & R");
        Ok(())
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

        // The first spelling given renames the stored tag, as in Calibre.
        assert_eq!(only_book(&library).tags, ["SciFi", "classic"]);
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
    fn series_set_sorts_and_clears_keeping_index() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("The Two Towers");

        library.set_series(id, Some(" The Lord of the Rings "))?;
        library.set_series_index(id, 2.5)?;
        let sort: String = library
            .conn
            .query_row("SELECT sort FROM series", [], |row| row.get(0))?;
        let series = only_book(&library).series.expect("in a series");
        library.set_series(id, None)?;

        assert_eq!(
            (series.name.as_str(), series.index),
            ("The Lord of the Rings", 2.5)
        );
        assert_eq!(sort, "Lord of the Rings, The");
        assert_eq!(only_book(&library).series, None);
        assert_eq!(count(&library, "series"), 0);
        let index: f64 = library
            .conn
            .query_row("SELECT series_index FROM books", [], |row| row.get(0))?;
        assert!((index - 2.5).abs() < f64::EPSILON);
        Ok(())
    }

    #[test]
    fn publisher_set_and_cleared() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Dune");

        library.set_publisher(id, Some("Ace"))?;
        let set = only_book(&library).publisher;
        library.set_publisher(id, Some("  "))?;

        assert_eq!(set.as_deref(), Some("Ace"));
        assert_eq!(only_book(&library).publisher, None);
        assert_eq!(count(&library, "publishers"), 0);
        Ok(())
    }

    #[test]
    fn rating_zero_clears_like_calibre() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Dune");

        library.set_rating(id, Rating::from_half_stars(6))?;
        let set = only_book(&library).rating;
        library.set_rating(id, Rating::from_half_stars(0))?;

        assert_eq!(set.map(Rating::half_stars), Some(6));
        assert_eq!(only_book(&library).rating, None);
        assert_eq!(count(&library, "ratings"), 0);
        Ok(())
    }

    #[test]
    fn languages_keep_order_and_become_codes() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Dune");

        library.set_languages(id, &["FRA", "eng", "fr", " ", "German", "bogus"])?;

        assert_eq!(only_book(&library).languages, ["fra", "eng", "deu"]);
        Ok(())
    }

    #[test]
    fn identifiers_are_normalized_and_replaced() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Dune");
        library.set_identifiers(id, &[("old", "1")])?;

        library.set_identifiers(
            id,
            &[
                ("ISBN:", " 978 "),
                ("goodreads", "42"),
                ("", "x"),
                ("goodreads", "43"),
            ],
        )?;

        let identifiers = only_book(&library).identifiers;
        assert_eq!(identifiers.len(), 2);
        assert_eq!(identifiers["isbn"], "978");
        assert_eq!(identifiers["goodreads"], "43");
        Ok(())
    }

    #[test]
    fn comments_upsert_and_delete() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("Dune");

        library.set_comments(id, Some("<p>First</p>"))?;
        library.set_comments(id, Some("<p>Second</p>"))?;
        let set = only_book(&library).comments;
        library.set_comments(id, Some(""))?;

        assert_eq!(set.as_deref(), Some("<p>Second</p>"));
        assert_eq!(count(&library, "comments"), 0);
        Ok(())
    }

    #[test]
    fn published_date_round_trips_and_clears_to_placeholder() -> Result<(), LibraryError> {
        let (mut library, id) = library_with_book("The Hobbit");
        let date: Timestamp = "1937-09-21T00:00:00Z".parse().expect("valid date");

        library.set_published(id, Some(date))?;
        let set = only_book(&library).published;
        library.set_published(id, None)?;
        let stored: String = library
            .conn
            .query_row("SELECT pubdate FROM books", [], |row| row.get(0))?;

        assert_eq!(set, Some(date));
        assert_eq!(stored, UNDEFINED_DATE_TEXT);
        Ok(())
    }

    #[test]
    fn unique_names_trims_and_ignores_ascii_case() {
        assert_eq!(unique_names(&[" a ", "A", "", "b"]), ["a", "b"]);
    }
}
