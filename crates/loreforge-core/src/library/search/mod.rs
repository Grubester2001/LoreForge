//! Searching books with Calibre's search language.
//!
//! Supported, with Calibre's meaning (checked against `calibredb search`):
//!
//! * Bare words search the title, authors, tags, series, publisher, comments, languages, formats
//!   and custom text columns, ignoring case and accents: `dune`, `"good omens"`.
//! * `field:value` searches one field: `title:dune`, `tags:classic`, `#shelf:top`. An unknown
//!   field name makes the whole word an ordinary search term.
//! * `field:=value` asks for the whole value (ignoring case), `field:~regex` for a
//!   case-insensitive regular expression, and `field:true` / `field:false` for whether the field
//!   has a value. A value ending in `.` (`tags:fantasy.`) also matches its children in a
//!   hierarchy.
//! * Numbers take `=`, `!=`, `>`, `>=`, `<`, `<=`: `rating:>3` (stars), `series_index:2`, `id:>40`,
//!   `size:<1M`, `#pages:>400`.
//! * Dates take the same operators with a year, month or day (`pubdate:1965`,
//!   `pubdate:<1940-01-01`) or `today`, `yesterday`, `thismonth`, `thisyear`, `10daysago`.
//! * `identifiers:isbn:978` (also `isbn:978`), `languages:french`, `cover:true`, yes/no columns
//!   with `#read:yes`.
//! * `and`, `or`, `not` and parentheses; terms side by side are joined with `and`.
//! * With [`SearchDefinitions`] from the library: `search:name` runs a saved search (the name
//!   ignores case), `vl:name` a virtual library (the name must match exactly), and
//!   `@category:anything` finds books with any value in a user category (`@category:false`:
//!   none). As in Calibre, a value shorter than two characters after `@category:` matches
//!   nothing, and a category's subcategories do not count as part of it.
//!
//! Full-text search of book contents needs text extracted from the book files and arrives with
//! the format readers.

mod eval;
mod fields;
mod parse;
mod text;

use std::collections::BTreeMap;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use rayon::prelude::{IntoParallelRefIterator, ParallelIterator};
use thiserror::Error;

use crate::library::ids::BookId;
use crate::library::model::{Book, UserCategory};

/// Why a query could not be understood.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SearchError {
    /// The query is not well formed, e.g. it ends with `or` or a parenthesis is unclosed.
    #[error("invalid search: {0}")]
    Syntax(&'static str),
    /// A `~` value is not a valid regular expression.
    #[error("invalid regular expression: {0}")]
    Regex(String),
    /// `search:name` names no saved search.
    #[error("unknown saved search: {0}")]
    UnknownSavedSearch(String),
    /// `vl:name` names no virtual library.
    #[error("no such virtual library: {0}")]
    UnknownVirtualLibrary(String),
    /// A saved search or virtual library refers back to itself, directly or through others.
    #[error("saved search or virtual library refers to itself: {0}")]
    Recursive(String),
}

/// The named searches and categories a query can refer to, as stored in the library.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchDefinitions {
    /// Saved searches: name to query.
    pub saved_searches: BTreeMap<String, String>,
    /// Virtual libraries: name to query.
    pub virtual_libraries: BTreeMap<String, String>,
    /// User categories, in the library's order.
    pub user_categories: Vec<UserCategory>,
}

/// A parsed search query, ready to test books against.
#[derive(Debug, Clone)]
pub struct Query {
    expr: parse::Expr,
}

impl Query {
    /// Parse a query in Calibre's search language (see the module documentation).
    ///
    /// An empty query matches every book.
    ///
    /// Saved searches, virtual libraries and user categories are unknown here; use
    /// [`Self::parse_with`] for queries that refer to them.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::Syntax`] for a malformed query, [`SearchError::Regex`] for an
    /// invalid regular expression and [`SearchError::UnknownSavedSearch`] or
    /// [`SearchError::UnknownVirtualLibrary`] for any `search:` or `vl:` term.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_core::library::search::Query;
    ///
    /// assert!(Query::parse("tags:classic and not rating:<3").is_ok());
    /// assert!(Query::parse("dune or").is_err());
    /// ```
    pub fn parse(query: &str) -> Result<Self, SearchError> {
        Self::parse_with(query, &SearchDefinitions::default())
    }

