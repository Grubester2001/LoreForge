//! Reading metadata from a parsed package, following what Calibre 9.20's `ebook-meta` reports
//! for the same document (each rule was probed with crafted EPUB files).

use std::collections::{HashMap, HashSet};

use jiff::tz::TimeZone;
use loreforge_core::library::model::Rating;

use super::ReadContext;
use super::dates::parse_date;
use super::tree::{Element, Package};
use crate::{BookMetadata, Series};

/// Identifier schemes that name the file itself rather than the book.
const FILE_SCHEMES: [&str; 2] = ["uuid", "calibre"];

/// EPUB 3 `refines` metadata: target id to `(property, value)` pairs in document order.
pub(super) struct Refines<'pkg>(HashMap<&'pkg str, Vec<(&'pkg str, &'pkg str)>>);

impl<'pkg> Refines<'pkg> {
    /// Collect the refinements of an EPUB 3 package; EPUB 2 packages have none.
    pub(super) fn of(package: &'pkg Package) -> Self {
        let mut map: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
        if package.version3 {
            for element in package.children.iter().filter(|element| element.is_meta()) {
                if let (Some(target), Some(property)) = (
                    element
                        .attr("refines")
                        .and_then(|target| target.strip_prefix('#')),
                    element.attr("property"),
                ) {
                    map.entry(target)
                        .or_default()
                        .push((property, element.text.trim()));
                }
            }
        }
        Self(map)
    }

    /// The first value of `property` refining `element`.
    pub(super) fn get(&self, element: &Element, property: &str) -> Option<&'pkg str> {
        self.0
            .get(element.attr("id")?)?
            .iter()
            .find(|(name, _)| *name == property)
            .map(|(_, value)| *value)
    }
}

/// Read every field Calibre reads from a package.
pub(super) fn read(package: &Package, context: &ReadContext) -> BookMetadata {
    let refines = Refines::of(package);
    let v3 = package.version3;
    let (title, title_sort) = titles(package, &refines);
    let (authors, author_sort) = authors(package, &refines);
    let mut metadata = BookMetadata {
        title,
        title_sort,
        authors,
        author_sort,
        series: series(package, &refines),
        published: published(package, context),
        rating: rating(package),
        ..BookMetadata::default()
    };
    let mut publishers = Vec::new();
    let mut descriptions = Vec::new();
    for element in &package.children {
        match element.local.as_str() {
            "subject" if element.is_dc("subject") => metadata.tags.extend(
                element
                    .text
                    .split(',')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .map(str::to_owned),
            ),
            "publisher" if element.is_dc("publisher") => publishers.push(collapse(&element.text)),
            "description" if element.is_dc("description") => {
                descriptions.push(element.text.trim().to_owned());
            }
            "language" if element.is_dc("language") => {
                metadata.languages.extend(language_code(&element.text));
            }
            "identifier" if element.is_dc("identifier") => {
                if let Some((scheme, value)) = identifier(element, v3) {
                    metadata.identifiers.insert(scheme, value);
                }
            }
            _ => {}
        }
    }
    publishers.retain(|publisher| !publisher.is_empty());
    descriptions.retain(|description| !description.is_empty());
    // EPUB 2: the last one wins; EPUB 3: the first publisher, and every description joined.
    metadata.publisher = if v3 {
        publishers.into_iter().next()
    } else {
        publishers.pop()
    };
    metadata.comments = if v3 {
        Some(descriptions.join("\n")).filter(|joined| !joined.is_empty())
    } else {
        descriptions.pop()
    };
    metadata
}

/// Whitespace runs collapsed to single spaces, ends trimmed.
fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn non_empty(text: Option<&str>) -> Option<String> {
    text.map(collapse).filter(|text| !text.is_empty())
}

/// The first value of the `<meta>` with key `key`.
fn meta<'pkg>(package: &'pkg Package, key: &str) -> Option<&'pkg str> {
    package
        .children
        .iter()
        .filter_map(Element::meta_entry)
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

