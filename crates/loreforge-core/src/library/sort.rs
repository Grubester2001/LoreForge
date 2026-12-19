//! Sort keys that match Calibre's defaults.
//!
//! Calibre stores a "sort" form next to each title and author name, and its database triggers
//! fill title sorts in automatically. LoreForge must produce the same strings, or a library edited
//! here would sort differently in Calibre. These rules were written from Calibre's documented
//! tweak defaults and checked against its output (see the tests); no Calibre code was used.

use std::borrow::Cow;

/// Leading words moved to the end of a title sort ("The Hobbit" sorts as "Hobbit, The").
const TITLE_ARTICLES: [&str; 3] = ["the", "a", "an"];

/// Quotation marks removed from the ends of a title before sorting.
const QUOTE_CHARS: [char; 12] = [
    '"', '\'', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}', '\u{ab}', '\u{bb}', '\u{201e}',
    '\u{201a}', '\u{2039}', '\u{203a}',
];

/// Honorifics dropped from the start of an author name.
const NAME_PREFIXES: [&str; 5] = ["mr", "mrs", "ms", "dr", "prof"];

/// Generational and academic suffixes kept after the given names ("King, Martin Luther Jr.").
const NAME_SUFFIXES: [&str; 13] = [
    "jr", "sr", "inc", "ph.d", "phd", "md", "m.d", "i", "ii", "iii", "iv", "junior", "senior",
];

/// Words that mark an organisation; such names are used as their own sort form.
const CORPORATE_WORDS: [&str; 17] = [
    "agency",
    "corporation",
    "company",
    "co.",
    "council",
    "committee",
    "inc.",
    "institute",
    "national",
    "society",
    "club",
    "team",
    "software",
    "games",
    "entertainment",
    "media",
    "studios",
];

/// Separator between authors in a book's combined author sort.
pub const AUTHOR_SORT_SEPARATOR: &str = " & ";

/// Compute the sort form of a book or series title, as Calibre does by default.
///
/// Surrounding whitespace and one pair of surrounding quotation marks are removed, and a leading
/// English article ("The", "A", "An") is moved to the end.
///
/// # Arguments
///
/// * `title` - The display title.
///
/// # Returns
///
/// The sort title. It borrows from `title` when no article had to be moved.
///
/// # Examples
///
/// ```
/// use loreforge_core::library::sort::title_sort;
///
/// assert_eq!(title_sort("The Hobbit"), "Hobbit, The");
/// assert_eq!(title_sort("Dune"), "Dune");
/// ```
#[must_use]
pub fn title_sort(title: &str) -> Cow<'_, str> {
    let title = strip_quote_pair(title.trim());
    match split_leading_article(title) {
        Some((article, rest)) => Cow::Owned(format!("{}, {article}", strip_quote_pair(rest))),
        None => Cow::Borrowed(title),
    }
}

/// Remove one leading quotation mark and, if present, one trailing quotation mark.
fn strip_quote_pair(text: &str) -> &str {
    text.strip_prefix(QUOTE_CHARS).map_or(text, |inner| {
        inner.strip_suffix(QUOTE_CHARS).unwrap_or(inner)
    })
}

/// Split `"The Hobbit"` into `("The", "Hobbit")`; `None` when the first word is not an article.
fn split_leading_article(title: &str) -> Option<(&str, &str)> {
    let word_end = title.find(char::is_whitespace)?;
    let (word, rest) = title.split_at(word_end);
    TITLE_ARTICLES
        .iter()
        .any(|article| word.eq_ignore_ascii_case(article))
        .then(|| (word, rest.trim_start()))
}

