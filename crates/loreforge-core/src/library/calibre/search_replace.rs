//! Search and replace in bulk edits, as the "Search & replace" tab of Calibre's bulk metadata
//! editor does it.
//!
//! A [`SearchReplace`] finds text in one field of each book and replaces it, either matching
//! the search characters literally ([`SearchReplace::characters`]) or as a regular expression
//! ([`SearchReplace::regex`]). Calibre's rules are kept:
//!
//! * Fields with several values (authors, tags, languages) are searched one value at a time, so
//!   a search never matches across two tags. A book with no values is searched as one empty
//!   value.
//! * The replacement text is Python's: `\1` or `\g<name>` for a group, `\n` and the other
//!   escapes, `\\` for a backslash.
//! * An optional change of case applies to the replacement text, and in character mode to the
//!   whole value afterwards.
//! * A regular expression search can write its result to another field, replacing it or added
//!   before or after it. A result for a field with several values is split into values (at `&`
//!   for authors, at commas otherwise), or kept as one value with its commas removed. Several
//!   results for a field with one value are joined with commas (or nothing, when not split),
//!   and so is a result added to a value already there.
//!
//! Matching follows Python's `regex` module, which Calibre uses, as far as the `fancy-regex`
//! crate allows: look-around and back-references work, but ignoring case uses simple case
//! folding (so `SS` does not match `ß`), and a lazy pattern that can match nothing finds only
//! empty matches.

use std::borrow::Cow;

use fancy_regex::{Captures, Regex, RegexBuilder};
use thiserror::Error;

use super::bulk::CaseChange;
use crate::library::ids::BookId;
use crate::library::model::{Book, Rating};

/// A metadata field that search and replace reads from or writes to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SearchField {
    /// The title.
    Title,
    /// The title's sort form.
    TitleSort,
    /// The authors, one value each.
    Authors,
    /// The authors' sort form.
    AuthorSort,
    /// The tags, one value each.
    Tags,
    /// The series name (the number is kept).
    Series,
    /// The publisher.
    Publisher,
    /// The description.
    Comments,
    /// The languages, one ISO 639 code each.
    Languages,
    /// One identifier, by its type such as `isbn`.
    Identifier(String),
    /// Every identifier as `type:value` pairs joined by commas. Can only be searched.
    Identifiers,
    /// The rating, written as a number of half stars from 0 to 10 (odd numbers round down, 0
    /// or nothing clears it). Can only be written.
    Rating,
}

/// How a result is written to a destination field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WriteMode {
    /// The result replaces the field.
    #[default]
    Replace,
    /// The result goes before the field's current value.
    Prepend,
    /// The result goes after the field's current value.
    Append,
}

