//! Rules for individual metadata values that Calibre applies the same way in every format.

use std::sync::LazyLock;

use loreforge_core::library::model::Rating;
use regex::Regex;

/// `and` or `with` between two names, as Calibre's `string_to_authors` reads it.
static AUTHOR_CONJUNCTION: LazyLock<Regex> = LazyLock::new(|| {
    // A literal pattern known to compile; `LazyLock` builds it once on first use.
    Regex::new(r"(?i),?\s+(?:and|with)\s+").expect("valid regular expression")
});

/// Whitespace runs collapsed to single spaces, ends trimmed.
pub(crate) fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The names in an author field: split on `&` and on `and` / `with` between words (with an
/// optional comma before), whitespace collapsed, empty names dropped.
///
/// `"Tom and Jerry"` is two authors, as is `"A, with B"`; `"Andrew Sandwith"` is one.
pub(crate) fn split_authors(text: &str) -> impl Iterator<Item = String> {
    AUTHOR_CONJUNCTION
        .replace_all(text, "&")
        .split('&')
        .map(collapse)
        .filter(|name| !name.is_empty())
        // Collected because the pieces borrow the replaced text, which ends with this call.
        .collect::<Vec<_>>()
        .into_iter()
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

/// A rating on Calibre's 0-10 (half-star) scale, rounded; below one half star means unrated
/// and more than ten is capped, as Calibre's OPF reader treats it.
pub(crate) fn calibre_rating(value: f64) -> Option<Rating> {
    let rounded = value.round();
    // NaN fails every comparison, so it is checked first.
    if rounded.is_nan() || rounded < 1.0 {
        return None;
    }
    // Clamped to 1..=10 first, so the conversion is exact.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 1..=10"
    )]
    let half_stars = rounded.min(f64::from(Rating::MAX_HALF_STARS)) as u8;
    Rating::from_half_stars(half_stars)
}

/// Calibre's `check_isbn`: the digits (and `X`) of `text`, if they form a valid ISBN that is
/// not one digit repeated.
#[must_use]
pub fn check_isbn(text: &str) -> Option<String> {
    let digits: String = text
        .to_uppercase()
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == 'X')
        .collect();
    let first = digits.chars().next()?;
    if digits.chars().all(|c| c == first) {
        return None;
    }
    valid_isbn(&digits).then_some(digits)
}

/// Whether `isbn` (digits only, `X` allowed as an ISBN-10 check digit) has a valid check digit.
pub(crate) fn valid_isbn(isbn: &str) -> bool {
    let bytes = isbn.as_bytes();
    match bytes.len() {
        10 => {
            let mut sum = 0;
            for (position, &byte) in bytes.iter().enumerate() {
                let value = match byte {
                    b'0'..=b'9' => u32::from(byte - b'0'),
                    b'X' | b'x' if position == 9 => 10,
                    _ => return false,
                };
                // Weights run from 10 down to 1; `position` is at most 9.
                sum += value * (10 - u32::try_from(position).unwrap_or(0));
            }
            sum % 11 == 0
        }
        13 => {
            let mut sum = 0;
            for (position, &byte) in bytes.iter().enumerate() {
                if !byte.is_ascii_digit() {
                    return false;
                }
                let weight = if position % 2 == 0 { 1 } else { 3 };
                sum += u32::from(byte - b'0') * weight;
            }
            sum % 10 == 0
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isbn_check_digits() {
        assert!(valid_isbn("9780441013593"));
        assert!(valid_isbn("0441013597"));
        assert!(valid_isbn("080442957X"));
        assert!(!valid_isbn("1234567890"));
        assert!(!valid_isbn("978044101359"));
        assert_eq!(
            check_isbn("978-0-441-01359-3").as_deref(),
            Some("9780441013593")
        );
        assert_eq!(check_isbn("0000000000"), None);
    }

    #[test]
    fn authors_split_like_calibre() {
        // Probed with `ebook-meta`: each creator below gave these authors.
        let split = |text: &str| split_authors(text).collect::<Vec<_>>();
        assert_eq!(split("Tom and Jerry"), ["Tom", "Jerry"]);
        assert_eq!(split("A, and B With C"), ["A", "B", "C"]);
        assert_eq!(split("X && Y"), ["X", "Y"]);
        assert_eq!(split("P; Q"), ["P; Q"]);
        assert_eq!(split("Andrew Sandwith"), ["Andrew Sandwith"]);
        assert_eq!(split("  "), Vec::<String>::new());
    }

    #[test]
    fn ratings_round_and_cap() {
        let half_stars = |value| calibre_rating(value).map(Rating::half_stars);
        assert_eq!(half_stars(4.4), Some(4));
        assert_eq!(half_stars(11.0), Some(10));
        assert_eq!(half_stars(0.4), None);
        assert_eq!(half_stars(f64::NAN), None);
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
