//! The book list as a library window shows it: the books matching a search, sorted by one of
//! Calibre's standard columns.
//!
//! A [`Listing`] holds positions into a slice of books rather than the books themselves, so
//! sorting and filtering 100,000 books moves only numbers. Sort keys are computed once per book
//! and the sort runs on every core.

use std::cmp::Reverse;

use jiff::Timestamp;
use rayon::prelude::*;

use crate::library::model::Book;
use crate::library::search::{Query, SearchContext};

/// The standard columns of Calibre's book list, in its default order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Column {
    /// The title, sorted by its title sort.
    Title,
    /// The authors, sorted by the author sort.
    Authors,
    /// When the book was added.
    Added,
    /// The size of the largest file.
    Size,
    /// The star rating.
    Rating,
    /// The tags, sorted by their text.
    Tags,
    /// The series, sorted by name and then position.
    Series,
    /// The publisher.
    Publisher,
    /// The publication date.
    Published,
}

impl Column {
    /// Every column, in Calibre's default order.
    pub const ALL: [Self; 9] = [
        Self::Title,
        Self::Authors,
        Self::Added,
        Self::Size,
        Self::Rating,
        Self::Tags,
        Self::Series,
        Self::Publisher,
        Self::Published,
    ];

    /// The column's heading, as Calibre names it.
    #[must_use]
    pub const fn heading(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Authors => "Author(s)",
            Self::Added => "Date",
            Self::Size => "Size (MB)",
            Self::Rating => "Rating",
            Self::Tags => "Tags",
            Self::Series => "Series",
            Self::Publisher => "Publisher",
            Self::Published => "Published",
        }
    }

    /// The direction a first click sorts in: newest, largest and best first for dates, sizes
    /// and ratings, as Calibre does; A to Z for text.
    #[must_use]
    pub const fn first_direction(self) -> Direction {
        match self {
            Self::Added | Self::Size | Self::Rating | Self::Published => Direction::Descending,
            Self::Title | Self::Authors | Self::Tags | Self::Series | Self::Publisher => {
                Direction::Ascending
            }
        }
    }
}

/// Which way a column is sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Smallest, earliest or A first.
    Ascending,
    /// Largest, latest or Z first.
    Descending,
}

impl Direction {
    /// The other direction.
    #[must_use]
    pub const fn reversed(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

/// What one book sorts by in one column. Each column uses one variant, so values of different
/// variants are never compared with each other.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SortKey {
    /// Text compared without regard to case.
    Text(String),
    /// A date; books without one come first.
    Time(Option<Timestamp>),
    /// A whole number.
    Number(u64),
    /// A series name without regard to case and the position in millionths; books outside a
    /// series come first.
    Series(Option<(String, i64)>),
}

impl SortKey {
    /// The key `book` sorts by in `column`.
    fn of(book: &Book, column: Column) -> Self {
        match column {
            Column::Title => Self::Text(book.title_sort.to_lowercase()),
            Column::Authors => Self::Text(book.author_sort.to_lowercase()),
            Column::Added => Self::Time(book.added),
            Column::Size => Self::Number(largest_file(book)),
            Column::Rating => Self::Number(
                book.rating
                    .map_or(0, |rating| u64::from(rating.half_stars())),
            ),
            Column::Tags => Self::Text(book.tags.join(", ").to_lowercase()),
            Column::Series => Self::Series(book.series.as_ref().map(|series| {
                // Positions such as 1.5 keep their order as whole millionths; the conversion
                // saturates for absurd values instead of failing.
                #[allow(clippy::cast_possible_truncation)]
                let position = (series.index * 1_000_000.0).round() as i64;
                (series.name.to_lowercase(), position)
            })),
            Column::Publisher => Self::Text(book.publisher.as_deref().unwrap_or("").to_lowercase()),
            Column::Published => Self::Time(book.published),
        }
    }
}

/// The size in bytes of `book`'s largest file, the size Calibre's list shows.
#[must_use]
pub fn largest_file(book: &Book) -> u64 {
    book.files
        .iter()
        .map(|file| file.size_bytes)
        .max()
        .unwrap_or(0)
}

/// The books of a library that a window lists, in the order it lists them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    /// Positions in the books slice, in display order.
    rows: Vec<usize>,
    /// The column and direction last sorted by, if any.
    sort: Option<(Column, Direction)>,
}