/// Why a search and replace cannot be built or applied.
#[derive(Debug, Error)]
pub enum SearchReplaceError {
    /// The search text is empty.
    #[error("there is nothing to search for")]
    EmptySearch,
    /// The search is not a valid regular expression.
    #[error("invalid regular expression")]
    Pattern(#[source] Box<fancy_regex::Error>),
    /// The replacement text has a malformed escape.
    #[error("invalid replacement text: {0}")]
    Replacement(String),
    /// The replacement text names a group the search does not have.
    #[error("the search has no group {0}")]
    UnknownGroup(String),
    /// The field cannot be searched.
    #[error("{0:?} cannot be searched")]
    NotSearchable(SearchField),
    /// The field cannot be written.
    #[error("{0:?} cannot be written")]
    NotWritable(SearchField),
    /// An identifier field was given without a type.
    #[error("an identifier type is needed")]
    EmptyIdentifierType,
    /// Character matching was asked to write to another field, which only a regular
    /// expression search can do.
    #[error("only a regular expression search can write to another field")]
    DestinationNeedsRegex,
    /// A rating was to be added to, which only replacing can do.
    #[error("a rating can only be replaced")]
    RatingNeedsReplace,
    /// A book's result is not a rating.
    #[error("book {book}: {value:?} is not a rating from 0 to 10")]
    InvalidRating {
        /// The book.
        book: BookId,
        /// The result that should have been a rating.
        value: String,
    },
    /// Matching gave up, for example on a pattern that backtracks too much.
    #[error("matching the regular expression failed")]
    Matching(#[source] Box<fancy_regex::Error>),
}

/// The settings of a search and replace, built with [`SearchReplace::characters`] or
/// [`SearchReplace::regex`] and checked by [`SearchReplaceBuilder::build`].
#[derive(Debug, Clone, PartialEq)]
pub struct SearchReplaceBuilder {
    source: SearchField,
    search: String,
    replacement: String,
    regular_expression: bool,
    case_sensitive: bool,
    case_change: Option<CaseChange>,
    destination: Option<(SearchField, WriteMode)>,
    split: bool,
}

impl SearchReplaceBuilder {
    /// Match letter case exactly (the default ignores it).
    #[must_use]
    pub const fn case_sensitive(mut self, case_sensitive: bool) -> Self {
        self.case_sensitive = case_sensitive;
        self
    }

    /// Change the case of the replacement text (and in character mode the whole value) after
    /// replacing, as Calibre's "Apply function after replace" does.
    #[must_use]
    pub const fn case_change(mut self, case: CaseChange) -> Self {
        self.case_change = Some(case);
        self
    }

    /// Write the result to `field` instead of the field searched. Only for regular
    /// expressions.
    #[must_use]
    pub fn destination(mut self, field: SearchField, mode: WriteMode) -> Self {
        self.destination = Some((field, mode));
        self
    }

    /// Whether a result written to another field is split into values, or for a field with one
    /// value joined with commas (the default, Calibre's "Split result" box).
    #[must_use]
    pub const fn split(mut self, split: bool) -> Self {
        self.split = split;
        self
    }

    /// Check the settings and compile the search.
    ///
    /// # Errors
    ///
    /// Returns [`SearchReplaceError::EmptySearch`], [`SearchReplaceError::Pattern`] for an
    /// invalid regular expression, [`SearchReplaceError::Replacement`] or
    /// [`SearchReplaceError::UnknownGroup`] for a bad replacement text,
    /// [`SearchReplaceError::NotSearchable`] or [`SearchReplaceError::NotWritable`] for a field
    /// used the wrong way, [`SearchReplaceError::EmptyIdentifierType`],
    /// [`SearchReplaceError::DestinationNeedsRegex`] or
    /// [`SearchReplaceError::RatingNeedsReplace`].
    pub fn build(self) -> Result<SearchReplace, SearchReplaceError> {
        if self.search.is_empty() {
            return Err(SearchReplaceError::EmptySearch);
        }
        if self.source == SearchField::Rating {
            return Err(SearchReplaceError::NotSearchable(SearchField::Rating));
        }
        let fields = std::iter::once(&self.source).chain(self.destination.as_ref().map(|d| &d.0));
        if fields
            .into_iter()
            .any(|field| matches!(field, SearchField::Identifier(kind) if kind.trim().is_empty()))
        {
            return Err(SearchReplaceError::EmptyIdentifierType);
        }
        match &self.destination {
            Some(_) if !self.regular_expression => {
                return Err(SearchReplaceError::DestinationNeedsRegex);
            }
            Some((SearchField::Identifiers, _)) => {
                return Err(SearchReplaceError::NotWritable(SearchField::Identifiers));
            }
            Some((SearchField::Rating, mode)) if *mode != WriteMode::Replace => {
                return Err(SearchReplaceError::RatingNeedsReplace);
            }
            _ => {}
        }
        let pattern = if self.regular_expression {
            Cow::Borrowed(self.search.as_str())
        } else {
            Cow::Owned(fancy_regex::escape(&self.search).into_owned())
        };
        let matcher = RegexBuilder::new(&pattern)
            .case_insensitive(!self.case_sensitive)
            .build()
            .map_err(|error| SearchReplaceError::Pattern(Box::new(error)))?;
        let replacement = parse_replacement(&self.replacement, &matcher)?;
        Ok(SearchReplace {
            settings: self,
            matcher,
            replacement,
        })
    }
}

/// A checked search and replace, applied by [`super::BulkEdit::search_replace`] after the
/// edit's other changes.
///
/// # Examples
///
/// ```
/// use loreforge_core::library::calibre::{SearchField, SearchReplace, WriteMode};
///
/// // Move a trailing "(Book 3)" from the title into the series.
/// let search = SearchReplace::regex(SearchField::Title, r"^.*\((.+) \d+\)$", r"\1")
///     .destination(SearchField::Series, WriteMode::Replace)
///     .build()?;
/// assert_eq!(search.source(), &SearchField::Title);
/// # Ok::<(), loreforge_core::library::calibre::SearchReplaceError>(())
/// ```
#[derive(Debug, Clone)]
pub struct SearchReplace {
    settings: SearchReplaceBuilder,
    matcher: Regex,
    replacement: Vec<Piece>,
}

/// Two searches are equal when they were built from the same settings (the compiled pattern
/// follows from them).
impl PartialEq for SearchReplace {
    fn eq(&self, other: &Self) -> bool {
        self.settings == other.settings
    }
}

impl SearchReplace {
    /// Replace each occurrence of the characters `search` in `source` with `replacement`.
    ///
    /// # Arguments
    ///
    /// * `source` - The field searched and changed.
    /// * `search` - The characters to find.
    /// * `replacement` - What replaces them, with Python's escapes (`\\` for a backslash).
    #[must_use]
    pub fn characters(
        source: SearchField,
        search: impl Into<String>,
        replacement: impl Into<String>,
    ) -> SearchReplaceBuilder {
        Self::builder(source, search.into(), replacement.into(), false)
    }

    /// Replace each match of the regular expression `pattern` in `source` with `replacement`.
    ///
    /// # Arguments
    ///
    /// * `source` - The field searched (and changed, unless another destination is given).
    /// * `pattern` - The regular expression, in Python's syntax.
    /// * `replacement` - What replaces each match: `\1` or `\g<name>` for a group, Python's
    ///   escapes for other characters.
    #[must_use]
    pub fn regex(
        source: SearchField,
        pattern: impl Into<String>,
        replacement: impl Into<String>,
    ) -> SearchReplaceBuilder {
        Self::builder(source, pattern.into(), replacement.into(), true)
    }

    /// Settings with Calibre's defaults: case ignored, no change of case, results split.
    const fn builder(
        source: SearchField,
        search: String,
        replacement: String,
        regular_expression: bool,
    ) -> SearchReplaceBuilder {
        SearchReplaceBuilder {
            source,
            search,
            replacement,
            regular_expression,
            case_sensitive: false,
            case_change: None,
            destination: None,
            split: true,
        }
    }

    /// The field searched.
    #[must_use]
    pub const fn source(&self) -> &SearchField {
        &self.settings.source
    }

    /// The field written: the destination, or else the field searched.
    #[must_use]
    pub fn destination(&self) -> &SearchField {
        self.settings
            .destination
            .as_ref()
            .map_or(&self.settings.source, |(field, _)| field)
    }

    /// `text` with every match replaced.
    ///
    /// # Errors
    ///
    /// Returns [`SearchReplaceError::Matching`] if the regular expression engine gives up.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_core::library::calibre::{CaseChange, SearchField, SearchReplace};
    ///
    /// let search = SearchReplace::regex(SearchField::Title, r"(\w+) of", r"\1 off")
    ///     .case_change(CaseChange::UpperCase)
    ///     .build()?;
    /// assert_eq!(search.replace("The Horror of it")?, "The HORROR OFF it");
    /// # Ok::<(), loreforge_core::library::calibre::SearchReplaceError>(())
    /// ```
    pub fn replace(&self, text: &str) -> Result<String, SearchReplaceError> {
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        // Where the next search starts. Unlike the crate's own iterator, an empty match right
        // after a non-empty one is found, as in Python ("aaa" with `a*` gives two matches).
        let mut position = 0;
        while position <= text.len() {
            let Some(captures) = self
                .matcher
                .captures_from_pos(text, position)
                .map_err(|error| SearchReplaceError::Matching(Box::new(error)))?
            else {
                break;
            };
            // Group 0, the whole match, is always there.
            let Some(whole) = captures.get(0) else {
                break;
            };
            out.push_str(&text[copied..whole.start()]);
            let expanded = self.expand(&captures);
            match self.settings.case_change {
                Some(case) => out.push_str(&case.apply(&expanded)),
                None => out.push_str(&expanded),
            }
            copied = whole.end();
            position = if whole.start() == whole.end() {
                // Step over one character, so the same empty match is not found again.
                whole.end() + text[whole.end()..].chars().next().map_or(1, char::len_utf8)
            } else {
                whole.end()
            };
        }
        out.push_str(&text[copied..]);
        Ok(match self.settings.case_change {
            Some(case) if !self.settings.regular_expression => case.apply(&out),
            _ => out,
        })
    }

    /// The replacement text for one match.
    fn expand(&self, captures: &Captures<'_, str>) -> String {
        let mut expanded = String::new();
        for piece in &self.replacement {
            match piece {
                Piece::Text(text) => expanded.push_str(text),
                // A group that took no part in the match gives nothing, as in Python.
                Piece::Group(index) => {
                    expanded.push_str(captures.get(*index).map_or("", |group| group.as_str()));
                }
            }
        }
        expanded
    }

    /// The value to write to the destination field of `book`.
    ///
    /// # Errors
    ///
    /// Returns [`SearchReplaceError::Matching`] if matching fails, and
    /// [`SearchReplaceError::InvalidRating`] if a rating result is not a number from 0 to 10.
    pub(super) fn new_value(&self, book: &Book) -> Result<NewValue<'_>, SearchReplaceError> {
        let results: Vec<String> = source_values(book, &self.settings.source)
            .iter()
            .map(|value| self.replace(value))
            .collect::<Result<_, _>>()?;
        let separator = if self.settings.split { "," } else { "" };
        let joined = || results.join(separator);
        Ok(match self.destination() {
            SearchField::Title => NewValue::Title(self.combine_text(&book.title, joined())),
            SearchField::TitleSort => {
                NewValue::TitleSort(self.combine_text(&book.title_sort, joined()))
            }
            SearchField::AuthorSort => {
                NewValue::AuthorSort(self.combine_text(&book.author_sort, joined()))
            }
            SearchField::Series => {
                let current = book.series.as_ref().map_or("", |series| &series.name);
                NewValue::Series(self.combine_text(current, joined()))
            }
            SearchField::Publisher => {
                let current = book.publisher.as_deref().unwrap_or_default();
                NewValue::Publisher(self.combine_text(current, joined()))
            }
            SearchField::Comments => {
                let current = book.comments.as_deref().unwrap_or_default();
                NewValue::Comments(self.combine_text(current, joined()))
            }
            SearchField::Authors => {
                let current = book.authors.iter().map(|author| author.name.clone());
                NewValue::Authors(self.combine_lists(current, self.items(&results, '&')))
            }
            SearchField::Tags => NewValue::Tags(
                self.combine_lists(book.tags.iter().cloned(), self.items(&results, ',')),
            ),
            SearchField::Languages => NewValue::Languages(
                self.combine_lists(book.languages.iter().cloned(), self.items(&results, ',')),
            ),
            SearchField::Identifier(kind) => {
                // Identifier values cannot hold commas, and are joined without a separator.
                let result = joined().replace(',', "");
                let current = book.identifiers.get(kind).map_or("", String::as_str);
                NewValue::Identifier {
                    kind,
                    value: self.combine(current, result, ""),
                }
            }
            SearchField::Rating => NewValue::Rating(rating(book.id, &joined())?),
            // `build` refuses this destination.
            SearchField::Identifiers => {
                return Err(SearchReplaceError::NotWritable(SearchField::Identifiers));
            }
        })
    }

    /// `result` written to a field with one value, `current`, joined by a comma when split.
    fn combine_text(&self, current: &str, result: String) -> String {
        let separator = if self.settings.split { "," } else { "" };
        self.combine(current, result, separator)
    }

    /// `result` replacing `current` or added to it with `separator` between (nothing is added
    /// to an empty value).
    fn combine(&self, current: &str, result: String, separator: &str) -> String {
        match self.write_mode() {
            _ if current.is_empty() => result,
            WriteMode::Replace => result,
            WriteMode::Prepend => format!("{result}{separator}{current}"),
            WriteMode::Append => format!("{current}{separator}{result}"),
        }
    }

    /// The values `results` give a field with several values: split at `separator` (trimmed,
    /// blanks dropped), or each kept whole with its commas removed.
    fn items(&self, results: &[String], separator: char) -> Vec<String> {
        if self.settings.split {
            results
                .iter()
                .flat_map(|result| result.split(separator))
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect()
        } else {
            results
                .iter()
                .map(|result| result.replace(',', "").trim().to_owned())
                .filter(|item| !item.is_empty())
                .collect()
        }
    }

    /// `new` values replacing the `current` ones or added before or after them.
    fn combine_lists(
        &self,
        current: impl Iterator<Item = String>,
        new: Vec<String>,
    ) -> Vec<String> {
        match self.write_mode() {
            WriteMode::Replace => new,
            WriteMode::Prepend => new.into_iter().chain(current).collect(),
            WriteMode::Append => current.chain(new).collect(),
        }
    }

    /// How the result is written.
    fn write_mode(&self) -> WriteMode {
        self.settings
            .destination
            .as_ref()
            .map_or(WriteMode::Replace, |(_, mode)| *mode)
    }
}

/// What a search and replace writes to one book.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum NewValue<'search> {
    Title(String),
    TitleSort(String),
    Authors(Vec<String>),
    AuthorSort(String),
    Tags(Vec<String>),
    Series(String),
    Publisher(String),
    Comments(String),
    Languages(Vec<String>),
    /// An empty value removes the identifier.
    Identifier {
        kind: &'search str,
        value: String,
    },
    Rating(Option<Rating>),
}

