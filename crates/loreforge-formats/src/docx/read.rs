//! The metadata Calibre reads from a DOCX package.

use std::io::{Read, Seek};

use loreforge_core::library::sort::{author_sort, join_author_sorts};
use quick_xml::NsReader;
use quick_xml::events::Event;
use zip::ZipArchive;

use super::package::{Flavor, Parts, STYLES, part_text};
use super::{CP, DC, KEYWORD_SEPARATORS};
use crate::tree::{Element, bound, parse_root};
use crate::values::{collapse, language_code, split_authors};
use crate::{BookMetadata, FormatError};

/// The fields Calibre reads from the package `archive` with metadata `parts`.
///
/// # Errors
///
/// [`FormatError::Xml`] if a metadata part is malformed, [`FormatError::Zip`] or
/// [`FormatError::Io`] if one cannot be read.
pub(super) fn read<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    parts: &Parts,
) -> Result<BookMetadata, FormatError> {
    let mut metadata = BookMetadata::default();
    if let Some(core) = parts.core.as_deref()
        && let Some(text) = part_text(archive, core)?
    {
        read_core(
            &parse_root(&text, "the DOCX core properties")?.element,
            &mut metadata,
        );
    }
    if metadata.languages.is_empty()
        && let Some(styles) = part_text(archive, STYLES)?
    {
        metadata.languages = default_language(&styles, parts.flavor)
            .into_iter()
            .collect();
    }
    if let Some(app) = parts.app.as_deref()
        && let Some(text) = part_text(archive, app)?
    {
        let root = parse_root(&text, "the DOCX application properties")?.element;
        metadata.publisher = company(&root);
    }
    Ok(metadata)
}

/// The text of an element as Calibre takes it: its leading text, trimmed, if not empty.
fn trimmed_text(element: &Element) -> Option<&str> {
    element
        .leading_text()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Read the core properties `root`. Each field is looked for anywhere in the part, in document
/// order, as Calibre's `//dc:title` and the like do.
fn read_core(root: &Element, metadata: &mut BookMetadata) {
    let mut title_seen = false;
    let mut description = None;
    let mut subjects = Vec::new();
    let mut keywords = Vec::new();
    root.visit_descendants(&mut |element, parent| {
        if element.is(DC, "title") && !title_seen {
            // Only the first title counts, even if it is empty.
            title_seen = true;
            metadata.title = trimmed_text(element).map(collapse);
        } else if element.is(DC, "subject") {
            // Commas would split a subject into tags, so Calibre turns them into underscores.
            subjects.extend(trimmed_text(element).map(|subject| subject.replace(',', "_")));
        } else if element.is(CP, "keywords") {
            keywords.extend(
                trimmed_text(element)
                    .into_iter()
                    .flat_map(|text| text.split(KEYWORD_SEPARATORS))
                    .map(str::trim)
                    .filter(|keyword| !keyword.is_empty())
                    .map(str::to_owned),
            );
        } else if element.is(DC, "creator") {
            metadata
                .authors
                .extend(trimmed_text(element).into_iter().flat_map(split_authors));
        } else if element.is(DC, "description") && description.is_none() {
            description = Some((element, parent));
        } else if element.is(DC, "language") {
            metadata.languages.extend(
                trimmed_text(element)
                    .and_then(language_code)
                    .filter(|code| code != "und"),
            );
        }
    });
    subjects.append(&mut keywords);
    metadata.tags = subjects;
    if !metadata.authors.is_empty() {
        let sorts: Vec<_> = metadata
            .authors
            .iter()
            .map(|name| author_sort(name))
            .collect();
        metadata.author_sort = Some(join_author_sorts(sorts.iter().map(AsRef::as_ref)));
    }
    metadata.comments = description.and_then(|(element, parent)| {
        // Calibre takes all the text inside, and the text after the element too.
        let mut text = String::new();
        element.text_content(&mut text);
        text.push_str(parent.tail_of(element).unwrap_or_default());
        // Word writes carriage returns as `_x000d_`.
        let text = text.replace("_x000d_", "");
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    });
}

/// The publisher: the first `Company` element anywhere in the application properties, by
/// local name as Calibre looks for it.
fn company(root: &Element) -> Option<String> {
    let mut found = None;
    root.visit_descendants(&mut |element, _| {
        if found.is_none() && element.local == "Company" {
            found = Some(element);
        }
    });
    found
        .and_then(trimmed_text)
        .map(collapse)
        .filter(|publisher| !publisher.is_empty())
}

/// The first language Calibre recognises among the document defaults of the styles part
/// (`/w:styles/w:docDefaults/w:rPrDefault/w:rPr/w:lang/@w:val`). The part is read as a stream,
/// since it can be large and only its start matters.
fn default_language(styles: &str, flavor: Flavor) -> Option<String> {
    const PATH: [&str; 5] = ["styles", "docDefaults", "rPrDefault", "rPr", "lang"];
    let mut reader = NsReader::from_str(styles);
    // How many elements are open, and how many of them, from the root, follow `PATH`.
    let (mut depth, mut matched) = (0_usize, 0_usize);
    loop {
        let (resolved, event) = reader.read_resolved_event().ok()?;
        let in_namespace = bound(&resolved).as_deref() == Some(flavor.wordprocessing);
        // Whether the element has no content (`<a/>`); the match below takes `event` apart.
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let on_path = matched == depth
                    && depth < PATH.len()
                    && in_namespace
                    && tag.local_name().as_ref() == PATH[depth];
                if on_path && depth == PATH.len() - 1 {
                    let language = tag.attributes().flatten().find_map(|attribute| {
                        let (namespace, local) = reader.resolver().resolve_attribute(attribute.key);
                        (bound(&namespace).as_deref() == Some(flavor.wordprocessing)
                            && local.as_ref() == "val")
                            .then(|| {
                                attribute
                                    .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                    .ok()
                            })
                            .flatten()
                            .and_then(|value| language_code(&value))
                    });
                    if language.is_some() {
                        return language;
                    }
                }
                if !is_empty {
                    if on_path {
                        matched += 1;
                    }
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                matched = matched.min(depth);
            }
            Event::Eof => return None,
            Event::Text(_)
            | Event::CData(_)
            | Event::GeneralRef(_)
            | Event::Comment(_)
            | Event::Decl(_)
            | Event::PI(_)
            | Event::DocType(_) => {}
        }
    }
}
