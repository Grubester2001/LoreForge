//! The categories of Calibre's tag browser: every author, language, series, format, publisher,
//! rating, tag and identifier type in a library, with how many books have each.
//!
//! Each entry knows the search that lists exactly its books, so a click in the tag browser is a
//! search like any other. Counting borrows the names from the books, so 100,000 books are
//! counted on every core without copying a name per book.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash};

use foldhash::fast::RandomState;
use rayon::prelude::*;

use crate::library::model::{Book, Rating};

/// One of the tag browser's standard categories, in Calibre's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CategoryKind {
    /// Authors, sorted by their author sort.
    Authors,
    /// Languages, by English name.
    Languages,
    /// Series.
    Series,
    /// File formats, such as EPUB.
    Formats,
    /// Publishers.
    Publishers,
    /// Ratings in whole stars, best first.
    Ratings,
    /// Tags.
    Tags,
    /// Identifier types, such as isbn.
    Identifiers,
}

impl CategoryKind {
    /// Every category, in Calibre's order.
    pub const ALL: [Self; 8] = [
        Self::Authors,
        Self::Languages,
        Self::Series,
        Self::Formats,
        Self::Publishers,
        Self::Ratings,
        Self::Tags,
        Self::Identifiers,
    ];

    /// The category's heading, as Calibre names it.
    #[must_use]
    pub const fn heading(self) -> &'static str {
        match self {
            Self::Authors => "Authors",
            Self::Languages => "Languages",
            Self::Series => "Series",
            Self::Formats => "Formats",
            Self::Publishers => "Publisher",
            Self::Ratings => "Rating",
            Self::Tags => "Tags",
            Self::Identifiers => "Identifiers",
        }
    }

    /// The search field whose `"=value"` lists an entry's books.
    const fn field(self) -> &'static str {
        match self {
            Self::Authors => "authors",
            Self::Languages => "languages",
            Self::Series => "series",
            Self::Formats => "formats",
            Self::Publishers => "publisher",
            Self::Ratings => "rating",
            Self::Tags => "tags",
            Self::Identifiers => "identifiers",
        }
    }
}

/// One value of a category and how many books have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryEntry {
    /// The value as shown: an author's name, a language's English name, a number of stars...
    pub name: String,
    /// How many books have it.
    pub count: usize,
    /// The search that lists exactly those books, e.g. `authors:"=Frank Herbert"`.
    pub search: String,
}

/// A category and its entries, in the tag browser's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category {
    /// Which category.
    pub kind: CategoryKind,
    /// Its values, sorted by name (authors by author sort, ratings best first).
    pub entries: Vec<CategoryEntry>,
}

/// Every category of `books` with the values they use, counted on every core.
///
/// # Arguments
///
/// * `books` - The library's books.
///
/// # Returns
///
/// One [`Category`] per [`CategoryKind::ALL`], in that order; a category no book uses has no
/// entries.
///
/// # Examples
///
/// ```
/// use loreforge_core::library::categories::{CategoryKind, categories};
///
/// let found = categories(&[]);
/// assert_eq!(found.len(), CategoryKind::ALL.len());
/// assert!(found.iter().all(|category| category.entries.is_empty()));
/// ```
#[must_use]
pub fn categories(books: &[Book]) -> Vec<Category> {
    // `fold` gives each thread its own tallies; `reduce` then merges them, like a parallel
    // map-reduce with one `Counter` per worker in Python.
    let counts = books
        .par_iter()
        .fold(Counts::default, Counts::add)
        .reduce(Counts::default, Counts::merge);
    counts.into_categories()
}

/// Book counts by value. foldhash hashes short names several times faster than the standard
/// library's DoS-resistant default, which a count of a local library does not need.
type Tally<'books> = HashMap<&'books str, usize, RandomState>;

/// How many books have each value, per category, borrowing the values from the books.
#[derive(Debug, Default)]
struct Counts<'books> {
    /// Author name to its book count and author sort.
    authors: HashMap<&'books str, (usize, &'books str), RandomState>,
    /// Language code to book count.
    languages: Tally<'books>,
    series: Tally<'books>,
    formats: Tally<'books>,
    publishers: Tally<'books>,
    /// Book count per whole number of stars, 1 to 5 (index 0 is unused).
    ratings: [usize; 6],
    tags: Tally<'books>,
    /// Identifier type to book count.
    identifiers: Tally<'books>,
}