/// One part of a parsed replacement text.
#[derive(Debug, Clone, PartialEq)]
enum Piece {
    /// Text copied as it is.
    Text(String),
    /// The text a group matched.
    Group(usize),
}

/// The values of `field` that are searched, one per value of a field with several (an empty
/// field gives one empty value, as in Calibre).
fn source_values<'book>(book: &'book Book, field: &SearchField) -> Vec<Cow<'book, str>> {
    let listed = |values: Vec<Cow<'book, str>>| {
        if values.is_empty() {
            vec![Cow::Borrowed("")]
        } else {
            values
        }
    };
    let one = |value: &'book str| vec![Cow::Borrowed(value)];
    match field {
        SearchField::Title => one(&book.title),
        SearchField::TitleSort => one(&book.title_sort),
        SearchField::AuthorSort => one(&book.author_sort),
        SearchField::Series => one(book.series.as_ref().map_or("", |series| &series.name)),
        SearchField::Publisher => one(book.publisher.as_deref().unwrap_or_default()),
        SearchField::Comments => one(book.comments.as_deref().unwrap_or_default()),
        SearchField::Identifier(kind) => one(book.identifiers.get(kind).map_or("", String::as_str)),
        SearchField::Authors => listed(
            book.authors
                .iter()
                .map(|author| Cow::Borrowed(author.name.as_str()))
                .collect(),
        ),
        SearchField::Tags => listed(
            book.tags
                .iter()
                .map(|tag| Cow::Borrowed(tag.as_str()))
                .collect(),
        ),
        SearchField::Languages => listed(
            book.languages
                .iter()
                .map(|code| Cow::Borrowed(code.as_str()))
                .collect(),
        ),
        SearchField::Identifiers => vec![Cow::Owned(
            book.identifiers
                .iter()
                .map(|(kind, value)| format!("{kind}:{value}"))
                .collect::<Vec<_>>()
                .join(","),
        )],
        // `build` refuses to search the rating.
        SearchField::Rating => Vec::new(),
    }
}

