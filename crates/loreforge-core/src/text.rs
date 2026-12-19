//! Text rules Calibre applies to metadata everywhere: splitting author lists, title case and
//! the other case changes its editors offer, and reading language names and codes.

use std::sync::LazyLock;

use regex::{Captures, Regex};

/// Build a regular expression known to be valid, once, on first use.
macro_rules! pattern {
    ($source:expr) => {
        LazyLock::new(|| Regex::new(&$source).expect("valid regular expression"))
    };
}

/// `and` or `with` between two names, as Calibre's `string_to_authors` reads it.
static AUTHOR_CONJUNCTION: LazyLock<Regex> = pattern!(r"(?i),?\s+(?:and|with)\s+");

/// Words a title keeps in lower case unless they start or end it.
const SMALL: &str = r"a|an|and|as|at|but|by|en|for|if|in|of|on|or|the|to|v\.?|via|vs\.?";
/// Punctuation, as a character class body.
const PUNCT: &str = r##"!"#$%&'‘’()*+,\-‒–—―./:;?@\[\\\]_`{|}~"##;

static SMALL_WORD: LazyLock<Regex> = pattern!(format!(r"(?i)^(?:{SMALL})$"));
static INLINE_PERIOD: LazyLock<Regex> = pattern!(r"(?i)[a-z][.][a-z]");
static UPPER_ELSEWHERE: LazyLock<Regex> = pattern!(format!(r"^[{PUNCT}]*?[a-zA-Z]+[A-Z]"));
static CAPITAL_FIRST: LazyLock<Regex> = pattern!(format!(r"^[{PUNCT}]*?\w"));
static SMALL_FIRST: LazyLock<Regex> = pattern!(format!(r"(?i)^([{PUNCT}]*)({SMALL})\b"));
static SMALL_LAST: LazyLock<Regex> = pattern!(format!(r"(?i)\b(?:{SMALL})[{PUNCT}]?$"));
static SMALL_AFTER_NUMBER: LazyLock<Regex> = pattern!(r"(?i)(\d+\s+)(a|an|the)\b");
static SUBPHRASE: LazyLock<Regex> = pattern!(format!(r"([:.;?!] )({SMALL})"));
static APOSTROPHE_SECOND: LazyLock<Regex> = pattern!(r"(?i)^[dol]['‘][a-z]+$");
static UPPER_INITIALS: LazyLock<Regex> = pattern!(r"^(?:[A-Z]\.|[A-Z]\.[A-Z])+$");
static WORD_OR_SPACE: LazyLock<Regex> = pattern!(r"\s+|\S+");
/// Whitespace runs collapsed to single spaces, ends trimmed.
///
/// # Examples
///
/// ```
/// use loreforge_core::text::collapse;
///
/// assert_eq!(collapse("  Frank \t Herbert "), "Frank Herbert");
/// ```
#[must_use]
pub fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The names in an author field, as Calibre's `string_to_authors` reads it: split on `&` and
/// on `and` / `with` between words (with an optional comma before), whitespace collapsed,
/// empty names dropped.
///
/// # Examples
///
/// ```
/// use loreforge_core::text::split_authors;
///
/// assert_eq!(split_authors("Tom and Jerry"), ["Tom", "Jerry"]);
/// assert_eq!(split_authors("Doe, John, with Jane Roe"), ["Doe, John", "Jane Roe"]);
/// assert_eq!(split_authors("Andrew Sandwith"), ["Andrew Sandwith"]);
/// ```
#[must_use]
pub fn split_authors(text: &str) -> Vec<String> {
    AUTHOR_CONJUNCTION
        .replace_all(text, "&")
        .split('&')
        .map(collapse)
        .filter(|name| !name.is_empty())
        .collect()
}

/// `text` with its first character in upper case and the rest in lower case.
#[must_use]
pub fn capitalize(text: &str) -> String {
    let mut characters = text.chars();
    characters.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(characters.as_str().to_lowercase().chars())
            .collect()
    })
}

/// A title in title case, by the rules Calibre uses (John Gruber's): each word capitalised
/// except small words such as "of" and "the" inside the title; words with inner capitals or
/// dots (iPhone, example.com) left alone; text entirely in capitals lowered first, keeping
/// initials such as "U.S.".
///
/// # Examples
///
/// ```
/// use loreforge_core::text::titlecase;
///
/// assert_eq!(titlecase("the lord of the rings"), "The Lord of the Rings");
/// assert_eq!(titlecase("A TALE OF TWO CITIES"), "A Tale of Two Cities");
/// ```
#[must_use]
pub fn titlecase(text: &str) -> String {
    let all_caps = text.to_uppercase() == text;
    let mut line = String::with_capacity(text.len());
    for piece in WORD_OR_SPACE.find_iter(text).map(|found| found.as_str()) {
        if piece.starts_with(char::is_whitespace) {
            line.push_str(piece);
            continue;
        }
        let lowered;
        let word = if all_caps {
            if UPPER_INITIALS.is_match(piece) {
                line.push_str(piece);
                continue;
            }
            lowered = piece.to_lowercase();
            lowered.as_str()
        } else {
            piece
        };
        line.push_str(&title_word(word));
    }
    let line = SMALL_FIRST.replace(&line, |caps: &Captures<'_>| {
        format!("{}{}", &caps[1], capitalize(&caps[2]))
    });
    let line = SMALL_AFTER_NUMBER.replace_all(&line, |caps: &Captures<'_>| {
        format!("{}{}", &caps[1], capitalize(&caps[2]))
    });
    let line = SMALL_LAST.replace(&line, |caps: &Captures<'_>| capitalize(&caps[0]));
    SUBPHRASE
        .replace_all(&line, |caps: &Captures<'_>| {
            format!("{}{}", &caps[1], capitalize(&caps[2]))
        })
        .into_owned()
}