/// Compute the sort form of one author name, as Calibre does by default.
///
/// The surname moves to the front ("Frank Herbert" becomes "Herbert, Frank"). Honorifics such as
/// "Dr." are dropped, suffixes such as "Jr." stay at the end, bracketed parts such as a nickname
/// in parentheses are skipped, and names that already contain a comma, look like an
/// organisation, or have fewer than two words outside brackets are kept as they are.
///
/// # Arguments
///
/// * `name` - The author's display name.
///
/// # Returns
///
/// The author sort. It borrows from `name` when no rearranging was needed.
///
/// # Examples
///
/// ```
/// use loreforge_core::library::sort::author_sort;
///
/// assert_eq!(author_sort("Martin Luther King Jr."), "King, Martin Luther Jr.");
/// assert_eq!(author_sort("Herbert, Frank"), "Herbert, Frank");
/// ```
#[must_use]
pub fn author_sort(name: &str) -> Cow<'_, str> {
    let name = name.trim();
    if name.contains(',') {
        return Cow::Borrowed(name);
    }

    let unbracketed = remove_bracketed(name);
    let tokens: Vec<&str> = unbracketed.split_whitespace().collect();
    if tokens.len() < 2
        || tokens
            .iter()
            .any(|token| matches_any(token, &CORPORATE_WORDS))
    {
        return Cow::Borrowed(name);
    }

    // Slice patterns: `[first, rest @ ..]` binds the first element and the remaining slice.
    let mut given = tokens.as_slice();
    while let [first, rest @ ..] = given
        && !rest.is_empty()
        && is_listed(first, &NAME_PREFIXES)
    {
        given = rest;
    }
    let mut suffix_start = given.len();
    while suffix_start > 1 && is_listed(given[suffix_start - 1], &NAME_SUFFIXES) {
        suffix_start -= 1;
    }
    let (given, suffixes) = given.split_at(suffix_start);

    match given {
        [] => Cow::Borrowed(""),
        [single] if suffixes.is_empty() => Cow::Owned((*single).to_owned()),
        [single] => Cow::Owned(format!("{single} {}", suffixes.join(" "))),
        [first_names @ .., surname] => {
            let mut sorted = format!("{surname}, {}", first_names.join(" "));
            for suffix in suffixes {
                sorted.push(' ');
                sorted.push_str(suffix);
            }
            Cow::Owned(sorted)
        }
    }
}

/// `name` without its bracketed parts, as Calibre removes them: text inside `()`, `[]` or `{}`
/// (nested to any depth, each kind counted separately) is dropped along with the brackets, and
/// so is a closing bracket that closes nothing. An unclosed bracket drops the rest of the name.
fn remove_bracketed(name: &str) -> Cow<'_, str> {
    const OPENING: [char; 3] = ['(', '[', '{'];
    const CLOSING: [char; 3] = [')', ']', '}'];
    if !name.contains(OPENING) && !name.contains(CLOSING) {
        return Cow::Borrowed(name);
    }
    // How many of each kind of bracket are open.
    let mut depths = [0_usize; 3];
    let mut kept = String::with_capacity(name.len());
    for character in name.chars() {
        if let Some(kind) = OPENING.iter().position(|&open| open == character) {
            depths[kind] += 1;
        } else if let Some(kind) = CLOSING.iter().position(|&close| close == character) {
            depths[kind] = depths[kind].saturating_sub(1);
        } else if depths.iter().all(|&depth| depth == 0) {
            kept.push(character);
        }
    }
    Cow::Owned(kept)
}

/// Case-insensitive match of `token` against `words`, exactly as written.
fn matches_any(token: &str, words: &[&str]) -> bool {
    words.iter().any(|word| token.eq_ignore_ascii_case(word))
}

/// Case-insensitive match of `token`, ignoring one trailing period, against `words`.
fn is_listed(token: &str, words: &[&str]) -> bool {
    matches_any(token.strip_suffix('.').unwrap_or(token), words)
}