/// Title and title sort. EPUB 3 joins a main title and its subtitle with ": ".
fn titles(package: &Package, refines: &Refines<'_>) -> (Option<String>, Option<String>) {
    let titles: Vec<&Element> = package
        .children
        .iter()
        .filter(|element| element.is_dc("title"))
        .collect();
    let typed = |kind: &str| {
        titles
            .iter()
            .copied()
            .find(|title| refines.get(title, "title-type") == Some(kind))
    };
    let main = typed("main").or_else(|| titles.first().copied());
    let mut title = non_empty(main.map(|main| main.text.as_str()));
    if package.version3
        && let (Some(main_title), Some(subtitle)) = (&mut title, typed("subtitle"))
    {
        let subtitle = collapse(&subtitle.text);
        if !subtitle.is_empty() {
            main_title.push_str(": ");
            main_title.push_str(&subtitle);
        }
    }
    let main_file_as = main.and_then(|main| refines.get(main, "file-as"));
    let sort = non_empty(main_file_as)
        .or_else(|| non_empty(meta(package, "calibre:title_sort")))
        .or_else(|| non_empty(main.and_then(|main| main.opf_attr("file-as"))));
    (title, sort)
}

/// The role of a creator: an EPUB 3 `role` refinement, else the `opf:role` attribute.
pub(super) fn creator_role<'pkg>(
    element: &'pkg Element,
    refines: &Refines<'pkg>,
) -> Option<&'pkg str> {
    refines
        .get(element, "role")
        .or_else(|| element.opf_attr("role"))
}

/// Whether a creator with this role counts as an author: exactly `aut`, or no role at all.
pub(super) fn is_author_role(role: Option<&str>) -> bool {
    matches!(role, None | Some("aut"))
}

/// Authors and author sort. Creators with another role are ignored, unless there are no
/// authors, in which case editors stand in. EPUB 3 takes creators without a role only when none
/// has the role `aut`; EPUB 2 takes both. A name holding `&` is several authors.
fn authors(package: &Package, refines: &Refines<'_>) -> (Vec<String>, Option<String>) {
    let creators: Vec<&Element> = package
        .children
        .iter()
        .filter(|element| element.is_dc("creator"))
        .collect();
    // `fn(..) -> bool` is a plain function pointer; closures that capture nothing coerce to it.
    let with_role = |wanted: fn(Option<&str>) -> bool| -> Vec<&Element> {
        creators
            .iter()
            .copied()
            .filter(|creator| wanted(creator_role(creator, refines)))
            .collect()
    };
    // EPUB 3 compares roles ignoring case; EPUB 2 wants them exact.
    let mut chosen = if package.version3 {
        let roled = with_role(|role| role.is_some_and(|role| role.eq_ignore_ascii_case("aut")));
        if roled.is_empty() {
            with_role(|role| role.is_none())
        } else {
            roled
        }
    } else {
        with_role(is_author_role)
    };
    if chosen.is_empty() {
        chosen = if package.version3 {
            // Only a `role` refinement makes an EPUB 3 editor, never the `opf:role` attribute.
            creators
                .iter()
                .copied()
                .filter(|creator| {
                    refines
                        .get(creator, "role")
                        .is_some_and(|role| role.eq_ignore_ascii_case("edt"))
                })
                .collect()
        } else {
            with_role(|role| role == Some("edt"))
        };
    }
    let file_as = |creator: &&Element| {
        non_empty(
            refines
                .get(creator, "file-as")
                .or_else(|| creator.opf_attr("file-as")),
        )
    };
    if package.version3 {
        // EPUB 3 drops a creator whose name and sort both repeat an earlier one.
        let mut seen = HashSet::with_capacity(chosen.len());
        chosen.retain(|creator| seen.insert((creator.text.trim(), file_as(creator))));
    }
    let authors = chosen
        .iter()
        .flat_map(|creator| creator.text.split('&'))
        .map(collapse)
        .filter(|name| !name.is_empty())
        .collect();
    // EPUB 2 keeps the whole sort on the first author; EPUB 3 has one per author.
    let sort = if package.version3 {
        let parts: Vec<String> = chosen.iter().filter_map(file_as).collect();
        Some(parts.join(" & ")).filter(|sort| !sort.is_empty())
    } else {
        chosen.first().and_then(file_as)
    };
    (authors, sort)
}

