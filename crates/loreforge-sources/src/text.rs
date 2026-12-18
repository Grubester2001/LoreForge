//! Tidying downloaded text the way Calibre does: title case (from
//! [`loreforge_core::text`]), author name capitals, and HTML paragraphs for plain descriptions.

use std::sync::LazyLock;

use loreforge_core::text::{capitalize, titlecase};
use loreforge_formats::BookMetadata;
use loreforge_formats::entities::replace_entities;
use regex::Regex;

/// Build a regular expression known to be valid, once, on first use.
macro_rules! pattern {
    ($source:expr) => {
        LazyLock::new(|| Regex::new(&$source).expect("valid regular expression"))
    };
}

static AUTHOR_INITIALS: LazyLock<Regex> = pattern!(r"^(?:[^\d\W]\.){2,}$");
/// A full stop between two sentences run together without a space, as Google writes the
/// paragraph breaks of a description.
static RUN_ON_SENTENCE: LazyLock<Regex> = pattern!(r#"([a-z)"”])\.([A-Z("“])"#);

/// One word of an author's name with Calibre's capitals: particles such as "von" and "de" in
/// lower case, initials spaced ("J.K." -> "J. K."), "Mc"/"Mac" names with an inner capital,
/// and the letter after a hyphen or apostrophe in upper case.
#[must_use]
pub fn cap_author_token(token: &str) -> String {
    let lower = token.to_lowercase();
    if ["von", "de", "el", "van", "le"].contains(&lower.as_str()) {
        return lower;
    }
    if AUTHOR_INITIALS.is_match(&lower) {
        return token
            .split('.')
            .map(capitalize)
            .collect::<Vec<_>>()
            .join(". ")
            .trim()
            .to_owned();
    }
    let mut answer = capitalize(token);
    for prefix in ["mc", "mac"] {
        let prefix_length = prefix.chars().count();
        let after: Option<char> = token.chars().nth(prefix_length);
        if lower.starts_with(prefix)
            && let Some(after) = after
            && (after.is_uppercase() || lower == token)
        {
            answer = answer
                .chars()
                .enumerate()
                .map(|(index, character)| {
                    if index == prefix_length {
                        character.to_uppercase().collect()
                    } else {
                        character.to_string()
                    }
                })
                .collect();
            break;
        }
    }
    for separator in ['-', '\''] {
        let characters: Vec<char> = answer.chars().collect();
        if let Some(position) = characters
            .iter()
            .position(|&character| character == separator)
            && characters.len() > position + 2
        {
            let mut rebuilt: String = characters[..=position].iter().collect();
            rebuilt.extend(characters[position + 1].to_uppercase());
            rebuilt.extend(&characters[position + 2..]);
            answer = rebuilt;
        }
    }
    answer
}

/// Authors with each word given Calibre's capitals (see [`cap_author_token`]).
#[must_use]
pub fn fix_authors(authors: &[String]) -> Vec<String> {
    authors
        .iter()
        .map(|author| {
            author
                .split_whitespace()
                .map(cap_author_token)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// Calibre's clean-up of every downloaded record: English (or unlabelled) titles and tags in
/// title case, author capitals fixed, and an invalid ISBN removed.
pub fn clean_downloaded(metadata: &mut BookMetadata) {
    let english = metadata
        .languages
        .first()
        .is_none_or(|language| language == "eng");
    if english && let Some(title) = metadata.title.as_mut() {
        *title = titlecase(title);
    }
    metadata.authors = fix_authors(&metadata.authors);
    if english {
        for tag in &mut metadata.tags {
            *tag = titlecase(tag);
        }
    }
    if let Some(isbn) = metadata.identifiers.get("isbn")
        && loreforge_formats::values::check_isbn(isbn).is_none()
    {
        metadata.identifiers.remove("isbn");
    }
}

/// `text` with `&`, `<` and `>` escaped for XML, after entities are resolved, as Calibre's
/// `prepare_string_for_xml` does.
#[must_use]
pub fn escape_xml(text: &str) -> String {
    replace_entities(text)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A plain description as HTML paragraphs, as Calibre formats Google's: each full stop run
/// straight into the next sentence ("end.Start") is a paragraph break, and the text is escaped.
#[must_use]
pub fn paragraphs_from_run_on_sentences(raw: &str) -> String {
    let raw = replace_entities(raw);
    let mut html = String::with_capacity(raw.len() + 16);
    html.push_str("<p>");
    let mut last = 0;
    for caps in RUN_ON_SENTENCE.captures_iter(&raw) {
        let (Some(whole), Some(before), Some(after)) = (caps.get(0), caps.get(1), caps.get(2))
        else {
            continue;
        };
        html.push_str(&escape_xml(&raw[last..whole.start()]));
        html.push_str(&escape_xml(before.as_str()));
        html.push_str(".</p>\n\n<p>");
        html.push_str(&escape_xml(after.as_str()));
        last = whole.end();
    }
    html.push_str(&escape_xml(&raw[last..]));
    html.push_str("</p>");
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn author_words_get_calibre_capitals() {
        assert_eq!(cap_author_token("VON"), "von");
        assert_eq!(cap_author_token("j.r.r."), "J. R. R.");
        assert_eq!(cap_author_token("mcdonald"), "McDonald");
        assert_eq!(cap_author_token("McDonald"), "McDonald");
        assert_eq!(cap_author_token("mackenzie"), "MacKenzie");
        assert_eq!(cap_author_token("smith-jones"), "Smith-Jones");
        assert_eq!(cap_author_token("o'neil"), "O'Neil");
        assert_eq!(cap_author_token("HERBERT"), "Herbert");
        assert_eq!(
            fix_authors(&["ursula k. le guin".to_owned()]),
            ["Ursula K. le Guin"]
        );
    }

    #[test]
    fn run_on_sentences_become_paragraphs() {
        assert_eq!(
            paragraphs_from_run_on_sentences("One & two.Three <b>.Four"),
            "<p>One &amp; two.</p>\n\n<p>Three &lt;b&gt;.Four</p>"
        );
    }

    #[test]
    fn clean_up_skips_title_case_for_other_languages() {
        let mut french = BookMetadata {
            title: Some("le petit prince".to_owned()),
            languages: vec!["fra".to_owned()],
            authors: vec!["antoine de saint-exupéry".to_owned()],
            ..BookMetadata::default()
        };
        french
            .identifiers
            .insert("isbn".to_owned(), "123".to_owned());

        clean_downloaded(&mut french);

        assert_eq!(french.title.as_deref(), Some("le petit prince"));
        assert_eq!(french.authors, ["Antoine de Saint-Exupéry"]);
        assert!(french.identifiers.is_empty());
    }
}