impl Listing {
    /// Every one of `books`, in the library's order.
    ///
    /// # Arguments
    ///
    /// * `books` - The library's books; later calls must pass the same slice.
    #[must_use]
    pub fn new(books: &[Book]) -> Self {
        Self {
            rows: (0..books.len()).collect(),
            sort: None,
        }
    }

    /// The positions in the books slice of the listed books, in display order.
    #[must_use]
    pub fn rows(&self) -> &[usize] {
        &self.rows
    }

    /// The column and direction the listing is sorted by, if any.
    #[must_use]
    pub const fn sort(&self) -> Option<(Column, Direction)> {
        self.sort
    }

    /// Sort the listed books by `column` in `direction`. Books that sort the same keep their
    /// order, so sorting by one column and then another sorts by both, as in Calibre.
    ///
    /// # Arguments
    ///
    /// * `books` - The slice the listing was made from.
    /// * `column` - What to sort by.
    /// * `direction` - Which way.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_core::library::listing::{Column, Direction, Listing};
    ///
    /// let books = Vec::new();
    /// let mut listing = Listing::new(&books);
    /// listing.sort_by(&books, Column::Title, Direction::Ascending);
    /// assert_eq!(listing.sort(), Some((Column::Title, Direction::Ascending)));
    /// ```
    pub fn sort_by(&mut self, books: &[Book], column: Column, direction: Direction) {
        // The current position joins each key, so equal keys keep their order: the result is
        // a stable sort even though the parallel sort itself is not.
        let keyed =
            |(position, &row): (usize, &usize)| (SortKey::of(&books[row], column), position);
        match direction {
            Direction::Ascending => {
                let mut keys: Vec<_> = self.rows.par_iter().enumerate().map(keyed).collect();
                keys.par_sort_unstable();
                self.reorder(keys.into_iter().map(|(_, position)| position));
            }
            Direction::Descending => {
                // `Reverse` flips the key's order but not the position's, so ties still keep
                // their order.
                let mut keys: Vec<_> = self
                    .rows
                    .par_iter()
                    .enumerate()
                    .map(|entry| {
                        let (key, position) = keyed(entry);
                        (Reverse(key), position)
                    })
                    .collect();
                keys.par_sort_unstable();
                self.reorder(keys.into_iter().map(|(_, position)| position));
            }
        }
        self.sort = Some((column, direction));
    }

    /// Sort by `column` as a click on its heading does: the other way if it is already sorted
    /// by it, else in its [`Column::first_direction`].
    ///
    /// # Arguments
    ///
    /// * `books` - The slice the listing was made from.
    /// * `column` - The heading clicked.
    pub fn toggle_sort(&mut self, books: &[Book], column: Column) {
        let direction = match self.sort {
            Some((sorted, direction)) if sorted == column => direction.reversed(),
            _ => column.first_direction(),
        };
        self.sort_by(books, column, direction);
    }

    /// List only the books matching `query` (all of them for `None`), in the current sort.
    ///
    /// # Arguments
    ///
    /// * `books` - The slice the listing was made from.
    /// * `query` - The search, or `None` to list every book.
    /// * `context` - The current time and time zone, for date searches.
    pub fn filter(&mut self, books: &[Book], query: Option<&Query>, context: &SearchContext) {
        self.rows = match query {
            None => (0..books.len()).collect(),
            Some(query) => (0..books.len())
                .into_par_iter()
                .filter(|&row| query.matches(&books[row], context))
                .collect(),
        };
        if let Some((column, direction)) = self.sort {
            self.sort_by(books, column, direction);
        }
    }