/// A rating from a result, as Calibre's bulk editor reads it: blank or 0 clears it, a whole
/// number up to 10 is a number of half stars rounded down to whole stars.
fn rating(book: BookId, text: &str) -> Result<Option<Rating>, SearchReplaceError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let half_stars = trimmed
        .parse::<u8>()
        .ok()
        .filter(|&half_stars| half_stars <= Rating::MAX_HALF_STARS)
        .ok_or_else(|| SearchReplaceError::InvalidRating {
            book,
            value: text.to_owned(),
        })?;
    // Zero half stars leaves the book unrated.
    let whole_stars = half_stars - half_stars % 2;
    Ok(Rating::from_half_stars(whole_stars).filter(|_| whole_stars > 0))
}

/// What one escape in a replacement text stands for.
enum Escape {
    /// A character.
    Character(char),
    /// An unknown escape Python keeps as written: a backslash and this character.
    Kept(char),
    /// The text a group matched.
    Group(usize),
}

/// The characters of a replacement text; `Peekable` lets the parser look at the next one
/// without taking it.
type TemplateChars<'text> = std::iter::Peekable<std::str::Chars<'text>>;

/// Parse a replacement text with Python's rules for `re.sub` templates.
fn parse_replacement(text: &str, matcher: &Regex) -> Result<Vec<Piece>, SearchReplaceError> {
    let mut pieces = Vec::new();
    let mut literal = String::new();
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '\\' {
            literal.push(character);
            continue;
        }
        match parse_escape(&mut chars, matcher)? {
            Escape::Character(character) => literal.push(character),
            Escape::Kept(character) => {
                literal.push('\\');
                literal.push(character);
            }
            Escape::Group(index) => {
                if !literal.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut literal)));
                }
                pieces.push(Piece::Group(index));
            }
        }
    }
    if !literal.is_empty() {
        pieces.push(Piece::Text(literal));
    }
    Ok(pieces)
}

