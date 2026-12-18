//! What to look for, and the search words Calibre takes from a title and an author.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

/// Calibre's placeholder for a missing title or author, which is never searched for.
const UNKNOWN: &str = "Unknown";

/// A book to look up: any of its title, authors and identifiers.
///
/// # Examples
///
/// ```
/// use loreforge_sources::Query;
///
/// let query = Query::new()
///     .title("Dune")
///     .authors(["Frank Herbert"])
///     .identifier("isbn", "978-0-441-01359-3");
/// assert_eq!(query.isbn().as_deref(), Some("9780441013593"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    title: Option<String>,
    authors: Vec<String>,
    identifiers: BTreeMap<String, String>,
}

impl Query {
    /// An empty query.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Look for `title` (blank titles are ignored).
    #[must_use]
    pub fn title(mut self, title: &str) -> Self {
        let title = title.trim();
        self.title = (!title.is_empty()).then(|| title.to_owned());
        self
    }

    /// Look for books by `authors`, first author first (blank names are ignored).
    #[must_use]
    pub fn authors<Name: AsRef<str>>(mut self, authors: impl IntoIterator<Item = Name>) -> Self {
        self.authors = authors
            .into_iter()
            .map(|author| author.as_ref().trim().to_owned())
            .filter(|author| !author.is_empty())
            .collect();
        self
    }

    /// Look for the book with identifier `value` of `scheme` (lower-cased, e.g. `isbn`,
    /// `google`, `openlibrary`).
    #[must_use]
    pub fn identifier(mut self, scheme: &str, value: &str) -> Self {
        let value = value.trim();
        if !value.is_empty() {
            self.identifiers
                .insert(scheme.trim().to_lowercase(), value.to_owned());
        }
        self
    }

    /// The title asked for.
    #[must_use]
    pub fn title_text(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The authors asked for.
    #[must_use]
    pub fn author_names(&self) -> &[String] {
        &self.authors
    }

    /// The identifiers asked for, by scheme.
    #[must_use]
    pub const fn identifiers(&self) -> &BTreeMap<String, String> {
        &self.identifiers
    }

    /// The ISBN asked for, if it is valid, as digits only.
    #[must_use]
    pub fn isbn(&self) -> Option<String> {
        self.identifiers
            .get("isbn")
            .and_then(|isbn| loreforge_formats::values::check_isbn(isbn))
    }

    /// Whether there is anything to search for.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.authors.is_empty() && self.identifiers.is_empty()
    }
}

/// Build a regular expression known to be valid, once, on first use.
macro_rules! pattern {
    ($source:expr) => {
        LazyLock::new(|| Regex::new($source).expect("valid regular expression"))
    };
}

