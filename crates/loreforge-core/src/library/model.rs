//! The in-memory book record shared by every part of LoreForge.
//!
//! Fields are public because these are plain data records: every invariant lives in a field's
//! type (for example [`Rating`] only holds 0 to 10), so there is nothing for accessors to guard.

use std::collections::BTreeMap;

use indexmap::IndexMap;
use jiff::Timestamp;
use uuid::Uuid;

use crate::library::ids::{AuthorId, BookId, SeriesId};

/// A star rating stored as half-stars, 0 to 10 (so 7 means three and a half stars).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rating(u8);

impl Rating {
    /// Largest stored value: five stars.
    pub const MAX_HALF_STARS: u8 = 10;

    /// Create a rating from half-stars.
    ///
    /// # Arguments
    ///
    /// * `half_stars` - 0 to [`Self::MAX_HALF_STARS`].
    ///
    /// # Returns
    ///
    /// `None` when `half_stars` is out of range.
    #[must_use]
    pub const fn from_half_stars(half_stars: u8) -> Option<Self> {
        if half_stars <= Self::MAX_HALF_STARS {
            Some(Self(half_stars))
        } else {
            None
        }
    }

    /// The rating in half-stars, 0 to 10.
    #[must_use]
    pub const fn half_stars(self) -> u8 {
        self.0
    }
}

/// One author of a book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    /// Row id in the library.
    pub id: AuthorId,
    /// Display name, e.g. "Frank Herbert".
    pub name: String,
    /// Sort form, e.g. "Herbert, Frank".
    pub sort: String,
}

/// The series a book belongs to and its position in it.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesEntry {
    /// Row id of the series.
    pub id: SeriesId,
    /// Series name, e.g. "Dune".
    pub name: String,
    /// Position in the series; fractional values such as 1.5 are allowed.
    pub index: f64,
}

/// The value of a custom column for one book. Which variant applies depends on the column's
/// type (see `CustomDatatype` in the Calibre module).
#[derive(Debug, Clone, PartialEq)]
pub enum CustomValue {
    /// Text, long text (comments) or one of a fixed list of choices (enumeration).
    Text(String),
    /// Several texts, for a column that holds a list (like tags or names).
    Texts(Vec<String>),
    /// A series name and the position in it.
    Series {
        /// Series name.
        name: String,
        /// Position in the series.
        index: f64,
    },
    /// A whole number.
    Int(i64),
    /// A decimal number.
    Float(f64),
    /// Yes or no.
    Bool(bool),
    /// A date and time.
    Date(Timestamp),
    /// A star rating.
    Rating(Rating),
}

/// One stored file of a book, such as its EPUB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookFile {
    /// Upper-case format name, e.g. "EPUB".
    pub format: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// File name without extension inside the book folder, e.g. "Dune - Frank Herbert".
    pub file_stem: String,
}

/// Everything LoreForge knows about one book.
#[derive(Debug, Clone, PartialEq)]
pub struct Book {
    /// Row id in the library.
    pub id: BookId,
    /// Stable identifier that survives moving the book between libraries.
    pub uuid: Option<Uuid>,
    /// Display title.
    pub title: String,
    /// Sort form of the title, e.g. "Hobbit, The".
    pub title_sort: String,
    /// Authors in display order.
    pub authors: Vec<Author>,
    /// Combined author sort, e.g. "Tolkien, J. R. R. & Tolkien, Christopher".
    pub author_sort: String,
    /// The series, if the book is part of one.
    pub series: Option<SeriesEntry>,
    /// Tags in the order they were attached.
    pub tags: Vec<String>,
    /// Publisher name.
    pub publisher: Option<String>,
    /// User rating.
    pub rating: Option<Rating>,
    /// ISO 639 language codes, primary language first.
    pub languages: Vec<String>,
    /// External identifiers by scheme, e.g. `"isbn" -> "9780441013593"`, in the order the
    /// library stores them (the order Calibre writes them in a book's `metadata.opf`).
    pub identifiers: IndexMap<String, String>,
    /// Description, usually HTML.
    pub comments: Option<String>,
    /// Stored files, one per format.
    pub files: Vec<BookFile>,
    /// Folder of the book relative to the library root, e.g. "Frank Herbert/Dune (1)".
    pub path: String,
    /// Whether `cover.jpg` exists in the book folder.
    pub has_cover: bool,
    /// When the book was added to the library.
    pub added: Option<Timestamp>,
    /// Publication date.
    pub published: Option<Timestamp>,
    /// When the book's metadata last changed.
    pub last_modified: Option<Timestamp>,
    /// Values of the library's custom columns, by column label (without the `#`). Columns with
    /// no value for this book are absent.
    pub custom: BTreeMap<String, CustomValue>,
}

/// A user category: a named, hand-picked group of values from other fields, such as a few
/// authors and tags gathered under "Favourites". A `.` in the name nests it under the category
/// before the dot ("Favourites.Space" sits under "Favourites").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCategory {
    /// Full name, including the names of the categories above it.
    pub name: String,
    /// The values in the category, in the user's order.
    pub items: Vec<CategoryItem>,
}

/// One value in a [`UserCategory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryItem {
    /// The value as the field shows it, e.g. "Frank Herbert", "fantasy" or, for a rating, the
    /// number of stars.
    pub value: String,
    /// The field it comes from, as Calibre names it: `authors`, `tags`, `series`, `publisher`,
    /// `languages`, `rating`, `formats`, `identifiers` or a custom column such as `#genre`.
    pub field: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rating_accepts_zero_to_ten_half_stars() {
        assert_eq!(Rating::from_half_stars(0).map(Rating::half_stars), Some(0));
        assert_eq!(
            Rating::from_half_stars(10).map(Rating::half_stars),
            Some(10)
        );
        assert_eq!(Rating::from_half_stars(11), None);
    }
}
