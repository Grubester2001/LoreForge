//! The parts of an FB2 document that hold metadata: the root element and its `<description>`,
//! parsed into a small tree, with the description's place in the text so that it can be
//! replaced without touching the (often large) book body.

use std::ops::Range;

use quick_xml::NsReader;
use quick_xml::escape::resolve_html5_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;

use crate::FormatError;
use crate::xml::{predefined_entity, push_attribute, push_text};

/// The `FictionBook` 2.0 namespace, which Calibre assumes when the root has none.
pub(crate) const FB2_NAMESPACE: &str = "http://www.gribuser.ru/xml/fictionbook/2.0";
/// Deepest nesting accepted inside the description.
const MAX_DEPTH: usize = 256;

/// A node of the tree.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Node {
    /// An element.
    Element(Element),
    /// Character data (entities resolved, CDATA included), adjacent pieces merged.
    Text(String),
    /// A comment or processing instruction, kept as written.
    Other(String),
}

/// An element with its namespace resolved and its name as written.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Element {
    /// The namespace, if any.
    pub(crate) namespace: Option<String>,
    /// The name without prefix.
    pub(crate) local: String,
    /// The name as written, with prefix.
    pub(crate) name: String,
    /// Attributes as written (name with prefix) and their values.
    pub(crate) attributes: Vec<(String, String)>,
    /// Child nodes in order.
    pub(crate) children: Vec<Node>,
}

impl Element {
    /// A new element named `local` in namespace `namespace`, written with `prefix`.
    pub(crate) fn new(namespace: &str, prefix: Option<&str>, local: &str) -> Self {
        Self {
            namespace: Some(namespace.to_owned()),
            local: local.to_owned(),
            name: prefix.map_or_else(|| local.to_owned(), |prefix| format!("{prefix}:{local}")),
            attributes: Vec::new(),
            children: Vec::new(),
        }
    }

    /// Whether this is the element `local` in namespace `namespace`.
    pub(crate) fn is(&self, namespace: &str, local: &str) -> bool {
        self.local == local && self.namespace.as_deref() == Some(namespace)
    }

    /// The value of the attribute written as `name`.
    pub(crate) fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The child elements in order.
    pub(crate) fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|child| match child {
            Node::Element(element) => Some(element),
            Node::Text(_) | Node::Other(_) => None,
        })
    }

    /// The first text node directly inside, as `XPath`'s `text()[1]` finds it.
    pub(crate) fn first_text(&self) -> Option<&str> {
        self.children.iter().find_map(|child| match child {
            Node::Text(text) => Some(text.as_str()),
            Node::Element(_) | Node::Other(_) => None,
        })
    }

    /// Every text node directly inside, in order.
    pub(crate) fn texts(&self) -> impl Iterator<Item = &str> {
        self.children.iter().filter_map(|child| match child {
            Node::Text(text) => Some(text.as_str()),
            Node::Element(_) | Node::Other(_) => None,
        })
    }

    /// All the text inside, at any depth, as lxml's text serialization gives it.
    pub(crate) fn text_content(&self, out: &mut String) {
        for child in &self.children {
            match child {
                Node::Text(text) => out.push_str(text),
                Node::Element(element) => element.text_content(out),
                Node::Other(_) => {}
            }
        }
    }

    /// Append the element as XML.
    pub(crate) fn write_to(&self, out: &mut String) {
        out.push('<');
        out.push_str(&self.name);
        for (key, value) in &self.attributes {
            out.push(' ');
            out.push_str(key);
            out.push_str("=\"");
            push_attribute(out, value);
            out.push('"');
        }
        if self.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        for child in &self.children {
            match child {
                Node::Element(element) => element.write_to(out),
                Node::Text(text) => push_text(out, text),
                Node::Other(raw) => out.push_str(raw),
            }
        }
        out.push_str("</");
        out.push_str(&self.name);
        out.push('>');
    }
}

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

fn invalid(reason: String) -> FormatError {
    FormatError::Xml {
        document: "the FB2 document",
        reason,
    }
}

/// The namespace a resolved name is bound to.
fn bound(resolved: &ResolveResult<'_>) -> Option<String> {
    match resolved {
        ResolveResult::Bound(namespace) => Some(namespace.0.to_owned()),
        ResolveResult::Unbound | ResolveResult::Unknown(_) => None,
    }
}