impl<'books> Counts<'books> {
    /// Count `book`'s values.
    fn add(mut self, book: &'books Book) -> Self {
        for author in &book.authors {
            self.authors
                .entry(&author.name)
                .or_insert((0, &author.sort))
                .0 += 1;
        }
        tally(
            &mut self.languages,
            book.languages.iter().map(String::as_str),
        );
        tally(
            &mut self.series,
            book.series.iter().map(|series| series.name.as_str()),
        );
        tally(
            &mut self.formats,
            book.files.iter().map(|file| file.format.as_str()),
        );
        tally(&mut self.publishers, book.publisher.as_deref());
        if let Some(stars) = book.rating.map(whole_stars).filter(|&stars| stars > 0) {
            self.ratings[stars] += 1;
        }
        tally(&mut self.tags, book.tags.iter().map(String::as_str));
        tally(
            &mut self.identifiers,
            book.identifiers.keys().map(String::as_str),
        );
        self
    }

    /// Add `other`'s tallies to these.
    fn merge(mut self, other: Self) -> Self {
        for (name, (count, sort)) in other.authors {
            self.authors.entry(name).or_insert((0, sort)).0 += count;
        }
        merge_into(&mut self.languages, other.languages);
        merge_into(&mut self.series, other.series);
        merge_into(&mut self.formats, other.formats);
        merge_into(&mut self.publishers, other.publishers);
        for (total, count) in self.ratings.iter_mut().zip(other.ratings) {
            *total += count;
        }
        merge_into(&mut self.tags, other.tags);
        merge_into(&mut self.identifiers, other.identifiers);
        self
    }

    /// The categories, each sorted as the tag browser shows it.
    fn into_categories(self) -> Vec<Category> {
        let mut authors: Vec<(&str, usize, &str)> = self
            .authors
            .into_iter()
            .map(|(name, (count, sort))| (name, count, sort))
            .collect();
        authors.sort_by_cached_key(|&(name, _, sort)| (sort.to_lowercase(), name));
        let authors = authors
            .into_iter()
            .map(|(name, count, _)| entry(CategoryKind::Authors, name, name, count))
            .collect();

        let languages = sorted_entries(
            CategoryKind::Languages,
            self.languages
                .into_iter()
                .map(|(code, count)| (language_name(code), count)),
        );
        let ratings = (1..self.ratings.len())
            .rev()
            .filter(|&stars| self.ratings[stars] > 0)
            .map(|stars| {
                let name = stars.to_string();
                entry(CategoryKind::Ratings, &name, &name, self.ratings[stars])
            })
            .collect();
        let borrowed = |kind, counts: Tally<'_>| {
            sorted_entries(
                kind,
                counts
                    .into_iter()
                    .map(|(name, count)| (name.to_owned(), count)),
            )
        };

        CategoryKind::ALL
            .iter()
            .zip([
                authors,
                languages,
                borrowed(CategoryKind::Series, self.series),
                borrowed(CategoryKind::Formats, self.formats),
                borrowed(CategoryKind::Publishers, self.publishers),
                ratings,
                borrowed(CategoryKind::Tags, self.tags),
                borrowed(CategoryKind::Identifiers, self.identifiers),
            ])
            .map(|(&kind, entries)| Category { kind, entries })
            .collect()
    }
}

/// Add one to the count of each of `values`.
fn tally<'books>(counts: &mut Tally<'books>, values: impl IntoIterator<Item = &'books str>) {
    for value in values {
        *counts.entry(value).or_insert(0) += 1;
    }
}

/// Add the counts of `other` to `counts`.
fn merge_into<K: Eq + Hash, S: BuildHasher>(
    counts: &mut HashMap<K, usize, S>,
    other: HashMap<K, usize, S>,
) {
    for (key, count) in other {
        *counts.entry(key).or_insert(0) += count;
    }
}

/// Entries of `kind` from names and counts, sorted by name without regard to case.
fn sorted_entries(
    kind: CategoryKind,
    counts: impl Iterator<Item = (String, usize)>,
) -> Vec<CategoryEntry> {
    let mut entries: Vec<CategoryEntry> = counts
        .map(|(name, count)| {
            let value = match kind {
                // An identifier type's search asks for the type with any value.
                CategoryKind::Identifiers => format!("{name}:"),
                _ => name.clone(),
            };
            entry(kind, &name, &value, count)
        })
        .collect();
    entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
    entries
}

/// An entry named `name` whose books are found by `kind`'s field equal to `value`.
fn entry(kind: CategoryKind, name: &str, value: &str, count: usize) -> CategoryEntry {
    CategoryEntry {
        name: name.to_owned(),
        count,
        search: format!("{}:\"={}\"", kind.field(), quote(value)),
    }
}

/// `value` with `\` and `"` escaped for a quoted search value.
fn quote(value: &str) -> std::borrow::Cow<'_, str> {
    if value.contains(['\\', '"']) {
        value.replace('\\', "\\\\").replace('"', "\\\"").into()
    } else {
        value.into()
    }
}

/// A rating in whole stars, as the search compares them (a half star is dropped).
fn whole_stars(rating: Rating) -> usize {
    usize::from(rating.half_stars() / 2)
}

