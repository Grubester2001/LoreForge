//! Reading metadata from a parsed package, following what Calibre 9.20's `ebook-meta` reports
//! for the same document (each rule was probed with crafted EPUB files).

use std::collections::{HashMap, HashSet};

use jiff::tz::TimeZone;
use loreforge_core::library::model::Rating;

use super::tree::{Element, Package};
use crate::values::{calibre_rating, collapse, language_code, split_authors, valid_isbn};
use crate::{BookMetadata, ReadContext, Series};
use loreforge_core::dates::parse_date;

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
    // EPUB 2: an ISBN written without a scheme, used when no identifier names its scheme as
    // ISBN.
    let mut bare_isbn = None;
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
                } else if !v3 && bare_isbn.is_none() && element.opf_attr("scheme").is_none() {
                    bare_isbn = isbn_without_scheme(&element.text);
                }
            }
            _ => {}
        }
    }
    if let Some(isbn) = bare_isbn {
        // `entry(...).or_insert` adds the ISBN only if the map has none yet.
        metadata
            .identifiers
            .entry("isbn".to_owned())
            .or_insert(isbn);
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
        .flat_map(|creator| split_authors(&creator.text))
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

/// The `calibre:rating` meta (see [`calibre_rating`]).
fn rating(package: &Package) -> Option<Rating> {
    calibre_rating(meta(package, "calibre:rating")?.trim().parse().ok()?)
}

/// The ISBN an EPUB 2 identifier without a scheme holds, as Calibre's OPF 2 reader finds it: the
/// text with an optional `urn:isbn:` prefix (any case), hyphens and spaces removed, if that is a
/// valid ISBN.
fn isbn_without_scheme(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text
        .get(..9)
        .filter(|prefix| prefix.eq_ignore_ascii_case("urn:isbn:"))
        .map_or(text, |_| &text[9..]);
    let digits: String = text
        .chars()
        .filter(|character| !matches!(character, '-' | ' '))
        .collect();
    valid_isbn(&digits).then_some(digits)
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
