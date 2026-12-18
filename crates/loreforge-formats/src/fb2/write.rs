//! Replacing the metadata in an FB2 description.

use std::borrow::Cow;
use std::io::{self, Write};
use std::ops::Range;

use quick_xml::escape::{resolve_html5_entity, unescape_with};

use super::tree::{self, Element, Node};
use crate::{BookMetadata, FormatError};

/// The XML declaration of a written document, which is always UTF-8.
const DECLARATION: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;
/// The children of `<description>`, in schema order.
const DESCRIPTION_ORDER: [&str; 6] = [
    "title-info",
    "src-title-info",
    "document-info",
    "publish-info",
    "custom-info",
    "output",
];
/// The children of `<title-info>`, in schema order.
const TITLE_ORDER: [&str; 11] = [
    "genre",
    "author",
    "book-title",
    "annotation",
    "keywords",
    "date",
    "coverpage",
    "lang",
    "src-lang",
    "translator",
    "sequence",
];
/// The `<title-info>` children LoreForge writes.
const TITLE_MANAGED: [&str; 6] = [
    "genre",
    "author",
    "book-title",
    "annotation",
    "lang",
    "sequence",
];
/// The children of `<publish-info>`, in schema order.
const PUBLISH_ORDER: [&str; 6] = ["book-name", "publisher", "city", "year", "isbn", "sequence"];
/// The `<publish-info>` children LoreForge writes. Its sequence is removed so that the one in
/// `<title-info>` is the series readers see.
const PUBLISH_MANAGED: [&str; 4] = ["publisher", "year", "isbn", "sequence"];
/// HTML elements that end a line of text.
const LINE_BREAKING_TAGS: [&str; 13] = [
    "p",
    "div",
    "br",
    "li",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "tr",
    "blockquote",
    "pre",
];

/// A document with its description replaced: the parts of the original text to keep and the
/// new description between them.
#[derive(Debug)]
pub(super) struct Edit {
    /// The original text kept before the new description (after the XML declaration).
    before: Range<usize>,
    /// The original text kept after the new description.
    after: usize,
    /// The new description, as XML.
    description: String,
}

impl Edit {
    /// Write the edited document: a UTF-8 XML declaration, then `text` with the new
    /// description in place of the old one. The unchanged parts are written straight from
    /// `text`, without being copied first.
    ///
    /// # Errors
    ///
    /// Whatever writing to `out` fails with.
    pub(super) fn write_to(&self, text: &str, out: &mut impl Write) -> io::Result<()> {
        let text = text.as_bytes();
        out.write_all(DECLARATION.as_bytes())?;
        out.write_all(&text[self.before.clone()])?;
        out.write_all(self.description.as_bytes())?;
        out.write_all(&text[self.after..])
    }
}

/// How to write `metadata` into the description of the document `text`.
///
/// # Errors
///
/// [`FormatError::Xml`] if the document is not well formed.
pub(super) fn edit(text: &str, metadata: &BookMetadata) -> Result<Edit, FormatError> {
    let tree::Document {
        namespace,
        prefix,
        root_content_start,
        description,
    } = tree::parse(text)?;
    let new = |local: &str| Element::new(&namespace, prefix.as_deref(), local);
    let (mut description, range) =
        description.unwrap_or_else(|| (new("description"), root_content_start..root_content_start));
    let outer_indent = trailing_whitespace(&text[..range.start]);
    let section_indent = child_indent(&description, outer_indent);

    let title_info = section(&mut description, &namespace, "title-info", &new);
    let indent = child_indent(title_info, &section_indent);
    update(
        title_info,
        &namespace,
        &TITLE_ORDER,
        &TITLE_MANAGED,
        title_elements(metadata, &new),
        &indent,
        &section_indent,
    );

    let publish = publish_elements(metadata, &new);
    let has_publish_info = description
        .elements()
        .any(|child| child.is(&namespace, "publish-info"));
    if has_publish_info || !publish.is_empty() {
        let publish_info = section(&mut description, &namespace, "publish-info", &new);
        let indent = child_indent(publish_info, &section_indent);
        update(
            publish_info,
            &namespace,
            &PUBLISH_ORDER,
            &PUBLISH_MANAGED,
            publish,
            &indent,
            &section_indent,
        );
    }

    let mut written = String::with_capacity(range.len() + 1024);
    description.write_to(&mut written);
    Ok(Edit {
        before: declaration_end(text).min(range.start)..range.start,
        after: range.end,
        description: written,
    })
}

