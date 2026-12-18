//! The parts of an FB2 document that hold metadata: the root element and its `<description>`,
//! parsed into a small tree, with the description's place in the text so that it can be
//! replaced without touching the (often large) book body.

use std::ops::Range;

use quick_xml::NsReader;
use quick_xml::events::Event;

use crate::FormatError;
pub(crate) use crate::tree::{Element, Node};
use crate::tree::{bound, element, invalid, position, read_children};

/// How errors name the document.
const DOCUMENT: &str = "the FB2 document";

/// The `FictionBook` 2.0 namespace, which Calibre assumes when the root has none.
pub(crate) const FB2_NAMESPACE: &str = "http://www.gribuser.ru/xml/fictionbook/2.0";

/// An FB2 document's root and description.
#[derive(Debug)]
pub(crate) struct Document {
    /// The namespace FB2 elements are in: the root's, or `FictionBook` 2.0.
    pub(crate) namespace: String,
    /// The prefix the root element is written with, for new elements.
    pub(crate) prefix: Option<String>,
    /// Where the root's start tag ends.
    pub(crate) root_content_start: usize,
    /// The first description directly inside the root, and its place in the text.
    pub(crate) description: Option<(Element, Range<usize>)>,
}

/// Parse the root and first top-level description of `text`. The rest of the document is
/// skipped without building anything.
///
/// # Errors
///
/// [`FormatError::Xml`] if the document is not well formed up to the end of the root.
pub(crate) fn parse(text: &str) -> Result<Document, FormatError> {
    let mut reader = NsReader::from_str(text);
    let mut document = Document {
        namespace: FB2_NAMESPACE.to_owned(),
        prefix: None,
        root_content_start: 0,
        description: None,
    };
    let mut root_seen = false;
    loop {
        let before = position(&reader);
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| invalid(DOCUMENT, error.to_string()))?;
        let namespace = bound(&resolved);
        // Whether the element has no content (`<a/>`); the match below takes `event` apart.
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) if !root_seen => {
                root_seen = true;
                if let Some(namespace) = namespace.filter(|namespace| !namespace.is_empty()) {
                    document.namespace = namespace;
                }
                document.prefix = tag.name().prefix().map(|prefix| prefix.as_ref().to_owned());
                document.root_content_start = position(&reader);
                if is_empty {
                    return Ok(document);
                }
            }
            Event::Start(tag) => {
                let mut candidate = element(&tag, namespace, DOCUMENT)?;
                let repaired = candidate.attribute("xmlns") == Some("");
                if is_description(&mut candidate, &document.namespace) {
                    let adopt = repaired.then_some(document.namespace.as_str());
                    read_children(&mut reader, &mut candidate, adopt, 1, DOCUMENT)?;
                    let end = position(&reader);
                    document.description = Some((candidate, before..end));
                    // Nothing after the description is needed.
                    return Ok(document);
                }
                // Skip the element and everything in it.
                reader
                    .read_to_end(tag.name())
                    .map_err(|error| invalid(DOCUMENT, error.to_string()))?;
            }
            Event::Empty(tag) => {
                let mut candidate = element(&tag, namespace, DOCUMENT)?;
                if is_description(&mut candidate, &document.namespace) {
                    let end = position(&reader);
                    document.description = Some((candidate, before..end));
                    return Ok(document);
                }
            }
            Event::End(_) | Event::Eof => {
                return if root_seen {
                    Ok(document)
                } else {
                    Err(invalid(DOCUMENT, "no root element".to_owned()))
                };
            }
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

/// Whether `candidate`, a child of the root, is the FB2 description. One written
/// `<description xmlns="">` is repaired into the FB2 namespace, as Calibre does.
fn is_description(candidate: &mut Element, namespace: &str) -> bool {
    if candidate.local != "description" {
        return false;
    }
    if candidate.namespace.is_none() && candidate.attribute("xmlns") == Some("") {
        candidate.namespace = Some(namespace.to_owned());
    }
    candidate.namespace.as_deref() == Some(namespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_are_found_and_written_back() -> Result<(), FormatError> {
        let text = r#"<?xml version="1.0"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><book-title>A &amp; B<!--c--> C</book-title><sequence name="S &quot;x&quot;" number="2"/></title-info></description><body><p>x</p></body></FictionBook>"#;

        let document = parse(text)?;

        assert_eq!(document.namespace, FB2_NAMESPACE);
        assert_eq!(document.prefix, None);
        let (description, range) = document.description.expect("description");
        let title_info = description.elements().next().expect("title-info");
        let title = title_info.elements().next().expect("book-title");
        assert!(title.is(FB2_NAMESPACE, "book-title"));
        assert_eq!(title.first_text(), Some("A & B"));
        assert_eq!(title.texts().collect::<Vec<_>>(), ["A & B", " C"]);
        let mut written = String::new();
        description.write_to(&mut written);
        assert_eq!(written, text[range]);
        Ok(())
    }

    #[test]
    fn prefixed_and_repaired_namespaces_resolve() -> Result<(), FormatError> {
        let prefixed = r#"<fb:FictionBook xmlns:fb="urn:x"><fb:description><fb:title-info/></fb:description></fb:FictionBook>"#;
        let document = parse(prefixed)?;
        assert_eq!(document.namespace, "urn:x");
        assert_eq!(document.prefix.as_deref(), Some("fb"));
        let (description, _) = document.description.expect("description");
        assert!(description.is("urn:x", "description"));

        let repaired = r#"<FictionBook xmlns="urn:y"><description xmlns=""><title-info/></description></FictionBook>"#;
        let (description, _) = parse(repaired)?.description.expect("description");
        assert!(description.is("urn:y", "description"));
        assert!(
            description
                .elements()
                .all(|child| child.is("urn:y", "title-info"))
        );
        assert!(parse("<a><b></a>").is_err());
        Ok(())
    }
}