    /// Parse a query that may refer to the library's saved searches, virtual libraries and user
    /// categories. Their current definitions are copied into the query, so later changes to
    /// `definitions` do not affect it.
    ///
    /// # Arguments
    ///
    /// * `query` - The query text.
    /// * `definitions` - The library's named searches and categories, for example from
    ///   `CalibreLibrary::search_definitions`.
    ///
    /// # Errors
    ///
    /// As [`Self::parse`], for the query and any saved search or virtual library it uses, plus
    /// [`SearchError::UnknownSavedSearch`], [`SearchError::UnknownVirtualLibrary`] and
    /// [`SearchError::Recursive`].
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_core::library::search::{Query, SearchDefinitions};
    ///
    /// let mut definitions = SearchDefinitions::default();
    /// definitions
    ///     .saved_searches
    ///     .insert("Classics".to_owned(), "tags:classic".to_owned());
    /// assert!(Query::parse_with("search:classics and rating:>3", &definitions).is_ok());
    /// assert!(Query::parse_with("search:missing", &definitions).is_err());
    /// ```
    pub fn parse_with(query: &str, definitions: &SearchDefinitions) -> Result<Self, SearchError> {
        parse::parse(query, definitions).map(|expr| Self { expr })
    }

    /// Whether `book` matches the query.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to test.
    /// * `context` - The time zone and current date, for date terms.
    #[must_use]
    pub fn matches(&self, book: &Book, context: &SearchContext) -> bool {
        self.expr.matches(book, context)
    }
}

/// The time zone and date that relative dates (`today`, `10daysago`) and calendar comparisons use.
#[derive(Debug, Clone)]
pub struct SearchContext {
    time_zone: TimeZone,
    today: Date,
}

impl SearchContext {
    /// The system time zone and the current date.
    #[must_use]
    pub fn now() -> Self {
        Self::at(Timestamp::now(), TimeZone::system())
    }

    /// A fixed moment and time zone, e.g. for reproducible results.
    ///
    /// # Arguments
    ///
    /// * `now` - The moment `today` refers to.
    /// * `time_zone` - The zone in which stored times are turned into calendar dates.
    #[must_use]
    pub fn at(now: Timestamp, time_zone: TimeZone) -> Self {
        let today = time_zone.to_datetime(now).date();
        Self { time_zone, today }
    }

    /// The calendar date of `time` in this context's time zone.
    fn date_of(&self, time: Timestamp) -> Date {
        self.time_zone.to_datetime(time).date()
    }

    /// The dates `[start, end)` a date value covers: a year, month, day or relative day.
    fn date_range(&self, value: &str) -> Option<(Date, Date)> {
        let day = |date: Date| Some((date, date.tomorrow().ok()?));
        let lower = value.to_ascii_lowercase();
        match lower.as_str() {
            "today" => return day(self.today),
            "yesterday" => return day(self.today.yesterday().ok()?),
            "thismonth" => {
                let first = self.today.first_of_month();
                return Some((first, first.checked_add(1.month()).ok()?));
            }
            "thisyear" => {
                let first = jiff::civil::date(self.today.year(), 1, 1);
                return Some((first, first.checked_add(1.year()).ok()?));
            }
            _ => {}
        }
        if let Some(days) = lower.strip_suffix("daysago") {
            let days: i64 = days.parse().ok()?;
            return day(self.today.checked_sub(days.days()).ok()?);
        }
        let mut parts = value.split('-');
        let year: i16 = parts.next()?.parse().ok()?;
        let Some(month) = parts.next() else {
            let first = Date::new(year, 1, 1).ok()?;
            return Some((first, first.checked_add(1.year()).ok()?));
        };
        let month: i8 = month.parse().ok()?;
        let Some(day_of_month) = parts.next() else {
            let first = Date::new(year, month, 1).ok()?;
            return Some((first, first.checked_add(1.month()).ok()?));
        };
        if parts.next().is_some() {
            return None;
        }
        day(Date::new(year, month, day_of_month.parse().ok()?).ok()?)
    }
}

/// The ids of the books matching `query`, in the order of `books`. Books are tested in parallel
/// on all cores.
///
/// # Examples
///
/// ```no_run
/// use loreforge_core::library::calibre::{CalibreLibrary, OpenMode};
/// use loreforge_core::library::search::{Query, SearchContext, search};
///
/// let library = CalibreLibrary::open("C:/Books/Calibre Library", OpenMode::ReadOnly)?;
/// let books = library.books()?;
/// let query = Query::parse("author:herbert and rating:>=4")?;
/// let found = search(&books, &query, &SearchContext::now());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use]
pub fn search(books: &[Book], query: &Query, context: &SearchContext) -> Vec<BookId> {
    books
        .par_iter()
        .filter(|book| query.matches(book, context))
        .map(|book| book.id)
        .collect()
}

#[cfg(test)]
mod tests;