/// Where the text after the XML declaration starts (0 without one).
fn declaration_end(text: &str) -> usize {
    let trimmed = text.trim_start();
    if !trimmed.starts_with("<?xml") {
        return 0;
    }
    let start = text.len() - trimmed.len();
    trimmed.find("?>").map_or(0, |end| start + end + 2)
}

/// The white space at the end of `text`.
fn trailing_whitespace(text: &str) -> &str {
    &text[text.trim_end().len()..]
}

/// The white space put before each child of `parent`: what its first child element has, else
/// one level deeper than `parent_indent` (none if the document is not indented).
fn child_indent(parent: &Element, parent_indent: &str) -> String {
    let existing = parent.children.iter().enumerate().find_map(|(at, child)| {
        let Node::Element(_) = child else { return None };
        match at.checked_sub(1).map(|before| &parent.children[before]) {
            Some(Node::Text(text)) if text.trim().is_empty() => Some(text.clone()),
            _ => Some(String::new()),
        }
    });
    existing.unwrap_or_else(|| {
        if parent_indent.contains('\n') {
            format!("{parent_indent} ")
        } else {
            String::new()
        }
    })
}

/// The first section `local` of the description, created at its place in schema order if
/// there is none.
fn section<'a>(
    description: &'a mut Element,
    namespace: &str,
    local: &str,
    new: &impl Fn(&str) -> Element,
) -> &'a mut Element {
    let found = description
        .children
        .iter()
        .position(|child| matches!(child, Node::Element(element) if element.is(namespace, local)));
    let at = found.unwrap_or_else(|| {
        let indent = child_indent(description, "");
        let at = insertion_point(description, namespace, &DESCRIPTION_ORDER, local);
        insert(description, at, new(local), &indent)
    });
    match &mut description.children[at] {
        Node::Element(element) => element,
        Node::Text(_) | Node::Other(_) => unreachable!("`at` is the index of an element"),
    }
}

/// Replace the `managed` children of `parent` with `elements`, each put at its place in
/// `order` with `indent` before it. `close_indent` goes before the end tag of a parent that
/// had no children.
fn update(
    parent: &mut Element,
    namespace: &str,
    order: &[&str],
    managed: &[&str],
    elements: Vec<Element>,
    indent: &str,
    close_indent: &str,
) {
    let was_empty = !parent
        .children
        .iter()
        .any(|child| matches!(child, Node::Element(_)));
    // Remove the managed elements, each with the white space before it.
    let mut kept: Vec<Node> = Vec::with_capacity(parent.children.len());
    for child in std::mem::take(&mut parent.children) {
        let is_managed = matches!(&child, Node::Element(element)
            if element.namespace.as_deref() == Some(namespace)
                && managed.contains(&element.local.as_str()));
        if is_managed {
            if matches!(kept.last(), Some(Node::Text(text)) if text.trim().is_empty()) {
                kept.pop();
            }
        } else {
            kept.push(child);
        }
    }
    parent.children = kept;
    if was_empty && !elements.is_empty() && !close_indent.is_empty() {
        parent
            .children
            .retain(|child| !matches!(child, Node::Text(text) if text.trim().is_empty()));
        parent.children.push(Node::Text(close_indent.to_owned()));
    }
    for element in elements {
        let at = insertion_point(parent, namespace, order, &element.local);
        insert(parent, at, element, indent);
    }
}

/// Where a new `local` child of `parent` goes: before the first child that comes later in
/// `order` (with the white space before it), else after the last element.
fn insertion_point(parent: &Element, namespace: &str, order: &[&str], local: &str) -> usize {
    let rank = |name: &str| order.iter().position(|candidate| *candidate == name);
    let new_rank = rank(local);
    let later = parent.children.iter().position(|child| {
        matches!(child, Node::Element(element)
            if element.namespace.as_deref() == Some(namespace)
                && rank(&element.local) > new_rank)
    });
    match later {
        Some(at) => match at.checked_sub(1).map(|before| &parent.children[before]) {
            Some(Node::Text(text)) if text.trim().is_empty() => at - 1,
            _ => at,
        },
        None => parent
            .children
            .iter()
            .rposition(|child| matches!(child, Node::Element(_)))
            // Without elements, at the start, before any closing white space.
            .map_or(0, |last| last + 1),
    }
}

/// Insert `element` at `at` with `indent` before it, returning the element's index.
fn insert(parent: &mut Element, at: usize, element: Element, indent: &str) -> usize {
    if indent.is_empty() {
        parent.children.insert(at, Node::Element(element));
        return at;
    }
    parent.children.splice(
        at..at,
        [Node::Text(indent.to_owned()), Node::Element(element)],
    );
    at + 1
}