/// The series: an EPUB 3 collection of type `series`, else Calibre's `calibre:series` meta.
fn series(package: &Package, refines: &Refines<'_>) -> Option<Series> {
    let index = |text: Option<&str>| {
        text.and_then(|text| text.trim().parse::<f64>().ok())
            .filter(|index| index.is_finite())
            .unwrap_or(1.0)
    };
    if package.version3 {
        let collection = package.children.iter().find(|element| {
            element
                .meta_entry()
                .is_some_and(|(key, _)| key == "belongs-to-collection")
                && refines.get(element, "collection-type") == Some("series")
        });
        if let Some(collection) = collection {
            let name = collapse(&collection.text);
            return (!name.is_empty()).then(|| Series {
                name,
                index: index(refines.get(collection, "group-position")),
            });
        }
    }
    let name = non_empty(meta(package, "calibre:series"))?;
    Some(Series {
        name,
        index: index(meta(package, "calibre:series_index")),
    })
}

/// The publication date: EPUB 2 prefers a `publication` event, else the first date, and reads
/// dates without an offset as local time; EPUB 3 takes the first date, as UTC.
fn published(package: &Package, context: &ReadContext) -> Option<jiff::Timestamp> {
    let dates: Vec<&Element> = package
        .children
        .iter()
        .filter(|element| element.is_dc("date"))
        .collect();
    let chosen = if package.version3 {
        dates.first()
    } else {
        dates
            .iter()
            .find(|date| date.opf_attr("event") == Some("publication"))
            .or_else(|| dates.first())
    }?;
    let zone = if package.version3 {
        TimeZone::UTC
    } else {
        context.time_zone.clone()
    };
    parse_date(&chosen.text, &zone, context.today)
}

/// Calibre's half-star rating; zero or less means unrated, more than ten is capped.
fn rating(package: &Package) -> Option<Rating> {
    let value: f64 = meta(package, "calibre:rating")?.trim().parse().ok()?;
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

/// An ISO 639-2/3 code for a language tag such as `en-US`, `fr`, `deu` or `und`.
pub(super) fn language_code(tag: &str) -> Option<String> {
    let primary = tag.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    match primary.len() {
        2 => isolang::Language::from_639_1(&primary).map(|language| language.to_639_3().to_owned()),
        3 if primary == "und" => Some(primary),
        3 => isolang::Language::from_639_3(&primary).map(|language| language.to_639_3().to_owned()),
        _ => None,
    }
}

/// A `dc:identifier` as `(scheme, value)`, or `None` for one Calibre does not read as an
/// identifier (no scheme, or a scheme naming the file such as `uuid`).
///
/// EPUB 2 takes the scheme from `opf:scheme`. EPUB 3 also reads `scheme:value` and
/// `urn:scheme:value` text, and drops ISBNs whose check digit is wrong.
pub(super) fn identifier(element: &Element, v3: bool) -> Option<(String, String)> {
    let (scheme, value) = if let Some(scheme) = element.opf_attr("scheme") {
        (
            scheme.trim().to_ascii_lowercase(),
            element.text.trim().to_owned(),
        )
    } else if v3 {
        let text = element.text.trim();
        let text = match text.get(..4) {
            Some(prefix) if prefix.eq_ignore_ascii_case("urn:") => &text[4..],
            _ => text,
        };
        let (scheme, value) = text.split_once(':')?;
        let scheme = scheme.trim().to_ascii_lowercase();
        let value = value.trim();
        if scheme == "isbn" {
            let digits: String = value.chars().filter(|c| !matches!(c, '-' | ' ')).collect();
            (scheme, valid_isbn(&digits).then_some(digits)?)
        } else {
            (scheme, value.to_owned())
        }
    } else {
        return None;
    };
    (!scheme.is_empty() && !value.is_empty() && !FILE_SCHEMES.contains(&scheme.as_str()))
        .then_some((scheme, value))
}

/// Whether `isbn` (digits only, `X` allowed as an ISBN-10 check digit) has a valid check digit.
fn valid_isbn(isbn: &str) -> bool {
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
    }

    #[test]
    fn languages_become_three_letter_codes() {
        assert_eq!(language_code("en-US").as_deref(), Some("eng"));
        assert_eq!(language_code("EN").as_deref(), Some("eng"));
        assert_eq!(language_code("pt_BR").as_deref(), Some("por"));
        assert_eq!(language_code("deu").as_deref(), Some("deu"));
        assert_eq!(language_code("und").as_deref(), Some("und"));
        assert_eq!(language_code("xx-bogus"), None);
    }
}