/// A language's English name, or its code if the code is unknown.
fn language_name(code: &str) -> String {
    isolang::Language::from_639_3(code)
        .map_or_else(|| code.to_owned(), |language| language.to_name().to_owned())
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use super::*;
    use crate::library::ids::{AuthorId, BookId, SeriesId};
    use crate::library::model::{Author, BookFile, SeriesEntry};
    use crate::library::search::{Query, SearchContext, search};

    fn book(id: i64, title: &str, authors: &[(&str, &str)]) -> Book {
        Book {
            id: BookId::new(id),
            uuid: None,
            title: title.to_owned(),
            title_sort: title.to_owned(),
            authors: authors
                .iter()
                .zip(1..)
                .map(|(&(name, sort), number)| Author {
                    id: AuthorId::new(number),
                    name: name.to_owned(),
                    sort: sort.to_owned(),
                })
                .collect(),
            author_sort: String::new(),
            series: None,
            tags: Vec::new(),
            publisher: None,
            rating: None,
            languages: Vec::new(),
            identifiers: IndexMap::new(),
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

    fn library() -> Vec<Book> {
        let mut dune = book(1, "Dune", &[("Frank Herbert", "Herbert, Frank")]);
        dune.tags = vec!["Science Fiction".to_owned(), "classic".to_owned()];
        dune.series = Some(SeriesEntry {
            id: SeriesId::new(1),
            name: "Dune".to_owned(),
            index: 1.0,
        });
        dune.rating = Rating::from_half_stars(9);
        dune.languages = vec!["eng".to_owned()];
        dune.identifiers
            .insert("isbn".to_owned(), "9780441013593".to_owned());
        dune.files = vec![BookFile {
            format: "EPUB".to_owned(),
            size_bytes: 1,
            file_stem: String::new(),
        }];
        dune.publisher = Some("Ace".to_owned());
        let mut emma = book(2, "Emma", &[("Jane Austen", "Austen, Jane")]);
        emma.tags = vec!["Classic \"Romance\"".to_owned(), "classic".to_owned()];
        emma.rating = Rating::from_half_stars(8);
        emma.languages = vec!["eng".to_owned()];
        let mut messiah = book(
            3,
            "Dune Messiah",
            &[
                ("Frank Herbert", "Herbert, Frank"),
                ("Brian Herbert", "Herbert, Brian"),
            ],
        );
        messiah.tags = vec!["Science Fiction".to_owned()];
        messiah.languages = vec!["fra".to_owned()];
        vec![dune, emma, messiah]
    }

    fn names(category: &Category) -> Vec<(&str, usize)> {
        category
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.count))
            .collect()
    }

    #[test]
    fn every_value_is_counted_once_per_book_and_sorted() {
        let found = categories(&library());

        let kinds: Vec<CategoryKind> = found.iter().map(|category| category.kind).collect();
        assert_eq!(kinds, CategoryKind::ALL);
        assert_eq!(
            names(&found[0]),
            [
                ("Jane Austen", 1),
                ("Brian Herbert", 1),
                ("Frank Herbert", 2)
            ],
            "authors by author sort"
        );
        assert_eq!(names(&found[1]), [("English", 2), ("French", 1)]);
        assert_eq!(names(&found[2]), [("Dune", 1)]);
        assert_eq!(names(&found[3]), [("EPUB", 1)]);
        assert_eq!(names(&found[4]), [("Ace", 1)]);
        assert_eq!(names(&found[5]), [("4", 2)], "4.5 counts as 4 stars");
        assert_eq!(
            names(&found[6]),
            [
                ("classic", 2),
                ("Classic \"Romance\"", 1),
                ("Science Fiction", 2)
            ]
        );
        assert_eq!(names(&found[7]), [("isbn", 1)]);
    }

    #[test]
    fn each_entrys_search_finds_exactly_its_books() {
        let books = library();
        let context = SearchContext::now();

        for category in categories(&books) {
            for entry in &category.entries {
                let query = Query::parse(&entry.search)
                    .unwrap_or_else(|error| panic!("{}: {error}", entry.search));
                assert_eq!(
                    search(&books, &query, &context).len(),
                    entry.count,
                    "{}",
                    entry.search
                );
            }
        }
    }

    #[test]
    fn searches_quote_their_values() {
        let found = categories(&library());

        let tags: Vec<&str> = found[6]
            .entries
            .iter()
            .map(|entry| entry.search.as_str())
            .collect();
        assert_eq!(tags[1], r#"tags:"=Classic \"Romance\"""#);
        assert_eq!(found[7].entries[0].search, r#"identifiers:"=isbn:""#);
        assert_eq!(found[5].entries[0].search, r#"rating:"=4""#);
    }
}