/// An element `local` holding `text`.
fn text_element(new: &impl Fn(&str) -> Element, local: &str, text: &str) -> Element {
    let mut element = new(local);
    element.children.push(Node::Text(text.to_owned()));
    element
}

/// The `<title-info>` elements for `metadata`, in schema order.
fn title_elements(metadata: &BookMetadata, new: &impl Fn(&str) -> Element) -> Vec<Element> {
    let mut elements: Vec<Element> = metadata
        .tags
        .iter()
        .map(|tag| text_element(new, "genre", tag))
        .collect();
    elements.extend(metadata.authors.iter().filter_map(|name| author(name, new)));
    if let Some(title) = &metadata.title {
        elements.push(text_element(new, "book-title", title));
    }
    if let Some(comments) = &metadata.comments {
        let mut annotation = new("annotation");
        for line in comment_lines(comments).lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if !annotation.children.is_empty() {
                annotation.children.push(Node::Text("\n".to_owned()));
            }
            annotation
                .children
                .push(Node::Element(text_element(new, "p", line)));
        }
        if !annotation.children.is_empty() {
            elements.push(annotation);
        }
    }
    if let Some(language) = metadata.languages.first() {
        let code = isolang::Language::from_639_3(language)
            .and_then(|language| language.to_639_1())
            .unwrap_or(language);
        elements.push(text_element(new, "lang", code));
    }
    if let Some(series) = &metadata.series {
        let mut sequence = new("sequence");
        sequence
            .attributes
            .push(("name".to_owned(), series.name.clone()));
        sequence
            .attributes
            .push(("number".to_owned(), format!("{}", series.index)));
        elements.push(sequence);
    }
    elements
}

/// An `<author>`: a single word as a nickname, else first, middle and last names.
fn author(name: &str, new: &impl Fn(&str) -> Element) -> Option<Element> {
    let words: Vec<&str> = name.split_whitespace().collect();
    let mut author = new("author");
    let parts: Vec<(&str, String)> = match words.as_slice() {
        [] => return None,
        [only] => vec![("nickname", (*only).to_owned())],
        [first, last] => vec![
            ("first-name", (*first).to_owned()),
            ("last-name", (*last).to_owned()),
        ],
        [first, middle @ .., last] => vec![
            ("first-name", (*first).to_owned()),
            ("middle-name", middle.join(" ")),
            ("last-name", (*last).to_owned()),
        ],
    };
    author.children = parts
        .into_iter()
        .map(|(local, text)| Node::Element(text_element(new, local, &text)))
        .collect();
    Some(author)
}

/// The `<publish-info>` elements for `metadata`, in schema order.
fn publish_elements(metadata: &BookMetadata, new: &impl Fn(&str) -> Element) -> Vec<Element> {
    let mut elements = Vec::new();
    if let Some(publisher) = &metadata.publisher {
        elements.push(text_element(new, "publisher", publisher));
    }
    if let Some(published) = metadata.published {
        let year = jiff::tz::TimeZone::UTC.to_datetime(published).year();
        elements.push(text_element(new, "year", &year.to_string()));
    }
    if let Some(isbn) = metadata.identifiers.get("isbn") {
        elements.push(text_element(new, "isbn", isbn));
    }
    elements
}

/// Comments as plain text lines: HTML tags are dropped, those that end a block or line become
/// line breaks, and entities are resolved. Text without tags is kept as it is.
pub(super) fn comment_lines(comments: &str) -> Cow<'_, str> {
    if !comments.contains('<') {
        return Cow::Borrowed(comments);
    }
    let mut text = String::with_capacity(comments.len());
    let mut rest = comments;
    while let Some(open) = rest.find('<') {
        push_unescaped(&mut text, &rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            push_unescaped(&mut text, &rest[open..]);
            rest = "";
            break;
        };
        let tag = rest[open + 1..open + close].trim_start_matches('/');
        let name_end = tag
            .find(|character: char| character.is_whitespace() || character == '/')
            .unwrap_or(tag.len());
        if LINE_BREAKING_TAGS
            .iter()
            .any(|name| tag[..name_end].eq_ignore_ascii_case(name))
        {
            text.push('\n');
        }
        rest = &rest[open + close + 1..];
    }
    push_unescaped(&mut text, rest);
    Cow::Owned(text)
}

/// Append `html` text with its entities resolved; text with a stray `&` is kept as written.
fn push_unescaped(out: &mut String, html: &str) {
    match unescape_with(html, resolve_html5_entity) {
        Ok(text) => out.push_str(&text),
        Err(_) => out.push_str(html),
    }
}
