//! The metadata Calibre reads from an FB2 description.

use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::tree::{Document, Element, Node};
use crate::values::{check_isbn, collapse, language_code, split_authors};
use crate::{BookMetadata, ReadContext, Series};

/// The sections searched for authors, in Calibre's order: later ones only if an earlier one
/// gave none.
const AUTHOR_SECTIONS: [&str; 3] = ["title-info", "src-title-info", "document-info"];

/// The fields Calibre reads from `document`.
pub(super) fn read(document: &Document, context: &ReadContext) -> BookMetadata {
    let Some((description, _)) = &document.description else {
        return BookMetadata::default();
    };
    let sections = Sections {
        description,
        namespace: &document.namespace,
    };
    let mut metadata = BookMetadata {
        title: sections.title(),
        authors: sections.authors(),
        tags: sections.tags(),
        series: sections.series(),
        comments: sections.comments(),
        ..BookMetadata::default()
    };
    metadata.publisher = sections
        .first_text_in("publish-info", "publisher")
        .map(collapse)
        .filter(|publisher| !publisher.is_empty());
    metadata.published = sections
        .first_text_in("publish-info", "year")
        .and_then(|year| published(year, context.today));
    if let Some(isbn) = sections
        .first_text_in("publish-info", "isbn")
        .and_then(isbn)
    {
        metadata.identifiers.insert("isbn".to_owned(), isbn);
    }
    metadata.languages = sections
        .first_text_in("title-info", "lang")
        .and_then(language_code)
        .filter(|code| code != "und")
        .into_iter()
        .collect();
    metadata
}

/// The description's sections and the namespace their elements are in.
struct Sections<'doc> {
    description: &'doc Element,
    namespace: &'doc str,
}

impl<'doc> Sections<'doc> {
    /// The sections named `local`, in order.
    fn of(&self, local: &'doc str) -> impl Iterator<Item = &'doc Element> + use<'doc, '_> {
        self.children(self.description, local)
    }

    /// The children of `parent` named `local` in the FB2 namespace.
    fn children(
        &self,
        parent: &'doc Element,
        local: &'doc str,
    ) -> impl Iterator<Item = &'doc Element> + use<'doc, '_> {
        parent
            .elements()
            .filter(move |child| child.is(self.namespace, local))
    }

