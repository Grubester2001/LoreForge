//! Testing books against a parsed search expression.

use jiff::Timestamp;
use jiff::civil::Date;

use super::SearchContext;
use super::fields::Field;
use super::parse::{Comparison, Expr, Predicate, Term, TextTest};
use super::text::{contains_folded, equals_ignoring_case, lowercase};
use crate::library::model::{Book, CustomValue, Rating};

/// Calibre's placeholder date for "no date", which date comparisons treat as a real (very early)
/// date: `pubdate:<1940` matches books without a publication date.
const UNDEFINED_DATE: Date = jiff::civil::date(101, 1, 1);

impl Expr {
    /// Whether `book` matches.
    pub(super) fn matches(&self, book: &Book, context: &SearchContext) -> bool {
        match self {
            Self::And(operands) => operands.iter().all(|expr| expr.matches(book, context)),
            Self::Or(operands) => operands.iter().any(|expr| expr.matches(book, context)),
            Self::Not(operand) => !operand.matches(book, context),
            Self::Term(term) => term.matches(book, context),
        }
    }
}

impl Term {
    fn matches(&self, book: &Book, context: &SearchContext) -> bool {
        let predicate = &self.predicate;
        match &self.field {
            Field::All => all_text(book, predicate),
            Field::Title => text(Some(&book.title), predicate),
            Field::TitleSort => text(Some(&book.title_sort), predicate),
            Field::Authors => list(
                book.authors.iter().map(|author| author.name.as_str()),
                predicate,
            ),
            Field::AuthorSort => text(Some(&book.author_sort), predicate),
            Field::Tags => list(book.tags.iter().map(String::as_str), predicate),
            Field::Series => text(
                book.series.as_ref().map(|series| series.name.as_str()),
                predicate,
            ),
            Field::Publisher => text(book.publisher.as_deref(), predicate),
            Field::Comments => text(book.comments.as_deref(), predicate),
            Field::Uuid => text(book.uuid.map(|uuid| uuid.to_string()).as_deref(), predicate),
            Field::Languages => languages(&book.languages, predicate),
            Field::Formats => list(
                book.files.iter().map(|file| file.format.as_str()),
                predicate,
            ),
            Field::Identifiers => identifiers(book, predicate),
            Field::Isbn => text(book.identifiers.get("isbn").map(String::as_str), predicate),
            Field::Rating => stars(book.rating.map(Rating::half_stars), predicate),
            // Books outside a series keep Calibre's default index of 1.
            Field::SeriesIndex => number(
                Some(book.series.as_ref().map_or(1.0, |series| series.index)),
                predicate,
                parse_number,
            ),
            // Ids are far below 2^53, so the conversion is exact.
            #[expect(clippy::cast_precision_loss, reason = "row ids are far below 2^53")]
            Field::Id => number(Some(book.id.get() as f64), predicate, parse_number),
            #[expect(clippy::cast_precision_loss, reason = "file sizes are far below 2^53")]
            Field::Size => number(
                book.files
                    .iter()
                    .map(|file| file.size_bytes)
                    .max()
                    .map(|size| size as f64),
                predicate,
                parse_size,
            ),
            Field::Pubdate => date(
                Some(
                    book.published
                        .map_or(UNDEFINED_DATE, |time| context.date_of(time)),
                ),
                book.published.is_some(),
                predicate,
                context,
            ),
            Field::Added => timestamp(book.added, predicate, context),
            Field::LastModified => timestamp(book.last_modified, predicate, context),
            Field::Cover => match predicate.text {
                TextTest::HasValue(wanted) => book.has_cover == wanted,
                _ => false,
            },
            Field::Custom(label) => custom(book.custom.get(label), predicate, context),
        }
    }
}