/// Read the escape after a backslash from `chars`.
fn parse_escape(
    chars: &mut TemplateChars<'_>,
    matcher: &Regex,
) -> Result<Escape, SearchReplaceError> {
    let group = |index: usize, written: &str| {
        if index < matcher.captures_len() {
            Ok(Escape::Group(index))
        } else {
            Err(SearchReplaceError::UnknownGroup(written.to_owned()))
        }
    };
    let escaped = chars
        .next()
        .ok_or_else(|| SearchReplaceError::Replacement("a lone \\ at the end".to_owned()))?;
    Ok(match escaped {
        'g' => {
            if chars.next() != Some('<') {
                return Err(SearchReplaceError::Replacement("\\g without <".to_owned()));
            }
            let name: String = chars.by_ref().take_while(|&c| c != '>').collect();
            let index = match name.parse::<usize>() {
                Ok(index) => index,
                Err(_) => matcher
                    .capture_names()
                    .position(|candidate| candidate == Some(name.as_str()))
                    .ok_or_else(|| SearchReplaceError::UnknownGroup(name.clone()))?,
            };
            group(index, &name)?
        }
        '0' => Escape::Character(octal_char(&format!("0{}", octal_digits(chars, 2)))?),
        '1'..='9' => {
            let first = escaped.to_digit(10).unwrap_or_default();
            match chars.next_if(char::is_ascii_digit) {
                // Three octal digits are a character; otherwise two digits are a group.
                Some(second) if is_octal(escaped) && is_octal(second) => {
                    match chars.next_if(|&c| is_octal(c)) {
                        Some(third) => {
                            Escape::Character(octal_char(&format!("{escaped}{second}{third}"))?)
                        }
                        None => group_number(&group, first, second)?,
                    }
                }
                Some(second) => group_number(&group, first, second)?,
                None => group(first as usize, &escaped.to_string())?,
            }
        }
        'x' => Escape::Character(hex_char(chars, 2)?),
        'u' => Escape::Character(hex_char(chars, 4)?),
        'U' => Escape::Character(hex_char(chars, 8)?),
        'n' => Escape::Character('\n'),
        't' => Escape::Character('\t'),
        'r' => Escape::Character('\r'),
        'f' => Escape::Character('\u{c}'),
        'v' => Escape::Character('\u{b}'),
        'a' => Escape::Character('\u{7}'),
        'b' => Escape::Character('\u{8}'),
        '\\' => Escape::Character('\\'),
        // Python refuses unknown escapes of ASCII letters and keeps the others.
        letter if letter.is_ascii_alphabetic() => {
            return Err(SearchReplaceError::Replacement(format!(
                "unknown escape \\{letter}"
            )));
        }
        other => Escape::Kept(other),
    })
}