    /// Put the rows in the order of `positions`, each an index into the current rows.
    fn reorder(&mut self, positions: impl Iterator<Item = usize>) {
        self.rows = positions.map(|position| self.rows[position]).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::ids::{BookId, SeriesId};
    use crate::library::model::{BookFile, Rating, SeriesEntry};

    /// A book with `title` (its own title sort), `author_sort` and the given details.
    fn book(id: i64, title: &str, author_sort: &str) -> Book {
        Book {
            id: BookId::new(id),
            uuid: None,
            title: title.to_owned(),
            title_sort: title.to_owned(),
            authors: Vec::new(),
            author_sort: author_sort.to_owned(),
            series: None,
            tags: Vec::new(),
            publisher: None,
            rating: None,
            languages: Vec::new(),
            identifiers: indexmap::IndexMap::new(),
            comments: None,
            files: Vec::new(),
            path: String::new(),
            has_cover: false,
            added: None,
            published: None,
            last_modified: None,
            custom: std::collections::BTreeMap::new(),
        }
    }

    fn titles(books: &[Book], listing: &Listing) -> Vec<String> {
        listing
            .rows()
            .iter()
            .map(|&row| books[row].title.clone())
            .collect()
    }

    #[test]
    fn text_sorts_ignore_case_and_ties_keep_their_order() {
        let books = vec![
            book(1, "banana", "B"),
            book(2, "Apple", "B"),
            book(3, "cherry", "A"),
        ];
        let mut listing = Listing::new(&books);

        listing.sort_by(&books, Column::Title, Direction::Ascending);
        assert_eq!(titles(&books, &listing), ["Apple", "banana", "cherry"]);

        // Sorting by author afterwards keeps the title order among books by "B".
        listing.sort_by(&books, Column::Authors, Direction::Ascending);
        assert_eq!(titles(&books, &listing), ["cherry", "Apple", "banana"]);

        listing.sort_by(&books, Column::Authors, Direction::Descending);
        assert_eq!(titles(&books, &listing), ["Apple", "banana", "cherry"]);
    }

    #[test]
    fn numbers_dates_and_series_sort_by_value() {
        let mut first = book(1, "first", "");
        first.files = vec![BookFile {
            format: "EPUB".to_owned(),
            size_bytes: 10,
            file_stem: String::new(),
        }];
        first.rating = Rating::from_half_stars(8);
        first.series = Some(SeriesEntry {
            id: SeriesId::new(1),
            name: "Dune".to_owned(),
            index: 10.0,
        });
        let mut second = book(2, "second", "");
        second.files = vec![BookFile {
            format: "PDF".to_owned(),
            size_bytes: 500,
            file_stem: String::new(),
        }];
        second.series = Some(SeriesEntry {
            id: SeriesId::new(1),
            name: "dune".to_owned(),
            index: 2.5,
        });
        let books = vec![first, second];
        let mut listing = Listing::new(&books);

        listing.toggle_sort(&books, Column::Size);
        assert_eq!(
            titles(&books, &listing),
            ["second", "first"],
            "largest first"
        );
        listing.toggle_sort(&books, Column::Rating);
        assert_eq!(titles(&books, &listing), ["first", "second"], "best first");
        listing.toggle_sort(&books, Column::Series);
        assert_eq!(
            titles(&books, &listing),
            ["second", "first"],
            "2.5 before 10"
        );
        listing.toggle_sort(&books, Column::Series);
        assert_eq!(
            listing.sort(),
            Some((Column::Series, Direction::Descending))
        );
        assert_eq!(titles(&books, &listing), ["first", "second"]);
    }

    #[test]
    fn filtering_keeps_the_sort() {
        let books = vec![
            book(1, "Dune", "Herbert, Frank"),
            book(2, "Emma", "Austen, Jane"),
            book(3, "Children of Dune", "Herbert, Frank"),
        ];
        let mut listing = Listing::new(&books);
        listing.sort_by(&books, Column::Title, Direction::Ascending);
        let query = Query::parse("title:dune").expect("a valid search");

        listing.filter(&books, Some(&query), &SearchContext::now());
        assert_eq!(titles(&books, &listing), ["Children of Dune", "Dune"]);

        listing.filter(&books, None, &SearchContext::now());
        assert_eq!(
            titles(&books, &listing),
            ["Children of Dune", "Dune", "Emma"]
        );
    }

    #[test]
    fn first_clicks_sort_dates_newest_first_and_text_a_to_z() {
        assert_eq!(Column::Added.first_direction(), Direction::Descending);
        assert_eq!(Column::Title.first_direction(), Direction::Ascending);
        let headings: std::collections::HashSet<_> =
            Column::ALL.iter().map(|column| column.heading()).collect();
        assert_eq!(headings.len(), Column::ALL.len());
    }
}