/// An unprefixed term: any text field matches. `true` and `false` are plain words here.
fn all_text(book: &Book, predicate: &Predicate) -> bool {
    let words;
    let predicate = if let TextTest::HasValue(_) = predicate.text {
        words = Predicate {
            raw: predicate.raw.clone(),
            text: TextTest::Contains(predicate.raw.to_ascii_lowercase()),
            comparison: None,
        };
        &words
    } else {
        predicate
    };
    let single = [
        Some(book.title.as_str()),
        book.series.as_ref().map(|series| series.name.as_str()),
        book.publisher.as_deref(),
        book.comments.as_deref(),
    ];
    single
        .into_iter()
        .flatten()
        .any(|value| text_test(value, &predicate.text))
        || book
            .authors
            .iter()
            .any(|author| text_test(&author.name, &predicate.text))
        || book.tags.iter().any(|tag| text_test(tag, &predicate.text))
        || book
            .files
            .iter()
            .any(|file| text_test(&file.format, &predicate.text))
        || languages(&book.languages, predicate)
        || book.custom.values().any(|value| match value {
            CustomValue::Text(value) => text_test(value, &predicate.text),
            CustomValue::Texts(values) => {
                values.iter().any(|value| text_test(value, &predicate.text))
            }
            CustomValue::Series { name, .. } => text_test(name, &predicate.text),
            CustomValue::Int(_)
            | CustomValue::Float(_)
            | CustomValue::Bool(_)
            | CustomValue::Date(_)
            | CustomValue::Rating(_) => false,
        })
}

/// A single-valued text field.
fn text(value: Option<&str>, predicate: &Predicate) -> bool {
    let value = value.filter(|value| !value.is_empty());
    match &predicate.text {
        TextTest::HasValue(wanted) => value.is_some() == *wanted,
        test => value.is_some_and(|value| text_test(value, test)),
    }
}

/// A list field (tags, authors, formats): any item matches. A value ending in `.` also matches
/// the items below it in a hierarchy (`tags:fantasy.` matches `fantasy` and `fantasy.epic`).
fn list<'a>(items: impl Iterator<Item = &'a str> + Clone, predicate: &Predicate) -> bool {
    match &predicate.text {
        TextTest::HasValue(wanted) => items.clone().next().is_some() == *wanted,
        TextTest::Contains(needle) if needle.len() > 1 && needle.ends_with('.') => {
            let parent = &needle[..needle.len() - 1];
            items.into_iter().any(|item| {
                let item = super::text::fold(item);
                item == parent || item.starts_with(needle.as_str())
            })
        }
        test => items.into_iter().any(|item| text_test(item, test)),
    }
}

/// One text value against a text test (not [`TextTest::HasValue`], which needs the field).
fn text_test(value: &str, test: &TextTest) -> bool {
    match test {
        TextTest::Contains(needle) => contains_folded(value, needle),
        TextTest::Exact(needle) => equals_ignoring_case(value, needle),
        TextTest::Regex(regex) => regex.is_match(value),
        TextTest::OneOf(values) => values.contains(lowercase(value).as_ref()),
        TextTest::HasValue(wanted) => value.is_empty() != *wanted,
    }
}

/// Languages match by code (`eng`), two-letter code (`en`) or English name (`English`).
fn languages(codes: &[String], predicate: &Predicate) -> bool {
    if let TextTest::HasValue(wanted) = predicate.text {
        return codes.is_empty() != wanted;
    }
    codes.iter().any(|code| {
        let language = isolang::Language::from_639_3(code);
        let short = language.and_then(|language| language.to_639_1());
        let name = language.map(|language| language.to_name());
        [Some(code.as_str()), short, name]
            .into_iter()
            .flatten()
            .any(|form| text_test(form, &predicate.text))
    })
}

/// `identifiers:type:value` tests one identifier type; `identifiers:value` tests every value;
/// `identifiers:=type:value` asks for an exact value.
fn identifiers(book: &Book, predicate: &Predicate) -> bool {
    match &predicate.text {
        TextTest::HasValue(wanted) => book.identifiers.is_empty() != *wanted,
        TextTest::Exact(spec) => match spec.split_once(':') {
            Some((scheme, value)) => book
                .identifiers
                .get(scheme)
                .is_some_and(|stored| equals_ignoring_case(stored, value)),
            None => book
                .identifiers
                .values()
                .any(|stored| equals_ignoring_case(stored, spec)),
        },
        test => match predicate.raw.split_once(':') {
            Some((scheme, value)) => {
                let scheme = scheme.to_ascii_lowercase();
                book.identifiers
                    .get(&scheme)
                    .is_some_and(|stored| match test {
                        TextTest::Regex(_) => text_test(stored, test),
                        _ => contains_folded(stored, &super::text::fold(value)),
                    })
            }
            None => book
                .identifiers
                .values()
                .any(|stored| text_test(stored, test)),
        },
    }
}

/// A rating in stars; the stored value is in half-stars.
fn stars(half_stars: Option<u8>, predicate: &Predicate) -> bool {
    number(
        half_stars.map(|half| f64::from(half) / 2.0),
        predicate,
        |text| text.parse::<u8>().ok().map(f64::from),
    )
}