    /// `normalize-space(//fb:SECTION/fb:FIELD/text())`: the first text node of the `field`
    /// elements of the `section` sections.
    fn first_text_in(&self, section: &'doc str, field: &'doc str) -> Option<&'doc str> {
        first_text(self.of(section), self, field)
    }

    /// The first text of a book title in a title, publication or source title section, in
    /// document order.
    fn title(&self) -> Option<String> {
        let text = self
            .description
            .elements()
            .filter(|section| {
                ["title-info", "publish-info", "src-title-info"]
                    .iter()
                    .any(|local| section.is(self.namespace, local))
            })
            .find_map(|section| first_text(std::iter::once(section), self, "book-title"))?;
        Some(collapse(text)).filter(|title| !title.is_empty())
    }

    /// The authors of the first section that names some. As in Calibre, a section counts as
    /// naming some only if its last author has a name.
    fn authors(&self) -> Vec<String> {
        let mut authors = Vec::new();
        let mut last = String::new();
        for section in AUTHOR_SECTIONS {
            for author in self
                .of(section)
                .flat_map(|info| self.children(info, "author"))
            {
                last = self.author_name(author);
                if !last.is_empty() {
                    authors.extend(split_authors(&last));
                }
            }
            if !last.is_empty() {
                break;
            }
        }
        authors
    }

    /// First, middle and last name joined, or else the nickname.
    fn author_name(&self, author: &'doc Element) -> String {
        let part = |field| {
            first_text(std::iter::once(author), self, field).map_or_else(String::new, collapse)
        };
        let parts = [part("first-name"), part("middle-name"), part("last-name")];
        let name = parts
            .iter()
            .filter(|part| !part.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        if name.is_empty() {
            part("nickname")
        } else {
            name
        }
    }

    /// Every genre text of the title section, else of the source title section, split on
    /// commas.
    fn tags(&self) -> Vec<String> {
        let genres = |section| {
            self.of(section)
                .flat_map(|info| self.children(info, "genre"))
                .flat_map(Element::texts)
                .collect::<Vec<_>>()
        };
        let mut texts = genres("title-info");
        if texts.is_empty() {
            texts = genres("src-title-info");
        }
        texts
            .iter()
            .flat_map(|text| text.split(','))
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// The first sequence of a title or publication section, in document order.
    fn series(&self) -> Option<Series> {
        let sequence = self
            .description
            .elements()
            .filter(|section| {
                section.is(self.namespace, "title-info")
                    || section.is(self.namespace, "publish-info")
            })
            .find_map(|section| self.children(section, "sequence").next())?;
        let name = collapse(sequence.attribute("name")?);
        if name.is_empty() {
            return None;
        }
        let index = sequence
            .attribute("number")
            .and_then(series_index)
            .unwrap_or(1.0);
        Some(Series { name, index })
    }

    /// All the text of the first annotation of the title section, else of the source title
    /// section, with the text after it, trimmed.
    fn comments(&self) -> Option<String> {
        let (section, annotation) = ["title-info", "src-title-info"].iter().find_map(|local| {
            self.of(local).find_map(|section| {
                self.children(section, "annotation")
                    .next()
                    .map(|annotation| (section, annotation))
            })
        })?;
        let mut text = String::new();
        annotation.text_content(&mut text);
        // Calibre's text serialization includes the text that follows the element.
        let position = section.children.iter().position(
            |child| matches!(child, Node::Element(element) if std::ptr::eq(element, annotation)),
        );
        if let Some(Node::Text(tail)) = position.and_then(|at| section.children.get(at + 1)) {
            text.push_str(tail);
        }
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// The first text node of the `field` children of `parents`.
fn first_text<'doc>(
    parents: impl Iterator<Item = &'doc Element>,
    sections: &Sections<'doc>,
    field: &'doc str,
) -> Option<&'doc str> {
    parents
        .flat_map(|parent| sections.children(parent, field))
        .find_map(Element::first_text)
}

/// A sequence number as Calibre reads it: the first two words joined by a dot (so `1 2` is
/// 1.2), as a finite number.
fn series_index(number: &str) -> Option<f64> {
    let joined = number
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(".");
    joined.parse::<f64>().ok().filter(|index| index.is_finite())
}

/// The ISBN up to the first comma, if its check digit is right, as written.
fn isbn(text: &str) -> Option<String> {
    let text = collapse(text);
    let isbn = text.split(',').next().unwrap_or_default().trim();
    check_isbn(isbn).map(|_| isbn.to_owned())
}

/// A publication year as Calibre reads it: an `XPath` number that is a whole year, on the 15th
/// of `today`'s month, at midnight UTC.
fn published(text: &str, today: Date) -> Option<jiff::Timestamp> {
    let year = xpath_number(text.trim())?;
    if year.fract() != 0.0 || !(1.0..=9999.0).contains(&year) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a whole number in 1..=9999"
    )]
    let year = year as i16;
    let date = Date::new(year, today.month(), 15).ok()?;
    TimeZone::UTC
        .to_timestamp(date.to_datetime(jiff::civil::Time::midnight()))
        .ok()
}

/// `XPath`'s `number()`: an optional minus, digits with at most one decimal point, nothing else.
fn xpath_number(text: &str) -> Option<f64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let valid = !digits.is_empty()
        && digits != "."
        && digits
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        && digits.bytes().filter(|&byte| byte == b'.').count() <= 1;
    valid.then(|| text.parse().ok()).flatten()
}