/// One word of a title in title case (see [`titlecase`]).
fn title_word(word: &str) -> String {
    if APOSTROPHE_SECOND.is_match(word) {
        // d'artagnan -> D'Artagnan: the first letter and the one after the apostrophe.
        let mut characters: Vec<String> = word.chars().map(String::from).collect();
        for index in [0, 2] {
            characters[index] = characters[index].to_uppercase();
        }
        return characters.concat();
    }
    if INLINE_PERIOD.is_match(word) || UPPER_ELSEWHERE.is_match(word) {
        return word.to_owned();
    }
    if SMALL_WORD.is_match(word) {
        return word.to_lowercase();
    }
    word.split('-')
        .map(|part| {
            CAPITAL_FIRST
                .replace(part, |caps: &Captures<'_>| caps[0].to_uppercase())
                .into_owned()
        })
        .collect::<Vec<_>>()
        .join("-")
}

/// `text` with the case of every letter swapped, as Calibre's "swap case".
///
/// # Examples
///
/// ```
/// use loreforge_core::text::swap_case;
///
/// assert_eq!(swap_case("Dune MESSIAH"), "dUNE messiah");
/// ```
#[must_use]
pub fn swap_case(text: &str) -> String {
    let mut swapped = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_uppercase() {
            swapped.extend(character.to_lowercase());
        } else {
            swapped.extend(character.to_uppercase());
        }
    }
    swapped
}

/// An ISO 639-2/3 code for a language tag such as `en-US`, `fr`, `deu` or `und`, or an
/// English language name such as `French`, as Calibre's `canonicalize_lang` reads it.
#[must_use]
pub fn language_code(tag: &str) -> Option<String> {
    let lower = tag.trim().to_lowercase();
    let primary = lower.split(['-', '_']).next()?.trim();
    let code = match primary.len() {
        0 => return None,
        3 if primary == "und" => return Some(primary.to_owned()),
        2 => isolang::Language::from_639_1(primary),
        3 => isolang::Language::from_639_3(primary),
        _ => None,
    };
    // Anything else, or a code that does not exist, may be a language's name.
    code.or_else(|| isolang::Language::from_name_lowercase(primary))
        .map(|language| language.to_639_3().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_follow_gruber_rules() {
        assert_eq!(titlecase("the lord of the rings"), "The Lord of the Rings");
        assert_eq!(titlecase("A TALE OF TWO CITIES"), "A Tale of Two Cities");
        assert_eq!(titlecase("what is it good for?"), "What Is It Good For?");
        assert_eq!(titlecase("dune: a novel"), "Dune: A Novel");
        assert_eq!(
            titlecase("the iPhone guide to example.com"),
            "The iPhone Guide to example.com"
        );
        assert_eq!(titlecase("state-of-the-art"), "State-Of-The-Art");
        assert_eq!(titlecase("d'artagnan returns"), "D'Artagnan Returns");
        assert_eq!(
            titlecase("REPORT ON THE U.S. ECONOMY"),
            "Report on the U.S. Economy"
        );
        assert_eq!(titlecase("101 the things"), "101 The Things");
    }

    #[test]
    fn capitalize_lowers_the_rest() {
        assert_eq!(capitalize("dUNE mESSIAH"), "Dune messiah");
        assert_eq!(capitalize(""), "");
    }

    #[test]
    fn author_lists_split_like_calibre() {
        assert_eq!(
            split_authors("A & B and C, and D with E"),
            ["A", "B", "C", "D", "E"]
        );
        assert_eq!(split_authors(" & "), Vec::<String>::new());
        assert_eq!(split_authors("Anderson"), ["Anderson"]);
    }

    #[test]
    fn languages_become_three_letter_codes() {
        assert_eq!(language_code("en-US").as_deref(), Some("eng"));
        assert_eq!(language_code("EN").as_deref(), Some("eng"));
        assert_eq!(language_code("pt_BR").as_deref(), Some("por"));
        assert_eq!(language_code("deu").as_deref(), Some("deu"));
        assert_eq!(language_code("und").as_deref(), Some("und"));
        assert_eq!(language_code("xx-bogus"), None);
        assert_eq!(language_code(" English ").as_deref(), Some("eng"));
        assert_eq!(language_code("french").as_deref(), Some("fra"));
        // Calibre does not map bibliographic codes.
        assert_eq!(language_code("ger"), None);
    }
}