/// A numeric field; `parse` reads the number after the comparison operator.
fn number(value: Option<f64>, predicate: &Predicate, parse: fn(&str) -> Option<f64>) -> bool {
    if let TextTest::HasValue(wanted) = predicate.text {
        return value.is_some() == wanted;
    }
    let (Some(value), Some((comparison, wanted))) = (value, &predicate.comparison) else {
        return false;
    };
    let Some(wanted) = parse(wanted) else {
        return false;
    };
    // `partial_cmp` because floats are only partially ordered (NaN); stored values are never
    // NaN, so `None` simply means no match.
    value
        .partial_cmp(&wanted)
        .is_some_and(|ordering| comparison.accepts(ordering))
}

fn parse_number(text: &str) -> Option<f64> {
    text.parse().ok()
}

/// A size such as `512`, `1k`, `2.5M` or `1G` (powers of 1024, as Calibre uses).
fn parse_size(text: &str) -> Option<f64> {
    let multiplier = match text.chars().last()?.to_ascii_lowercase() {
        'k' => 1024.0,
        'm' => 1024.0 * 1024.0,
        'g' => 1024.0 * 1024.0 * 1024.0,
        _ => return parse_number(text),
    };
    parse_number(&text[..text.len() - 1]).map(|number| number * multiplier)
}

/// A timestamp field compared by calendar date in the local time zone.
fn timestamp(value: Option<Timestamp>, predicate: &Predicate, context: &SearchContext) -> bool {
    date(
        value.map(|time| context.date_of(time)),
        value.is_some(),
        predicate,
        context,
    )
}

/// A date field. `defined` says whether the book really has a date, for `true`/`false`.
fn date(
    value: Option<Date>,
    defined: bool,
    predicate: &Predicate,
    context: &SearchContext,
) -> bool {
    if let TextTest::HasValue(wanted) = predicate.text {
        return defined == wanted;
    }
    let (Some(value), Some((comparison, wanted))) = (value, &predicate.comparison) else {
        return false;
    };
    let Some((start, end)) = context.date_range(wanted) else {
        return false;
    };
    match comparison {
        Comparison::Equal => start <= value && value < end,
        Comparison::NotEqual => !(start <= value && value < end),
        Comparison::Greater => value >= end,
        Comparison::GreaterOrEqual => value >= start,
        Comparison::Less => value < start,
        Comparison::LessOrEqual => value < end,
    }
}

/// A custom column, tested according to the type of its value.
fn custom(value: Option<&CustomValue>, predicate: &Predicate, context: &SearchContext) -> bool {
    match value {
        None => matches!(predicate.text, TextTest::HasValue(false)),
        Some(CustomValue::Text(text_value)) => text(Some(text_value), predicate),
        Some(CustomValue::Texts(values)) => list(values.iter().map(String::as_str), predicate),
        Some(CustomValue::Series { name, .. }) => text(Some(name), predicate),
        Some(CustomValue::Int(number_value)) => {
            #[expect(
                clippy::cast_precision_loss,
                reason = "custom integers compare as floats"
            )]
            let as_float = *number_value as f64;
            number(Some(as_float), predicate, parse_number)
        }
        Some(CustomValue::Float(number_value)) => {
            number(Some(*number_value), predicate, parse_number)
        }
        Some(CustomValue::Rating(rating)) => stars(Some(rating.half_stars()), predicate),
        Some(CustomValue::Date(time)) => timestamp(Some(*time), predicate, context),
        // `true` means "has a value"; `yes` and `no` test the value itself.
        Some(CustomValue::Bool(flag)) => match predicate.text {
            TextTest::HasValue(wanted) => wanted,
            _ if predicate.raw.eq_ignore_ascii_case("yes") => *flag,
            _ if predicate.raw.eq_ignore_ascii_case("no") => !*flag,
            _ => false,
        },
    }
}

impl Comparison {
    /// Whether `value.cmp(wanted)` giving `ordering` satisfies this comparison.
    fn accepts(self, ordering: std::cmp::Ordering) -> bool {
        use std::cmp::Ordering::{Equal, Greater, Less};
        match self {
            Self::Equal => ordering == Equal,
            Self::NotEqual => ordering != Equal,
            Self::Greater => ordering == Greater,
            Self::GreaterOrEqual => ordering != Less,
            Self::Less => ordering == Less,
            Self::LessOrEqual => ordering != Greater,
        }
    }
}
