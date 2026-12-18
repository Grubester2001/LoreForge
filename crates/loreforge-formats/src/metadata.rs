//! The metadata stored inside a book file, independent of any library.

use std::collections::BTreeMap;

use jiff::Timestamp;
use loreforge_core::library::model::Rating;

/// Metadata embedded in a book file. Absent values are `None` or empty.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BookMetadata {
    /// Display title.
    pub title: Option<String>,
    /// Sort form of the title, e.g. "Hobbit, The".
    pub title_sort: Option<String>,
    /// Authors in display order.
    pub authors: Vec<String>,
    /// Combined author sort, e.g. "Herbert, Frank & Herbert, Brian".
    pub author_sort: Option<String>,
    /// Tags (subjects), in file order.
    pub tags: Vec<String>,
    /// The series and the book's position in it.
    pub series: Option<Series>,
    /// Publisher name.
    pub publisher: Option<String>,
    /// Publication date.
    pub published: Option<Timestamp>,
    /// ISO 639-2/3 language codes such as `eng`, primary language first.
    pub languages: Vec<String>,
    /// External identifiers by lower-case scheme, e.g. `"isbn" -> "9780441013593"`.
    pub identifiers: BTreeMap<String, String>,
    /// Description, usually HTML.
    pub comments: Option<String>,
    /// Star rating.
    pub rating: Option<Rating>,
}

/// A series and a book's position in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    /// Series name.
    pub name: String,
    /// Position in the series; 1 when the file does not say.
    pub index: f64,
}
