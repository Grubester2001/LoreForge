//! Text comparison the way Calibre searches: "contains" ignores case and accents, "equals"
//! ignores case only.

use std::borrow::Cow;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Lower-case `text` and strip accents (`"Émile"` becomes `"emile"`). Letters of other scripts
/// stay as they are; only the marks Unicode decomposes off them are removed.
pub(super) fn fold(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        if text.bytes().any(|byte| byte.is_ascii_uppercase()) {
            Cow::Owned(text.to_ascii_lowercase())
        } else {
            Cow::Borrowed(text)
        }
    } else {
        // NFD splits "é" into "e" plus a combining accent, which is then dropped.
        Cow::Owned(
            text.nfd()
                .filter(|character| !is_combining_mark(*character))
                .flat_map(char::to_lowercase)
                .collect(),
        )
    }
}

/// Whether `haystack` contains `folded_needle` (already passed through [`fold`]), ignoring case
/// and accents. An empty needle matches nothing, as in Calibre.
pub(super) fn contains_folded(haystack: &str, folded_needle: &str) -> bool {
    if folded_needle.is_empty() {
        return false;
    }
    if haystack.is_ascii() && folded_needle.is_ascii() {
        // Fast path for the common case: compare bytes without building a folded copy.
        let needle = folded_needle.as_bytes();
        return haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle));
    }
    fold(haystack).contains(folded_needle)
}

/// `text` in lower case, the way [`equals_ignoring_case`] compares it; borrowed when it is
/// already lower-case ASCII.
pub(super) fn lowercase(text: &str) -> Cow<'_, str> {
    if text
        .bytes()
        .all(|byte| byte.is_ascii() && !byte.is_ascii_uppercase())
    {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.chars().flat_map(char::to_lowercase).collect())
    }
}

/// Whether `text` equals `lower_needle` (already lower case), ignoring case but not accents.
pub(super) fn equals_ignoring_case(text: &str, lower_needle: &str) -> bool {
    text.chars()
        .flat_map(char::to_lowercase)
        .eq(lower_needle.chars())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_ignores_case_and_accents() {
        assert!(contains_folded("Dune Messiah", &fold("MESS")));
        assert!(contains_folded("Émile", &fold("emile")));
        assert!(contains_folded("Emile", &fold("émile")));
        assert!(!contains_folded("Dune", ""));
        assert!(
            !contains_folded("Лев", &fold("lev")),
            "no transliteration across scripts"
        );
    }

    #[test]
    fn equals_ignores_case_but_not_accents() {
        assert!(equals_ignoring_case("Dune", "dune"));
        assert!(!equals_ignoring_case("Émile", "emile"));
        assert!(equals_ignoring_case("ÉMILE", "émile"));
    }
}
