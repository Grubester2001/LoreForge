//! Rules for individual metadata values that Calibre applies the same way in every format.

use loreforge_core::library::model::Rating;
pub use loreforge_core::text::language_code;
pub(crate) use loreforge_core::text::{collapse, split_authors};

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
        let split = split_authors;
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
}
