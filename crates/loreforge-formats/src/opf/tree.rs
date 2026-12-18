//! A flat view of an OPF package document: the `<metadata>` children with their byte ranges, so
//! the writer can keep untouched elements exactly as they were.
//!
//! Besides OPF 2 and 3 packages, the legacy OPF 1 layout Calibre writes into TXTZ and HTMLZ
//! archives is understood: a root `<metadata>` with the Dublin Core inside `<dc-metadata>`,
//! capitalised names such as `dc:Title`, and no OPF namespace. As Calibre does, the first
//! child whose name contains `metadata` then stands for `<metadata>`, unnamespaced elements are
//! OPF elements, Dublin Core names other than `language` and `identifier` are matched in any
//! case, and `role`, `file-as`, `scheme` and `event` count without the `opf:` prefix.

use std::collections::HashSet;
use std::ops::Range;

use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::{NsReader, XmlVersion};

use crate::FormatError;
use crate::xml::predefined_entity;

/// The OPF namespace.
pub(super) const OPF_NS: &str = "http://www.idpf.org/2007/opf";
/// The Dublin Core elements namespace.
pub(super) const DC_NS: &str = "http://purl.org/dc/elements/1.1/";

/// Which namespace an element or attribute is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Space {
    /// No namespace (an unprefixed attribute).
    None,
    /// The OPF namespace.
    Opf,
    /// Dublin Core.
    Dc,
    /// Any other namespace.
    Other,
}

/// An attribute with its namespace resolved.
#[derive(Debug, Clone)]
pub(super) struct Attribute {
    pub(super) space: Space,
    pub(super) local: String,
    pub(super) value: String,
}

/// One child element of `<metadata>`.
#[derive(Debug, Clone)]
pub(super) struct Element {
    pub(super) space: Space,
    pub(super) local: String,
    pub(super) attributes: Vec<Attribute>,
    /// All text inside the element, entities resolved.
    pub(super) text: String,
    /// The element's bytes in the document, from `<` to the end of its closing tag.
    pub(super) span: Range<usize>,
}

impl Element {
    /// An unprefixed attribute, such as `id`, `name` or `refines`.
    pub(super) fn attr(&self, local: &str) -> Option<&str> {
        self.attribute(Space::None, local)
    }

    /// An attribute in the OPF namespace, such as `opf:role`.
    pub(super) fn opf_attr(&self, local: &str) -> Option<&str> {
        self.attribute(Space::Opf, local)
    }

    fn attribute(&self, space: Space, local: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attribute| attribute.space == space && attribute.local == local)
            .map(|attribute| attribute.value.as_str())
    }

    /// Whether this is the Dublin Core element `local`, e.g. `title`.
    pub(super) fn is_dc(&self, local: &str) -> bool {
        self.space == Space::Dc && self.local == local
    }

    /// Whether this is an OPF `<meta>` element.
    pub(super) fn is_meta(&self) -> bool {
        self.space == Space::Opf && self.local == "meta"
    }

    /// A `<meta>` element's key and value: `name` and `content` in the OPF 2 form, `property`
    /// and the text in the OPF 3 form.
    pub(super) fn meta_entry(&self) -> Option<(&str, &str)> {
        if !self.is_meta() {
            return None;
        }
        if let Some(name) = self.attr("name") {
            return Some((name, self.attr("content").unwrap_or_default()));
        }
        self.attr("property")
            .map(|property| (property, self.text.trim()))
    }
}

/// The parts of a package document the metadata reader and writer need.
#[derive(Debug, Clone)]
pub(super) struct Package {
    /// Whether the package declares version 3 (EPUB 3).
    pub(super) version3: bool,
    /// The id named by `unique-identifier`.
    pub(super) unique_id: Option<String>,
    /// The `<package>` start tag.
    pub(super) opening_tag: Range<usize>,
    /// The value of the package's `prefix` attribute.
    pub(super) prefix: Option<String>,
    /// The `<metadata>` start tag (the whole element when it is empty, `<metadata/>`).
    pub(super) metadata_tag: Range<usize>,
    /// The `</metadata>` end tag; `None` for an empty `<metadata/>`.
    pub(super) metadata_close: Option<Range<usize>>,
    /// The prefix of the metadata element's name including the colon, e.g. `opf:`, or empty.
    pub(super) metadata_prefix: String,
    /// A prefix declared on the package or metadata element for Dublin Core.
    pub(super) dc_prefix: Option<String>,
    /// A prefix declared on the package or metadata element for the OPF namespace.
    pub(super) opf_prefix: Option<String>,
    /// Every `id` attribute value in the document.
    pub(super) ids: HashSet<String>,
    /// The children of `<metadata>` in document order.
    pub(super) children: Vec<Element>,
}

