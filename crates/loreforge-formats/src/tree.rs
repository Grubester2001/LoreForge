//! A small XML tree for the metadata documents LoreForge edits in place (FB2 descriptions,
//! DOCX property parts): elements with their namespaces resolved and names kept as written,
//! text with entities resolved, and comments kept, so that a document can be changed and
//! written back with everything LoreForge does not manage left as it was.

use std::ops::Range;

use quick_xml::NsReader;
use quick_xml::escape::resolve_html5_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;

use crate::FormatError;
use crate::xml::{predefined_entity, push_attribute, push_text};

/// Deepest nesting accepted.
const MAX_DEPTH: usize = 256;

/// An element's name in a schema: its namespace and local name.
pub(crate) type Name<'a> = (&'a str, &'a str);

/// A node of the tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// An element.
    Element(Element),
    /// Character data (entities resolved, CDATA included), adjacent pieces merged.
    Text(String),
    /// A comment or processing instruction, kept as written.
    Other(String),
}

/// An element with its namespace resolved and its name as written.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Element {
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

    /// The element's name without its prefix.
    #[must_use]
    pub fn local_name(&self) -> &str {
        &self.local
    }

    /// Whether this is the element `local` in namespace `namespace`.
    #[must_use]
    pub fn is(&self, namespace: &str, local: &str) -> bool {
        self.local == local && self.namespace.as_deref() == Some(namespace)
    }

    /// Every attribute, as written (name with prefix) and its value, in order.
    #[must_use]
    pub fn attributes(&self) -> &[(String, String)] {
        &self.attributes
    }

    /// The value of the attribute written as `name`.
    #[must_use]
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The child elements in order.
    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|child| match child {
            Node::Element(element) => Some(element),
            Node::Text(_) | Node::Other(_) => None,
        })
    }

    /// The first text node directly inside, as `XPath`'s `text()[1]` finds it.
    #[must_use]
    pub fn first_text(&self) -> Option<&str> {
        self.children.iter().find_map(|child| match child {
            Node::Text(text) => Some(text.as_str()),
            Node::Element(_) | Node::Other(_) => None,
        })
    }

    /// The text before the first child that is not text, as lxml's `.text` gives it.
    pub(crate) fn leading_text(&self) -> Option<&str> {
        match self.children.first() {
            Some(Node::Text(text)) => Some(text),
            Some(Node::Element(_) | Node::Other(_)) | None => None,
        }
    }

    /// The text right after the child element `child`, as lxml's `.tail` gives it.
    pub(crate) fn tail_of(&self, child: &Element) -> Option<&str> {
        let at = self.children.iter().position(
            |node| matches!(node, Node::Element(element) if std::ptr::eq(element, child)),
        )?;
        match self.children.get(at + 1) {
            Some(Node::Text(text)) => Some(text),
            Some(Node::Element(_) | Node::Other(_)) | None => None,
        }
    }

    /// Call `visit` with every element inside, at any depth, in document order, and the
    /// element that holds it.
    pub(crate) fn visit_descendants<'a>(
        &'a self,
        visit: &mut impl FnMut(&'a Element, &'a Element),
    ) {
        for child in self.elements() {
            visit(child, self);
            child.visit_descendants(visit);
        }
    }

    /// The prefix this element declares for `namespace`: empty if it is the default
    /// namespace, `None` if it is not declared here.
    pub(crate) fn declared_prefix(&self, namespace: &str) -> Option<&str> {
        self.attributes
            .iter()
            .filter(|(_, value)| value == namespace)
            .find_map(|(key, _)| {
                if key == "xmlns" {
                    Some("")
                } else {
                    key.strip_prefix("xmlns:")
                }
            })
    }

    /// Every text node directly inside, in order.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        self.children.iter().filter_map(|child| match child {
            Node::Text(text) => Some(text.as_str()),
            Node::Element(_) | Node::Other(_) => None,
        })
    }

    /// All the text inside, at any depth, as lxml's text serialization gives it.
    pub fn text_content(&self, out: &mut String) {
        for child in &self.children {
            match child {
                Node::Text(text) => out.push_str(text),
                Node::Element(element) => element.text_content(out),
                Node::Other(_) => {}
            }
        }
    }

    /// The white space put before each child: what the first child element has, else one
    /// level deeper than `own_indent`, the white space before this element (none if the
    /// document is not indented).
    pub(crate) fn child_indent(&self, own_indent: &str) -> String {
        let existing = self.children.iter().enumerate().find_map(|(at, child)| {
            let Node::Element(_) = child else { return None };
            match at.checked_sub(1).map(|before| &self.children[before]) {
                Some(Node::Text(text)) if text.trim().is_empty() => Some(text.clone()),
                _ => Some(String::new()),
            }
        });
        existing.unwrap_or_else(|| {
            if own_indent.contains('\n') {
                format!("{own_indent} ")
            } else {
                String::new()
            }
        })
    }

    /// Insert `element` among the children at `at` with `indent` before it, returning the
    /// element's index.
    pub(crate) fn insert_indented(&mut self, at: usize, element: Element, indent: &str) -> usize {
        if indent.is_empty() {
            self.children.insert(at, Node::Element(element));
            return at;
        }
        self.children.splice(
            at..at,
            [Node::Text(indent.to_owned()), Node::Element(element)],
        );
        at + 1
    }

    /// Where a new child `name` goes: before the first child that comes later in `order`
    /// (with the white space before it), else after the last child element.
    pub(crate) fn insertion_point(&self, order: &[Name<'_>], name: Name<'_>) -> usize {
        let rank = |element: &Element| {
            order
                .iter()
                .position(|&(namespace, local)| element.is(namespace, local))
        };
        let new_rank = order.iter().position(|candidate| *candidate == name);
        let later = self
            .children
            .iter()
            .position(|child| matches!(child, Node::Element(element) if rank(element) > new_rank));
        match later {
            Some(at) => match at.checked_sub(1).map(|before| &self.children[before]) {
                Some(Node::Text(text)) if text.trim().is_empty() => at - 1,
                _ => at,
            },
            None => self
                .children
                .iter()
                .rposition(|child| matches!(child, Node::Element(_)))
                // Without elements, at the start, before any closing white space.
                .map_or(0, |last| last + 1),
        }
    }

    /// Replace the children named in `managed` with `elements`, each put at its place in
    /// `order` with `indent` before it. `close_indent` goes before the end tag of an element
    /// that had no children.
    pub(crate) fn update(
        &mut self,
        order: &[Name<'_>],
        managed: &[Name<'_>],
        elements: Vec<Element>,
        indent: &str,
        close_indent: &str,
    ) {
        let was_empty = self.elements().next().is_none();
        // Remove the managed elements, each with the white space before it.
        let mut kept: Vec<Node> = Vec::with_capacity(self.children.len());
        for child in std::mem::take(&mut self.children) {
            let is_managed = matches!(&child, Node::Element(element)
                if managed.iter().any(|&(namespace, local)| element.is(namespace, local)));
            if is_managed {
                if matches!(kept.last(), Some(Node::Text(text)) if text.trim().is_empty()) {
                    kept.pop();
                }
            } else {
                kept.push(child);
            }
        }
        self.children = kept;
        if was_empty && !elements.is_empty() && !close_indent.is_empty() {
            self.children
                .retain(|child| !matches!(child, Node::Text(text) if text.trim().is_empty()));
            self.children.push(Node::Text(close_indent.to_owned()));
        }
        for element in elements {
            let name = (
                element.namespace.as_deref().unwrap_or_default(),
                element.local.as_str(),
            );
            let at = self.insertion_point(order, name);
            self.insert_indented(at, element, indent);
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

/// A whole document's root element and its place in the text.
#[derive(Debug)]
pub struct Root {
    /// The root element with everything in it.
    pub(crate) element: Element,
    /// Where the root element starts and ends in the text.
    pub(crate) range: Range<usize>,
}

impl Root {
    /// The root element with everything in it.
    #[must_use]
    pub const fn element(&self) -> &Element {
        &self.element
    }
}

/// Parse the root element of `text` and everything in it.
///
/// # Errors
///
/// [`FormatError::Xml`], naming `document`, if the text is not well formed or has no root.
pub fn parse_root(text: &str, document: &'static str) -> Result<Root, FormatError> {
    let mut reader = NsReader::from_str(text);
    loop {
        let start = position(&reader);
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| invalid(document, error.to_string()))?;
        let namespace = bound(&resolved);
        match event {
            Event::Start(tag) => {
                let mut element = element(&tag, namespace, document)?;
                read_children(&mut reader, &mut element, None, 1, document)?;
                let range = start..position(&reader);
                return Ok(Root { element, range });
            }
            Event::Empty(tag) => {
                let element = element(&tag, namespace, document)?;
                let range = start..position(&reader);
                return Ok(Root { element, range });
            }
            Event::Eof | Event::End(_) => {
                return Err(invalid(document, "no root element".to_owned()));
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

/// How far `reader` has read, in bytes.
pub(crate) fn position(reader: &NsReader<&[u8]>) -> usize {
    usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX)
}

/// A [`FormatError::Xml`] for `document`.
pub(crate) fn invalid(document: &'static str, reason: String) -> FormatError {
    FormatError::Xml { document, reason }
}

/// The namespace a resolved name is bound to.
pub(crate) fn bound(resolved: &ResolveResult<'_>) -> Option<String> {
    match resolved {
        ResolveResult::Bound(namespace) => Some(namespace.0.to_owned()),
        ResolveResult::Unbound | ResolveResult::Unknown(_) => None,
    }
}

/// An element from a start tag, without children.
pub(crate) fn element(
    tag: &BytesStart<'_>,
    namespace: Option<String>,
    document: &'static str,
) -> Result<Element, FormatError> {
    let mut attributes = Vec::new();
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(|error| invalid(document, error.to_string()))?;
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|error| invalid(document, error.to_string()))?;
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
pub(crate) fn push_text_node(children: &mut Vec<Node>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(Node::Text(last)) = children.last_mut() {
        last.push_str(text);
    } else {
        children.push(Node::Text(text.to_owned()));
    }
}

/// Read the children of `parent` up to its end tag. `adopt` is the namespace that elements
/// without one count as in, if any. HTML entities such as `&nbsp;` are resolved as Calibre
/// does for FB2; well-formed documents have none.
///
/// # Errors
///
/// [`FormatError::Xml`], naming `document`, if the text is not well formed.
pub(crate) fn read_children(
    reader: &mut NsReader<&[u8]>,
    parent: &mut Element,
    adopt: Option<&str>,
    depth: usize,
    document: &'static str,
) -> Result<(), FormatError> {
    loop {
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| invalid(document, error.to_string()))?;
        let element_namespace = bound(&resolved);
        match event {
            Event::Start(tag) => {
                if depth > MAX_DEPTH {
                    return Err(invalid(document, "nested too deeply".to_owned()));
                }
                let mut child = element(
                    &tag,
                    element_namespace.or_else(|| adopt.map(str::to_owned)),
                    document,
                )?;
                read_children(reader, &mut child, adopt, depth + 1, document)?;
                parent.children.push(Node::Element(child));
            }
            Event::Empty(tag) => {
                let child = element(
                    &tag,
                    element_namespace.or_else(|| adopt.map(str::to_owned)),
                    document,
                )?;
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
            Event::Eof => return Err(invalid(document, "document cut short".to_owned())),
            Event::Decl(_) | Event::DocType(_) => {}
        }
    }
}