/// Combine per-author sort keys into a book's author sort, in author order.
///
/// # Arguments
///
/// * `sorts` - Each author's sort key, in the order the authors are listed on the book.
///
/// # Returns
///
/// The keys joined with [`AUTHOR_SORT_SEPARATOR`], e.g. `"Tolkien, J. R. R. & Tolkien, Christopher"`.
pub fn join_author_sorts<'a>(sorts: impl IntoIterator<Item = &'a str>) -> String {
    let mut joined = String::new();
    for (position, sort) in sorts.into_iter().enumerate() {
        if position > 0 {
            joined.push_str(AUTHOR_SORT_SEPARATOR);
        }
        joined.push_str(sort);
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values were produced by Calibre 9.20's own sort functions.
    #[test]
    fn title_sort_matches_calibre() {
        let cases = [
            ("The Hobbit", "Hobbit, The"),
            ("A Game of Thrones", "Game of Thrones, A"),
            ("An Unexpected Journey", "Unexpected Journey, An"),
            ("Theory of Everything", "Theory of Everything"),
            ("the lower case", "lower case, the"),
            ("The", "The"),
            ("Dune", "Dune"),
            ("  The Spaced Out", "Spaced Out, The"),
            ("\"The Quoted\"", "Quoted, The"),
            ("The  Double Space", "Double Space, The"),
            ("'Twas the Night", "Twas the Night"),
            ("THE SHOUT", "SHOUT, THE"),
            ("The. Dotted", "The. Dotted"),
            ("\u{dc}ber Alles", "\u{dc}ber Alles"),
            ("", ""),
            ("The Hobbit!", "Hobbit!, The"),
            ("(The) Paren", "(The) Paren"),
            ("The Double  Inner", "Double  Inner, The"),
            ("The Hobbit\"", "Hobbit\", The"),
            ("The\tTab", "Tab, The"),
            ("\u{ab}The Guillemets\u{bb}", "Guillemets, The"),
            ("\u{201c}The Curly\u{201d}", "Curly, The"),
            ("The-Hyphen", "The-Hyphen"),
            ("a b", "b, a"),
            ("The 'Quote' Inside", "Quote' Inside, The"),
            ("\"\"The Double Double\"\"", "\"The Double Double\""),
        ];
        for (title, expected) in cases {
            assert_eq!(title_sort(title), expected, "title {title:?}");
        }
    }

    /// Expected values were produced by Calibre 9.20's own sort functions.
    #[test]
    fn author_sort_matches_calibre() {
        let cases = [
            ("Frank Herbert", "Herbert, Frank"),
            ("J. R. R. Tolkien", "Tolkien, J. R. R."),
            ("Herbert, Frank", "Herbert, Frank"),
            ("Plato", "Plato"),
            ("Martin Luther King Jr.", "King, Martin Luther Jr."),
            ("Dr. Seuss", "Seuss"),
            ("Dr. John Smith", "Smith, John"),
            ("Ursula K. Le Guin", "Guin, Ursula K. Le"),
            ("John Smith III", "Smith, John III"),
            ("Electronic Arts Games", "Electronic Arts Games"),
            ("", ""),
            ("  Neil   Gaiman  ", "Gaiman, Neil"),
            ("Prof. Ada Lovelace PhD", "Lovelace, Ada PhD"),
            ("Jules Verne, Jr.", "Jules Verne, Jr."),
            ("Mr. T", "T"),
            (
                "Gabriel Garc\u{ed}a M\u{e1}rquez",
                "M\u{e1}rquez, Gabriel Garc\u{ed}a",
            ),
            ("Smith Inc.", "Smith Inc."),
            ("national geographic society", "national geographic society"),
            ("John Smith M.D.", "Smith, John M.D."),
            ("John Smith Jr. III", "Smith, John Jr. III"),
            ("Smith Inc", "Smith Inc"),
            ("John ii", "John ii"),
            ("Ms Jane Doe", "Doe, Jane"),
            ("Dr.", "Dr."),
            ("Dr. Who Jr.", "Who Jr."),
            ("Jr. Smith", "Smith, Jr."),
            ("John (Jack) Smith", "Smith, John"),
            ("john smith", "smith, john"),
            ("Dr Dr John Smith", "Smith, John"),
            ("John\tSmith", "Smith, John"),
            ("Junior Senior", "Junior Senior"),
            ("Ann [x] [y] Bee", "Bee, Ann"),
            ("Ann a(b)c Dee", "Dee, Ann ac"),
            ("Ann {x} Bee Jr.", "Bee, Ann Jr."),
            ("Ann (a) b) Bee", "Bee, Ann b"),
            ("Ann [a (b] c) Bee", "Bee, Ann"),
            ("Ann ) Bee", "Bee, Ann"),
            ("Ann ((x) Bee", "Ann ((x) Bee"),
            ("Ann (x] Bee", "Ann (x] Bee"),
            ("Ann (x)", "Ann (x)"),
            ("[x]", "[x]"),
            ("P ; Q", "Q, P ;"),
        ];
        for (name, expected) in cases {
            assert_eq!(author_sort(name), expected, "author {name:?}");
        }
    }

    #[test]
    fn unchanged_values_are_borrowed() {
        assert!(matches!(title_sort("Dune"), Cow::Borrowed(_)));
        assert!(matches!(author_sort("Plato"), Cow::Borrowed(_)));
    }

    #[test]
    fn author_sorts_join_with_ampersand() {
        let joined = join_author_sorts(["Tolkien, J. R. R.", "Tolkien, Christopher"]);

        assert_eq!(joined, "Tolkien, J. R. R. & Tolkien, Christopher");
    }
}