/// The group numbered by the two digits `first` and `second`.
fn group_number(
    group: &impl Fn(usize, &str) -> Result<Escape, SearchReplaceError>,
    first: u32,
    second: char,
) -> Result<Escape, SearchReplaceError> {
    let index = first * 10 + second.to_digit(10).unwrap_or_default();
    group(index as usize, &index.to_string())
}

/// Whether `character` is an octal digit.
const fn is_octal(character: char) -> bool {
    matches!(character, '0'..='7')
}

/// Up to `most` octal digits taken from the front of `chars`.
fn octal_digits(chars: &mut TemplateChars<'_>, most: usize) -> String {
    let mut digits = String::with_capacity(most);
    while digits.len() < most
        && let Some(digit) = chars.next_if(|&c| is_octal(c))
    {
        digits.push(digit);
    }
    digits
}

/// The character with the octal code `digits`, which Python limits to 0o377.
fn octal_char(digits: &str) -> Result<char, SearchReplaceError> {
    u32::from_str_radix(digits, 8)
        .ok()
        .filter(|&code| code <= 0o377)
        .and_then(char::from_u32)
        .ok_or_else(|| {
            SearchReplaceError::Replacement(format!("octal escape \\{digits} is too big"))
        })
}

/// The character whose code is the next `count` hexadecimal digits of `chars`.
fn hex_char(chars: &mut TemplateChars<'_>, count: usize) -> Result<char, SearchReplaceError> {
    let digits: String = chars.by_ref().take(count).collect();
    u32::from_str_radix(&digits, 16)
        .ok()
        .filter(|_| digits.len() == count)
        .and_then(char::from_u32)
        .ok_or_else(|| SearchReplaceError::Replacement(format!("bad escape with {digits:?}")))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use indexmap::IndexMap;

    use super::*;
    use crate::library::ids::{AuthorId, SeriesId};
    use crate::library::model::{Author, SeriesEntry};

    fn book() -> Book {
        Book {
            id: BookId::new(1),
            uuid: None,
            title: "The Horror of it".to_owned(),
            title_sort: "Horror of it, The".to_owned(),
            authors: vec![
                Author {
                    id: AuthorId::new(1),
                    name: "Frank Herbert".to_owned(),
                    sort: String::new(),
                },
                Author {
                    id: AuthorId::new(2),
                    name: "Brian Herbert".to_owned(),
                    sort: String::new(),
                },
            ],
            tags: vec!["Horror".to_owned(), "Scary".to_owned()],
            author_sort: String::new(),
            series: None,
            publisher: Some("Ace".to_owned()),
            rating: None,
            languages: Vec::new(),
            identifiers: IndexMap::from([("isbn".to_owned(), "123".to_owned())]),
            comments: None,
            files: Vec::new(),
            path: String::new(),
            has_cover: false,
            added: None,
            published: None,
            last_modified: None,
            custom: BTreeMap::new(),
        }
    }

    fn value(search: SearchReplaceBuilder) -> NewValue<'static> {
        let search = Box::leak(Box::new(search.build().expect("valid search")));
        search.new_value(&book()).expect("applies")
    }

    #[test]
    fn characters_match_ignoring_case_by_default() {
        let search = SearchReplace::characters(SearchField::Title, "the", "a");
        assert_eq!(
            value(search.clone()),
            NewValue::Title("a Horror of it".to_owned())
        );
        assert_eq!(
            value(search.case_sensitive(true)),
            NewValue::Title("The Horror of it".to_owned())
        );
    }

    #[test]
    fn values_are_searched_one_at_a_time() {
        let search = SearchReplace::characters(SearchField::Tags, "r", "R");
        assert_eq!(
            value(search),
            NewValue::Tags(vec!["HoRRoR".to_owned(), "ScaRy".to_owned()])
        );
        let removed = SearchReplace::characters(SearchField::Authors, "Herbert", "");
        assert_eq!(
            value(removed),
            NewValue::Authors(vec!["Frank".to_owned(), "Brian".to_owned()])
        );
    }

    #[test]
    fn case_changes_apply_to_the_value_or_the_replacement() {
        let characters = SearchReplace::characters(SearchField::Title, "o", "0")
            .case_change(CaseChange::UpperCase);
        assert_eq!(
            value(characters),
            NewValue::Title("THE H0RR0R 0F IT".to_owned())
        );
        let regex = SearchReplace::regex(SearchField::Title, r"(\w+) of", r"\1 off")
            .case_change(CaseChange::UpperCase);
        assert_eq!(
            value(regex),
            NewValue::Title("The HORROR OFF it".to_owned())
        );
    }

    #[test]
    fn results_copy_into_other_fields() {
        let to_tags = |mode, split| {
            value(
                SearchReplace::regex(SearchField::Title, "Horror", "x, y")
                    .destination(SearchField::Tags, mode)
                    .split(split),
            )
        };
        let tags = |names: &[&str]| NewValue::Tags(names.iter().map(|&n| n.to_owned()).collect());
        assert_eq!(
            to_tags(WriteMode::Replace, true),
            tags(&["The x", "y of it"])
        );
        assert_eq!(
            to_tags(WriteMode::Append, true),
            tags(&["Horror", "Scary", "The x", "y of it"])
        );
        assert_eq!(
            to_tags(WriteMode::Prepend, false),
            tags(&["The x y of it", "Horror", "Scary"])
        );
        let publisher = SearchReplace::regex(SearchField::Tags, "^", "z")
            .destination(SearchField::Publisher, WriteMode::Append);
        assert_eq!(
            value(publisher),
            NewValue::Publisher("Ace,zHorror,zScary".to_owned())
        );
        let identifier = SearchReplace::regex(SearchField::Tags, "^", "z").destination(
            SearchField::Identifier("isbn".to_owned()),
            WriteMode::Prepend,
        );
        assert_eq!(
            value(identifier),
            NewValue::Identifier {
                kind: "isbn",
                value: "zHorrorzScary123".to_owned()
            }
        );
    }

    #[test]
    fn empty_fields_are_one_empty_value() {
        let mut empty = book();
        empty.tags.clear();
        empty.series = None;
        let search = SearchReplace::regex(SearchField::Tags, "^", "z")
            .destination(SearchField::Series, WriteMode::Append)
            .build()
            .expect("valid search");
        assert_eq!(
            search.new_value(&empty).expect("applies"),
            NewValue::Series("z".to_owned())
        );
        empty.series = Some(SeriesEntry {
            id: SeriesId::new(1),
            name: "Saga".to_owned(),
            index: 1.0,
        });
        assert_eq!(
            search.new_value(&empty).expect("applies"),
            NewValue::Series("Saga,z".to_owned())
        );
    }

    #[test]
    fn ratings_are_half_stars_rounded_down() {
        let rate = |text: &str| {
            let search = SearchReplace::regex(SearchField::Title, ".+", text)
                .destination(SearchField::Rating, WriteMode::Replace)
                .build()
                .expect("valid search");
            search.new_value(&book()).map(|value| match value {
                NewValue::Rating(rating) => rating.map(Rating::half_stars),
                other => panic!("expected a rating, got {other:?}"),
            })
        };
        assert_eq!(rate("8").ok(), Some(Some(8)));
        assert_eq!(rate("7").ok(), Some(Some(6)));
        assert_eq!(rate("1").ok(), Some(None));
        assert_eq!(rate("").ok(), Some(None));
        assert!(matches!(
            rate("12"),
            Err(SearchReplaceError::InvalidRating { .. })
        ));
        assert!(matches!(
            rate("4.0"),
            Err(SearchReplaceError::InvalidRating { .. })
        ));
    }

    #[test]
    fn replacements_use_python_escapes() {
        let replace = |pattern: &str, replacement: &str, text: &str| {
            SearchReplace::regex(SearchField::Title, pattern, replacement)
                .build()
                .and_then(|search| search.replace(text))
        };
        assert_eq!(
            replace("b", r"a\\b\tc\-d$1", "abc").ok().as_deref(),
            Some("aa\\b\tc\\-d$1c")
        );
        assert_eq!(
            replace("(?P<w>b)", r"\g<w>\g<1>\1\g<0>", "abc")
                .ok()
                .as_deref(),
            Some("abbbbc")
        );
        assert_eq!(
            replace("(b)(z)?", r"[\2]", "abc").ok().as_deref(),
            Some("a[]c")
        );
        assert_eq!(
            replace("b", r"\x41\101\u0042\0x", "abc").ok().as_deref(),
            Some("aAAB\0xc")
        );
        assert!(matches!(
            replace("b", r"\d", "abc"),
            Err(SearchReplaceError::Replacement(_))
        ));
        assert!(matches!(
            replace("b", "\\", "abc"),
            Err(SearchReplaceError::Replacement(_))
        ));
        assert!(matches!(
            replace("(b)", r"\2", "abc"),
            Err(SearchReplaceError::UnknownGroup(_))
        ));
        assert!(matches!(
            replace("(b)", r"\10", "abc"),
            Err(SearchReplaceError::UnknownGroup(_))
        ));
        assert!(matches!(
            replace("(b)", r"\g<x>", "abc"),
            Err(SearchReplaceError::UnknownGroup(_))
        ));
    }

    #[test]
    fn empty_matches_follow_python() {
        let replace = |pattern: &str, text: &str| {
            SearchReplace::regex(SearchField::Title, pattern, "-")
                .build()
                .and_then(|search| search.replace(text))
                .ok()
        };
        assert_eq!(replace("a*", "aaa").as_deref(), Some("--"));
        assert_eq!(replace(".*", "Dune").as_deref(), Some("--"));
        assert_eq!(replace("^", "").as_deref(), Some("-"));
        assert_eq!(replace("(?<=a)b", "abc").as_deref(), Some("a-c"));
    }

    #[test]
    fn settings_are_checked() {
        let error = |search: SearchReplaceBuilder| search.build().err();
        assert!(matches!(
            error(SearchReplace::characters(SearchField::Title, "", "x")),
            Some(SearchReplaceError::EmptySearch)
        ));
        assert!(matches!(
            error(SearchReplace::regex(SearchField::Title, "(", "x")),
            Some(SearchReplaceError::Pattern(_))
        ));
        assert!(matches!(
            error(
                SearchReplace::characters(SearchField::Title, "a", "b")
                    .destination(SearchField::Tags, WriteMode::Replace)
            ),
            Some(SearchReplaceError::DestinationNeedsRegex)
        ));
        assert!(matches!(
            error(SearchReplace::regex(SearchField::Rating, "a", "b")),
            Some(SearchReplaceError::NotSearchable(SearchField::Rating))
        ));
        assert!(matches!(
            error(
                SearchReplace::regex(SearchField::Title, "a", "b")
                    .destination(SearchField::Identifiers, WriteMode::Replace)
            ),
            Some(SearchReplaceError::NotWritable(SearchField::Identifiers))
        ));
        assert!(matches!(
            error(
                SearchReplace::regex(SearchField::Title, "a", "b")
                    .destination(SearchField::Rating, WriteMode::Append)
            ),
            Some(SearchReplaceError::RatingNeedsReplace)
        ));
        assert!(matches!(
            error(SearchReplace::regex(
                SearchField::Identifier(" ".to_owned()),
                "a",
                "b"
            )),
            Some(SearchReplaceError::EmptyIdentifierType)
        ));
        // The character search is escaped: `(` is just a character.
        let literal = SearchReplace::characters(SearchField::Title, "(", "x").build();
        assert_eq!(
            literal.and_then(|s| s.replace("a(b")).ok().as_deref(),
            Some("axb")
        );
    }
}