/// An element from a start tag, without children.
fn element(tag: &BytesStart<'_>, namespace: Option<String>) -> Result<Element, FormatError> {
    let mut attributes = Vec::new();
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(|error| invalid(error.to_string()))?;
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|error| invalid(error.to_string()))?;
        attributes.push((attribute.key.as_ref().to_owned(), value.into_owned()));
    }
    Ok(Element {
        namespace,
        local: tag.local_name().as_ref().to_owned(),
        name: tag.name().as_ref().to_owned(),
        attributes,
        children: Vec::new(),
    })
}

/// Append text to `children`, merging it with text just before.
fn push_text_node(children: &mut Vec<Node>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(Node::Text(last)) = children.last_mut() {
        last.push_str(text);
    } else {
        children.push(Node::Text(text.to_owned()));
    }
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
        let before = usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX);
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| invalid(error.to_string()))?;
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
                document.root_content_start =
                    usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX);
                if is_empty {
                    return Ok(document);
                }
            }
            Event::Start(tag) => {
                let mut candidate = element(&tag, namespace)?;
                let repaired = candidate.attribute("xmlns") == Some("");
                if is_description(&mut candidate, &document.namespace) {
                    let adopt = repaired.then_some(document.namespace.as_str());
                    read_children(&mut reader, &mut candidate, adopt, 1)?;
                    let end = usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX);
                    document.description = Some((candidate, before..end));
                    // Nothing after the description is needed.
                    return Ok(document);
                }
                // Skip the element and everything in it.
                reader
                    .read_to_end(tag.name())
                    .map_err(|error| invalid(error.to_string()))?;
            }
            Event::Empty(tag) => {
                let mut candidate = element(&tag, namespace)?;
                if is_description(&mut candidate, &document.namespace) {
                    let end = usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX);
                    document.description = Some((candidate, before..end));
                    return Ok(document);
                }
            }
            Event::End(_) | Event::Eof => {
                return if root_seen {
                    Ok(document)
                } else {
                    Err(invalid("no root element".to_owned()))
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

/// Read the children of `parent` up to its end tag. In a repaired description (see
/// [`is_description`]), `adopt` is the namespace that elements without one count as in.
fn read_children(
    reader: &mut NsReader<&[u8]>,
    parent: &mut Element,
    adopt: Option<&str>,
    depth: usize,
) -> Result<(), FormatError> {
    loop {
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| invalid(error.to_string()))?;
        let element_namespace = bound(&resolved);
        match event {
            Event::Start(tag) => {
                if depth > MAX_DEPTH {
                    return Err(invalid("nested too deeply".to_owned()));
                }
                let mut child =
                    element(&tag, element_namespace.or_else(|| adopt.map(str::to_owned)))?;
                read_children(reader, &mut child, adopt, depth + 1)?;
                parent.children.push(Node::Element(child));
            }
            Event::Empty(tag) => {
                let child = element(&tag, element_namespace.or_else(|| adopt.map(str::to_owned)))?;
                parent.children.push(Node::Element(child));
            }
            Event::End(_) => return Ok(()),
            Event::Text(content) => push_text_node(&mut parent.children, &content.xml10_content()),
            Event::CData(content) => {
                push_text_node(&mut parent.children, &content.xml10_content());
            }
            Event::GeneralRef(reference) => {
                let resolved = if let Ok(Some(character)) = reference.resolve_char_ref() {
                    character.to_string()
                } else {
                    // Calibre resolves HTML entities such as `&nbsp;` before parsing.
                    let name = reference.xml10_content();
                    predefined_entity(&name)
                        .or_else(|| resolve_html5_entity(&name))
                        .unwrap_or_default()
                        .to_owned()
                };
                push_text_node(&mut parent.children, &resolved);
            }
            Event::Comment(content) => parent
                .children
                .push(Node::Other(format!("<!--{}-->", &*content))),
            Event::PI(content) => parent
                .children
                .push(Node::Other(format!("<?{}?>", &*content))),
            Event::Eof => return Err(invalid("document cut short".to_owned())),
            Event::Decl(_) | Event::DocType(_) => {}
        }
    }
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