/// How much of a package document to parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Scope {
    /// Stop after `</metadata>`: enough to read metadata. [`Package::ids`] then only holds the
    /// ids up to there.
    Metadata,
    /// The whole document, collecting every id, as writing needs.
    #[default]
    Whole,
}

/// Parse `text`, an OPF package document, as far as `scope` asks.
pub(super) fn parse(text: &str, scope: Scope) -> Result<Package, FormatError> {
    Parser {
        scope,
        ..Parser::default()
    }
    .run(text)
}

#[derive(Default)]
struct Parser {
    scope: Scope,
    version3: bool,
    unique_id: Option<String>,
    opening_tag: Option<Range<usize>>,
    prefix: Option<String>,
    metadata_tag: Option<Range<usize>>,
    metadata_close: Option<Range<usize>>,
    metadata_prefix: String,
    dc_prefix: Option<String>,
    opf_prefix: Option<String>,
    ids: HashSet<String>,
    children: Vec<Element>,
    /// The child being read and the depth it opened at.
    current: Option<Element>,
    /// Whether the document is in the legacy OPF 1 layout (its root is not an OPF `<package>`).
    legacy: bool,
}

/// Attributes that a legacy (OPF 1) document writes without the `opf:` prefix.
const LEGACY_OPF_ATTRIBUTES: [&str; 4] = ["role", "file-as", "scheme", "event"];

/// Dublin Core names Calibre matches exactly even in a legacy document: `dc:Language` and
/// `dc:Identifier` are not read.
const EXACT_DC_NAMES: [&str; 2] = ["language", "identifier"];

/// Depth of `<package>`, `<metadata>` and the metadata children (open elements above them).
const PACKAGE_DEPTH: usize = 0;
const METADATA_DEPTH: usize = 1;
const CHILD_DEPTH: usize = 2;

