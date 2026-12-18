//! Reading MOBI metadata the way Calibre's `EXTHHeader` does.

use std::sync::LazyLock;

use regex::Regex;

use super::book::{ExthRecord, Header};
use super::text::{self, Codec, locale_language, remove_controls, remove_noncharacters};
use crate::entities::replace_entities;
use crate::values::{check_isbn, collapse, language_code};
use crate::{BookMetadata, ReadContext};
use loreforge_core::dates::parse_date;

/// EXTH record types Calibre reads.
mod kind {
    pub(super) const AUTHOR: u32 = 100;
    pub(super) const PUBLISHER: u32 = 101;
    pub(super) const DESCRIPTION: u32 = 103;
    pub(super) const ISBN: u32 = 104;
    pub(super) const SUBJECT: u32 = 105;
    pub(super) const PUBLISHED: u32 = 106;
    pub(super) const SOURCE: u32 = 112;
    pub(super) const ASIN: u32 = 113;
    pub(super) const DOCUMENT_TYPE: u32 = 501;
    pub(super) const TITLE: u32 = 503;
    pub(super) const LANGUAGE: u32 = 524;
}

/// "Last, First" author names, which Calibre turns around.
static INVERTED_NAME: LazyLock<Regex> = LazyLock::new(|| {
    // A literal pattern known to compile; `LazyLock` builds it once on first use.
    Regex::new(r"^([^,]+?)\s*,\s+([^,]+)$").expect("valid regular expression")
});

/// The metadata in record 0 of a MOBI book.
pub(crate) fn read(header: &Header<'_>, context: &ReadContext) -> BookMetadata {
    let header_title = header.title.map(|title| header.codec.decode(title));
    let Some(records) = &header.exth else {
        // Without an EXTH block Calibre reports only the header's title, as stored.
        return BookMetadata {
            title: header_title
                .map(|title| collapse(&title))
                .filter(|title| !title.is_empty() && title != "Unknown"),
            ..BookMetadata::default()
        };
    };
    let mut reading = Reading {
        codec: header.codec,
        title: header_title,
        metadata: BookMetadata::default(),
    };
    for record in records {
        reading.record(record, context);
    }
    let Reading {
        title,
        mut metadata,
        ..
    } = reading;
    metadata.title = title
        .map(|mut title| {
            remove_controls(&mut title);
            remove_noncharacters(&mut title);
            collapse(&replace_entities(&title))
        })
        .filter(|title| !title.is_empty());
    metadata.author_sort = metadata.author_sort.as_deref().map(collapse);
    metadata.authors.retain(|author| !author.is_empty());
    metadata.tags.retain(|tag| !tag.is_empty());
    if metadata.languages.is_empty() {
        metadata
            .languages
            .extend(language_code(locale_language(header.locale)));
    }
    metadata.languages.retain(|language| language != "und");
    metadata
}

/// The state of reading the EXTH records in order: later records override earlier ones.
struct Reading {
    codec: Codec,
    /// The title before Calibre's final clean-up.
    title: Option<String>,
    metadata: BookMetadata,
}

impl Reading {
    /// Apply one EXTH record.
    fn record(&mut self, record: &ExthRecord<'_>, context: &ReadContext) {
        let field = || text::field(self.codec, record.content);
        let metadata = &mut self.metadata;
        match record.kind {
            kind::AUTHOR => {
                let name = field();
                match INVERTED_NAME.captures(&name) {
                    Some(parts) => {
                        metadata
                            .authors
                            .push(format!("{} {}", &parts[2], &parts[1]));
                        // Every inverted name adds to the author sort.
                        match &mut metadata.author_sort {
                            Some(sort) => {
                                sort.push_str(" & ");
                                sort.push_str(&name);
                            }
                            None => metadata.author_sort = Some(name),
                        }
                    }
                    None => metadata.authors.push(name),
                }
            }
            kind::PUBLISHER => metadata.publisher = Some(field()).filter(|name| name != "Unknown"),
            kind::DESCRIPTION => metadata.comments = Some(field()),
            kind::ISBN => {
                if let Some(isbn) = check_isbn(&field().replace('-', "")) {
                    metadata.identifiers.insert("isbn".to_owned(), isbn);
                }
            }
            kind::SUBJECT => {
                let mut subjects = self.codec.decode(record.content);
                remove_controls(&mut subjects);
                remove_noncharacters(&mut subjects);
                metadata
                    .tags
                    .extend(subjects.split(';').map(|tag| tag.trim().to_owned()));
                dedupe(&mut metadata.tags);
            }
            kind::PUBLISHED => {
                let mut date = self.codec.decode(record.content);
                remove_controls(&mut date);
                if let Some(published) = parse_date(&date, &context.time_zone, context.today) {
                    metadata.published = Some(published);
                }
            }
            kind::SOURCE => {
                let source = self.codec.decode(record.content);
                let source = source.trim();
                let isbn = source
                    .get(..9)
                    .filter(|prefix| prefix.eq_ignore_ascii_case("urn:isbn:"))
                    .and_then(|_| check_isbn(&source[9..]));
                if let Some(isbn) = isbn {
                    metadata
                        .identifiers
                        .entry("isbn".to_owned())
                        .or_insert(isbn);
                }
            }
            kind::ASIN if record.content.is_ascii() => {
                // Calibre's identifier clean-up: trimmed, commas become `|`.
                let asin = String::from_utf8_lossy(record.content)
                    .trim()
                    .replace(',', "|");
                if asin.is_empty() {
                    metadata.identifiers.remove("mobi-asin");
                } else {
                    metadata.identifiers.insert("mobi-asin".to_owned(), asin);
                }
            }
            kind::DOCUMENT_TYPE if record.content == b"EBSP" => {
                metadata.tags.push("Sample Book".to_owned());
            }
            kind::TITLE => {
                let mut title = self.codec.decode(record.content);
                remove_controls(&mut title);
                self.title = Some(title);
            }
            kind::LANGUAGE => {
                if let Some(language) = language_code(&self.codec.decode(record.content)) {
                    metadata.languages = vec![language];
                }
            }
            _ => {}
        }
    }
}

/// Remove repeated values, keeping each one's first occurrence, as Calibre's `uniq` does.
fn dedupe(values: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::with_capacity(values.len());
    // `retain` visits in order; `insert` returns false for a value already seen. The clone
    // is needed because the set must own its keys while `values` is being changed.
    values.retain(|value| seen.insert(value.clone()));
}
