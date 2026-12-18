//! Tidying downloaded text the way Calibre does: title case, author name capitals, and HTML
//! paragraphs for plain descriptions.

use std::sync::LazyLock;

use loreforge_formats::BookMetadata;
use loreforge_formats::entities::replace_entities;
use regex::{Captures, Regex};

/// Build a regular expression known to be valid, once, on first use.
macro_rules! pattern {
    ($source:expr) => {
        LazyLock::new(|| Regex::new(&$source).expect("valid regular expression"))
    };
}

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
static AUTHOR_INITIALS: LazyLock<Regex> = pattern!(r"^(?:[^\d\W]\.){2,}$");
/// A full stop between two sentences run together without a space, as Google writes the
/// paragraph breaks of a description.
static RUN_ON_SENTENCE: LazyLock<Regex> = pattern!(r#"([a-z)"”])\.([A-Z("“])"#);

/// `text` with its first character in upper case and the rest in lower case.
fn capitalize(text: &str) -> String {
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
/// use loreforge_sources::text::titlecase;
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