impl Parser {
    fn run(mut self, text: &str) -> Result<Package, FormatError> {
        let mut reader = NsReader::from_str(text);
        let mut depth = 0;
        let mut in_metadata = false;
        loop {
            let start = position(&reader);
            let (namespace, event) = reader.read_resolved_event().map_err(xml_error)?;
            let space = space_of(&namespace);
            let end = position(&reader);
            match event {
                Event::Start(tag) => {
                    self.open(
                        &reader,
                        &tag,
                        space,
                        depth,
                        start..end,
                        &mut in_metadata,
                        false,
                    )?;
                    depth += 1;
                }
                Event::Empty(tag) => {
                    self.open(
                        &reader,
                        &tag,
                        space,
                        depth,
                        start..end,
                        &mut in_metadata,
                        true,
                    )?;
                }
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    if in_metadata && depth == CHILD_DEPTH {
                        if let Some(mut element) = self.current.take() {
                            element.span.end = end;
                            self.children.push(element);
                        }
                    } else if in_metadata && depth == METADATA_DEPTH {
                        self.metadata_close = Some(start..end);
                        in_metadata = false;
                    }
                }
                Event::Text(content) => {
                    if let Some(element) = &mut self.current {
                        element.text.push_str(&content.xml10_content());
                    }
                }
                Event::CData(content) => {
                    if let Some(element) = &mut self.current {
                        element.text.push_str(&content.xml10_content());
                    }
                }
                Event::GeneralRef(reference) => {
                    if let Some(element) = &mut self.current {
                        push_reference(&mut element.text, &reference)?;
                    }
                }
                Event::Eof => break,
                Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
            }
            if self.scope == Scope::Metadata && self.metadata_tag.is_some() && !in_metadata {
                break;
            }
        }
        let invalid = |reason| FormatError::Invalid {
            format: "OPF package",
            reason,
        };
        let opening_tag = self.opening_tag.ok_or_else(|| invalid("no root element"))?;
        let metadata_tag = self
            .metadata_tag
            .ok_or_else(|| invalid("no <metadata> element"))?;
        Ok(Package {
            version3: self.version3,
            unique_id: self.unique_id,
            opening_tag,
            prefix: self.prefix,
            metadata_tag,
            metadata_close: self.metadata_close,
            metadata_prefix: self.metadata_prefix,
            dc_prefix: self.dc_prefix,
            opf_prefix: self.opf_prefix,
            ids: self.ids,
            children: self.children,
        })
    }

    /// Handle a start tag (or an empty element when `empty`) at `depth`.
    #[expect(
        clippy::too_many_arguments,
        reason = "one call site, all state of the walk"
    )]
    fn open(
        &mut self,
        reader: &NsReader<&[u8]>,
        tag: &BytesStart<'_>,
        space: Space,
        depth: usize,
        span: Range<usize>,
        in_metadata: &mut bool,
        empty: bool,
    ) -> Result<(), FormatError> {
        let wanted = *in_metadata
            || depth == PACKAGE_DEPTH
            || (depth == METADATA_DEPTH
                && self.metadata_tag.is_none()
                && self.is_metadata(space, tag.local_name().as_ref()));
        if !wanted {
            // The manifest, spine and the rest only matter for their ids: skip decoding every
            // other attribute, which is most of the work in a large package.
            if let Some(id) = tag.try_get_attribute("id").map_err(xml_error)? {
                let id = id
                    .normalized_value(XmlVersion::Implicit1_0)
                    .map_err(xml_error)?;
                self.ids.insert(id.into_owned());
            }
            return Ok(());
        }
        let attributes = attributes(reader, tag)?;
        if let Some(id) = attributes
            .iter()
            .find(|attribute| attribute.space == Space::None && attribute.local == "id")
        {
            self.ids.insert(id.value.clone());
        }
        let local = tag.local_name().as_ref().to_owned();
        if depth == PACKAGE_DEPTH && self.opening_tag.is_none() {
            self.legacy = !(space == Space::Opf && local == "package");
            self.opening_tag = Some(span);
            for attribute in &attributes {
                match (attribute.space, attribute.local.as_str()) {
                    (Space::None, "version") => self.version3 = attribute.value.starts_with('3'),
                    (Space::None, "unique-identifier") => {
                        self.unique_id = Some(attribute.value.clone());
                    }
                    (Space::None, "prefix") => self.prefix = Some(attribute.value.clone()),
                    _ => {}
                }
            }
            self.note_prefixes(tag);
        } else if depth == METADATA_DEPTH
            && self.metadata_tag.is_none()
            && self.is_metadata(space, &local)
        {
            self.metadata_tag = Some(span);
            let name = tag.name().as_ref().to_owned();
            self.metadata_prefix = name
                .split_once(':')
                .map_or_else(String::new, |(prefix, _)| format!("{prefix}:"));
            self.note_prefixes(tag);
            *in_metadata = !empty;
        } else if *in_metadata && depth == CHILD_DEPTH {
            let mut element = Element {
                space,
                local,
                attributes,
                text: String::new(),
                span,
            };
            if self.legacy {
                normalize_legacy(&mut element);
            }
            if empty {
                self.children.push(element);
            } else {
                self.current = Some(element);
            }
        }
        Ok(())
    }

    /// Whether an element below the root is the metadata element: OPF `<metadata>`, or in a
    /// legacy document any element whose name contains `metadata` (in any case), as Calibre
    /// finds it.
    fn is_metadata(&self, space: Space, local: &str) -> bool {
        if self.legacy {
            local.to_ascii_lowercase().contains("metadata")
        } else {
            space == Space::Opf && local == "metadata"
        }
    }

    /// Remember the prefixes a start tag declares for Dublin Core and OPF.
    fn note_prefixes(&mut self, tag: &BytesStart<'_>) {
        for attribute in tag.attributes().flatten() {
            let key = attribute.key.as_ref();
            let Some(prefix) = key.strip_prefix("xmlns:") else {
                continue;
            };
            let prefix = prefix.to_owned();
            match attribute.value.as_ref() {
                DC_NS => self.dc_prefix = Some(prefix),
                OPF_NS => self.opf_prefix = Some(prefix),
                _ => {}
            }
        }
    }
}

/// Give a child of a legacy document the names an OPF 2 package would use: unnamespaced
/// elements become OPF elements (such as `<meta>`), Dublin Core names go to lower case (except
/// [`EXACT_DC_NAMES`]), and the OPF attributes written without a prefix get the OPF namespace.
fn normalize_legacy(element: &mut Element) {
    match element.space {
        Space::None => element.space = Space::Opf,
        Space::Dc => {
            let lower = element.local.to_ascii_lowercase();
            if !EXACT_DC_NAMES.contains(&lower.as_str()) {
                element.local = lower;
            }
        }
        Space::Opf | Space::Other => {}
    }
    for attribute in &mut element.attributes {
        if attribute.space == Space::None
            && LEGACY_OPF_ATTRIBUTES.contains(&attribute.local.as_str())
        {
            attribute.space = Space::Opf;
        }
    }
}

/// The reader's byte offset. Documents held in memory are far below `usize::MAX`.
fn position(reader: &NsReader<&[u8]>) -> usize {
    usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX)
}

/// Append what an entity or character reference such as `&amp;` or `&#233;` stands for. An
/// unknown entity is kept as written.
fn push_reference(text: &mut String, reference: &BytesRef<'_>) -> Result<(), FormatError> {
    if let Some(character) = reference.resolve_char_ref().map_err(xml_error)? {
        text.push(character);
        return Ok(());
    }
    let name = reference.xml10_content();
    if let Some(replacement) = predefined_entity(&name) {
        text.push_str(replacement);
    } else {
        text.push('&');
        text.push_str(&name);
        text.push(';');
    }
    Ok(())
}