/// Edition notes in brackets: a year, "omnibus", "paperback" and similar.
static EDITION_NOTE: LazyLock<Regex> = pattern!(
    r"(?i)[({\[](\d{4}|omnibus|anthology|hardcover|audiobook|audio\scd|paperback|turtleback|mass\s*market|edition|ed\.)[\])}]"
);
/// Any bracketed text mentioning an edition.
static EDITION_TEXT: LazyLock<Regex> = pattern!(r"(?i)[({\[].*?(edition|ed.).*?[\]})]");
/// A thousands separator between digits.
static DIGIT_COMMA: LazyLock<Regex> = pattern!(r"(\d+),(\d+)");
/// A hyphen after white space, as in "Title - Subtitle".
static SPACED_HYPHEN: LazyLock<Regex> = pattern!(r"\s-");
/// Characters dropped from author words (the apostrophe stays, for names such as O'Brien).
static AUTHOR_REMOVED: LazyLock<Regex> = pattern!(r#"[!@#$%^&*()（）「」{}`~"\s\[\]/]"#);
/// Characters that separate author words.
static AUTHOR_SEPARATORS: LazyLock<Regex> = pattern!(r"[-+.:;,，。；：]");
/// A leading article or joining word.
static LEADING_ARTICLE: LazyLock<Regex> = pattern!(r"^(the|a|an|of|and)\s+");
/// A bracketed note at the end of a title.
static TRAILING_BRACKETS: LazyLock<Regex> = pattern!(r"\(.*\)$");

/// The search words of a title, as Calibre's sources take them: edition notes removed,
/// thousands separators joined, a hyphen after white space dropped, quotes trimmed from each
/// word and, with `strip_joiners`, the words "a", "and", "the" and "&" left out. Other
/// punctuation stays in the words, as in Calibre ("Lord:", "U.S.").
#[must_use]
pub fn title_tokens(title: &str, strip_joiners: bool) -> Vec<String> {
    let title = EDITION_NOTE.replace_all(title, "");
    let title = EDITION_TEXT.replace_all(&title, "");
    let title = DIGIT_COMMA.replace_all(&title, "$1$2");
    let title = SPACED_HYPHEN.replace_all(&title, " ");
    title
        .split_whitespace()
        .map(|token| token.trim_matches(['"', '\'']))
        .filter(|token| {
            !token.is_empty()
                && (!strip_joiners
                    || !["a", "and", "the", "&"].contains(&token.to_lowercase().as_str()))
        })
        .map(str::to_owned)
        .collect()
}

/// The search words of the first author, as Calibre's sources take them: "Last, First" turned
/// around, separators and symbols removed, and only words longer than two characters kept
/// (dropping initials), except "von", "van" and "Unknown".
#[must_use]
pub fn author_tokens(authors: &[String]) -> Vec<String> {
    let Some(author) = authors.first() else {
        return Vec::new();
    };
    let author = if author.contains(',') {
        // "Herbert, Frank" -> "Frank Herbert": everything after the first comma comes first.
        let mut parts: Vec<&str> = author.split(',').collect();
        parts.rotate_left(1);
        parts.join(" ")
    } else {
        author.clone()
    };
    let author = AUTHOR_SEPARATORS.replace_all(&author, " ");
    author
        .split_whitespace()
        .map(|token| AUTHOR_REMOVED.replace_all(token, "").trim().to_owned())
        .filter(|token| {
            let lower = token.to_lowercase();
            token.chars().count() > 2
                && !["von", "van", &UNKNOWN.to_lowercase()].contains(&lower.as_str())
        })
        .collect()
}

/// A title reduced for an "is this the same title" test, as Calibre compares them: lower case,
/// a leading article and a trailing bracketed note removed, whitespace collapsed. A blank title
/// counts as "Unknown".
#[must_use]
pub fn cleanup_title(title: &str) -> String {
    let title = if title.is_empty() { UNKNOWN } else { title };
    let title = title.trim().to_lowercase();
    let title = LEADING_ARTICLE.replace(&title, " ");
    let title = TRAILING_BRACKETS.replace(&title, "");
    title.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    }

    #[test]
    fn title_tokens_drop_notes_punctuation_and_joiners() {
        assert_eq!(
            title_tokens("The Lord of the Rings: The Fellowship (Paperback)", true),
            ["Lord", "of", "Rings:", "Fellowship"]
        );
        assert_eq!(
            title_tokens("Dune (40th Anniversary Edition)", true),
            ["Dune"]
        );
        assert_eq!(
            title_tokens("1,001 Nights & Days", true),
            ["1001", "Nights", "Days"]
        );
        assert_eq!(
            title_tokens("'Salem's Lot - A Novel", false),
            ["Salem's", "Lot", "A", "Novel"]
        );
    }

    #[test]
    fn author_tokens_use_the_first_author_without_initials() {
        assert_eq!(
            author_tokens(&names(&["J. R. R. Tolkien", "Christopher Tolkien"])),
            ["Tolkien"]
        );
        assert_eq!(
            author_tokens(&names(&["Herbert, Frank"])),
            ["Frank", "Herbert"]
        );
        assert_eq!(
            author_tokens(&names(&["Ludwig van Beethoven"])),
            ["Ludwig", "Beethoven"]
        );
        assert_eq!(
            author_tokens(&names(&["Flann O'Brien"])),
            ["Flann", "O'Brien"]
        );
        assert_eq!(author_tokens(&names(&["Unknown"])), Vec::<String>::new());
        assert_eq!(author_tokens(&[]), Vec::<String>::new());
    }

    #[test]
    fn cleanup_title_ignores_case_articles_and_trailing_notes() {
        assert_eq!(cleanup_title("The Hobbit (Illustrated)"), "hobbit");
        assert_eq!(
            cleanup_title("  A   Tale of Two Cities "),
            "tale of two cities"
        );
        assert_eq!(cleanup_title(""), "unknown");
    }

    #[test]
    fn queries_trim_and_validate() {
        let query = Query::new()
            .title("  ")
            .authors([" Frank Herbert ", ""])
            .identifier("ISBN", "0-441-01359-7");

        assert_eq!(query.title_text(), None);
        assert_eq!(query.author_names(), ["Frank Herbert"]);
        assert_eq!(query.isbn().as_deref(), Some("0441013597"));
        assert!(!query.is_empty());
        assert!(Query::new().is_empty());
    }
}
