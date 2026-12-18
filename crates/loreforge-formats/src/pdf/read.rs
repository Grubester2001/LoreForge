//! Reading a PDF's metadata the way Calibre 9.20's `ebook-meta` does: the document information
//! dictionary as `pdfinfo` prints it, merged with the XMP packet.

use std::collections::BTreeMap;

use jiff::Timestamp;

use super::file::PdfFile;
use super::object::Object;
use super::text;
use super::xmp::{self, XmpFields, check_doi};
use crate::values::{check_isbn, split_authors};
use crate::{BookMetadata, FormatError, ReadContext};

/// The information dictionary's text entries Calibre looks at, in the order `pdfinfo` prints
/// them (the order identifiers are searched in).
const INFO_KEYS: [&str; 6] = [
    "Title", "Subject", "Keywords", "Author", "Creator", "Producer",
];

/// The document information dictionary as `pdfinfo` shows it.
#[derive(Debug, Default)]
struct Info {
    /// Non-empty text values by key, cleaned as Calibre shows them.
    values: BTreeMap<&'static str, String>,
    /// `/ModDate`.
    modified: Option<Timestamp>,
}

/// Read the metadata of an open PDF.
pub(super) fn read(pdf: &mut PdfFile, context: &ReadContext) -> Result<BookMetadata, FormatError> {
    let info = info(pdf, context)?;
    let from_info = from_info(&info);
    let mut metadata = match xmp_document(pdf) {
        Some(document) => consolidate(from_info, xmp::read(&document, context), &info),
        None => from_info,
    };
    for (scheme, check) in [
        ("doi", check_doi as fn(&str) -> Option<String>),
        ("isbn", check_isbn),
    ] {
        if metadata.identifiers.contains_key(scheme) {
            continue;
        }
        let found = INFO_KEYS
            .iter()
            .filter_map(|key| info.values.get(key))
            .find_map(|value| check(value));
        if let Some(value) = found {
            metadata.identifiers.insert(scheme.to_owned(), value);
        }
    }
    Ok(metadata)
}

/// The information dictionary's text entries.
fn info(pdf: &mut PdfFile, context: &ReadContext) -> Result<Info, FormatError> {
    let Some(reference) = pdf.trailer().get(b"Info").cloned() else {
        return Ok(Info::default());
    };
    let Some(dictionary) = pdf.dictionary(&reference)? else {
        return Ok(Info::default());
    };
    let mut info = Info::default();
    for key in INFO_KEYS {
        let Some(Object::String(bytes)) = dictionary.get(key.as_bytes()) else {
            continue;
        };
        let cleaned = clean(&text::decode(bytes));
        if !cleaned.is_empty() {
            info.values.insert(key, cleaned);
        }
    }
    info.modified = dictionary
        .get(b"ModDate")
        .and_then(Object::as_string)
        .and_then(|bytes| text::parse_date(&text::decode(bytes), &context.time_zone));
    Ok(info)
}

/// An information value as Calibre reports it: line breaks become `?`, other control
/// characters except tab are dropped, and the ends are trimmed (inner spacing is kept).
fn clean(value: &str) -> String {
    value
        .chars()
        .filter_map(|c| match c {
            '\r' | '\n' => Some('?'),
            '\t' => Some(c),
            _ if u32::from(c) < 0x20 => None,
            _ => Some(c),
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// What Calibre takes from the information dictionary alone: title, authors, keywords as tags
/// (an ISBN among them becomes the ISBN), and the subject as the first tag.
fn from_info(info: &Info) -> BookMetadata {
    let mut metadata = BookMetadata {
        title: info.values.get("Title").cloned(),
        authors: info
            .values
            .get("Author")
            .map_or_default(|authors| split_authors(authors).collect()),
        ..BookMetadata::default()
    };
    if let Some(keywords) = info.values.get("Keywords") {
        let mut tags: Vec<String> = keywords
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(str::to_owned)
            .collect();
        if let Some(isbn) = tags.iter().find_map(|tag| check_isbn(tag)) {
            tags.retain(|tag| check_isbn(tag).as_deref() != Some(isbn.as_str()));
            metadata.identifiers.insert("isbn".to_owned(), isbn);
        }
        metadata.tags = tags;
    }
    if let Some(subject) = info.values.get("Subject") {
        metadata.tags.insert(0, subject.clone());
    }
    metadata
}

/// The XMP packet the catalog's `/Metadata` points to, if it is there and well-formed.
fn xmp_document(pdf: &mut PdfFile) -> Option<xmp::Node> {
    let root = pdf.trailer().get(b"Root").cloned()?;
    let catalog = pdf.dictionary(&root).ok()??;
    let id = catalog.get(b"Metadata")?.as_reference()?;
    let stream = pdf.stream(id).ok()?;
    xmp::parse(&stream.data)
}

/// Merge the XMP fields into the information dictionary's, as Calibre's
/// `consolidate_metadata` does: XMP wins, except that title, authors and tags come from the
/// information dictionary when its `/ModDate` is newer than the XMP's metadata date, and
/// authors and tags fall back to it when the XMP has none.
fn consolidate(from_info: BookMetadata, xmp: XmpFields, info: &Info) -> BookMetadata {
    let XmpFields {
        metadata: from_xmp,
        metadata_date,
    } = xmp;
    let prefer_info =
        matches!((info.modified, metadata_date), (Some(info), Some(xmp)) if info > xmp);
    let has_xmp_title = from_xmp.title.is_some();
    let has_xmp_authors = !from_xmp.authors.is_empty();
    let mut merged = BookMetadata {
        title: if prefer_info {
            from_info.title
        } else {
            from_xmp.title.or(from_info.title)
        },
        // Sorts travel with the title and authors they belong to.
        title_sort: if has_xmp_title {
            from_xmp.title_sort
        } else {
            None
        },
        author_sort: if has_xmp_authors {
            from_xmp.author_sort
        } else {
            None
        },
        authors: Vec::new(),
        tags: Vec::new(),
        series: from_xmp.series,
        publisher: from_xmp.publisher,
        published: from_xmp.published,
        languages: if from_xmp.languages == ["und"] {
            Vec::new()
        } else {
            from_xmp.languages
        },
        identifiers: from_xmp.identifiers,
        comments: from_xmp.comments,
        rating: from_xmp.rating,
    };
    if prefer_info || !has_xmp_authors {
        merged.authors = from_info.authors;
    } else {
        merged.authors = from_xmp.authors;
    }
    merged.tags = if prefer_info || from_xmp.tags.is_empty() {
        from_info.tags
    } else {
        from_xmp.tags
    };
    merged
}