/// A tag's attributes with namespaces resolved and values unescaped; `xmlns` declarations are
/// left out.
fn attributes(
    reader: &NsReader<&[u8]>,
    tag: &BytesStart<'_>,
) -> Result<Vec<Attribute>, FormatError> {
    let mut found = Vec::new();
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(xml_error)?;
        let key = attribute.key.as_ref();
        if key == "xmlns" || key.starts_with("xmlns:") {
            continue;
        }
        let (namespace, local) = reader.resolver().resolve_attribute(attribute.key);
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(xml_error)?
            .into_owned();
        found.push(Attribute {
            space: space_of(&namespace),
            local: local.as_ref().to_owned(),
            value,
        });
    }
    Ok(found)
}

fn space_of(namespace: &ResolveResult<'_>) -> Space {
    match namespace {
        ResolveResult::Bound(Namespace(uri)) if *uri == OPF_NS => Space::Opf,
        ResolveResult::Bound(Namespace(uri)) if *uri == DC_NS => Space::Dc,
        ResolveResult::Bound(_) | ResolveResult::Unknown(_) => Space::Other,
        ResolveResult::Unbound => Space::None,
    }
}

fn xml_error(error: impl std::fmt::Display) -> FormatError {
    FormatError::Xml {
        document: "the OPF package",
        reason: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_documents_read_like_packages() -> Result<(), FormatError> {
        let text = r#"<?xml version='1.0' encoding='utf-8'?>
<metadata>
  <dc-metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:Title>48 Laws</dc:Title>
    <dc:Creator file-as="Greene, Robert" role="aut" id="a">Robert Greene</dc:Creator>
    <meta name="calibre:series" content="S"/>
    <dc:Language>fr</dc:Language>
  </dc-metadata>
  <x-metadata><meta name="cover" content="cover"/></x-metadata>
  <text-formatting>plain</text-formatting>
</metadata>"#;

        let package = parse(text, Scope::Whole)?;

        assert!(!package.version3);
        assert_eq!(package.dc_prefix.as_deref(), Some("dc"));
        assert_eq!(package.children.len(), 4);
        assert!(package.children[0].is_dc("title"));
        // Calibre does not read a capitalised language.
        assert!(!package.children[3].is_dc("language"));
        let creator = &package.children[1];
        assert!(creator.is_dc("creator"));
        assert_eq!(
            (creator.opf_attr("role"), creator.opf_attr("file-as")),
            (Some("aut"), Some("Greene, Robert"))
        );
        assert_eq!(creator.attr("id"), Some("a"));
        assert_eq!(
            package.children[2].meta_entry(),
            Some(("calibre:series", "S"))
        );
        assert_eq!(
            &text[package.metadata_close.clone().unwrap_or_default()],
            "</dc-metadata>"
        );
        Ok(())
    }

    #[test]
    fn finds_metadata_children_with_spans_and_namespaces() -> Result<(), FormatError> {
        let text = r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid" prefix="x: y">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title id="t">Spice &amp; <![CDATA[<sand>]]> &#233;</dc:title>
    <meta name="cover" content="c"/>
    <dc:creator opf:role="aut">Frank</dc:creator>
  </metadata>
  <manifest><item id="c" href="c.jpg" media-type="image/jpeg"/></manifest>
</package>"#;

        let package = parse(text, Scope::Whole)?;

        assert!(package.version3);
        assert_eq!(package.unique_id.as_deref(), Some("uid"));
        assert_eq!(package.prefix.as_deref(), Some("x: y"));
        assert_eq!(package.dc_prefix.as_deref(), Some("dc"));
        assert_eq!(package.opf_prefix.as_deref(), Some("opf"));
        assert_eq!(package.children.len(), 3);
        let title = &package.children[0];
        assert!(title.is_dc("title"));
        assert_eq!(title.text, "Spice & <sand> \u{e9}");
        assert!(text[title.span.clone()].starts_with("<dc:title id=\"t\">"));
        assert!(text[title.span.clone()].ends_with("</dc:title>"));
        assert_eq!(package.children[1].meta_entry(), Some(("cover", "c")));
        assert_eq!(package.children[2].opf_attr("role"), Some("aut"));
        assert!(package.ids.contains("c") && package.ids.contains("t"));
        assert_eq!(
            &text[package.metadata_close.clone().unwrap_or_default()],
            "</metadata>"
        );
        Ok(())
    }

    #[test]
    fn missing_metadata_is_reported() {
        let result = parse(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"/>"#,
            Scope::Metadata,
        );

        assert!(matches!(result, Err(FormatError::Invalid { .. })));
    }
}
