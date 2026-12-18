//! XMP metadata packets: read the way Calibre reads them, and rewritten with LoreForge's fields
//! while keeping every property LoreForge does not manage.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use jiff::Timestamp;
use loreforge_core::library::model::Rating;
use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;

use crate::dates::parse_date;
use crate::values::{collapse, language_code, split_authors, valid_isbn};
use crate::xml::{predefined_entity, push_attribute, push_text};
use crate::{BookMetadata, ReadContext, Series};

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const XMP_ID_QUALIFIER: &str = "http://ns.adobe.com/xmp/Identifier/qual/1.0/";
const PRISM: &str = "http://prismstandard.org/namespaces/basic/2.0/";
const PDFX: &str = "http://ns.adobe.com/pdfx/1.3/";
const PDF: &str = "http://ns.adobe.com/pdf/1.3/";
const CALIBRE: &str = "http://calibre-ebook.com/xmp-namespace";
const CALIBRE_SERIES_INDEX: &str = "http://calibre-ebook.com/xmp-namespace-series-index";
const XML: &str = "http://www.w3.org/XML/1998/namespace";

/// Dublin Core properties LoreForge writes, and so removes before writing.
const MANAGED_DC: [&str; 8] = [
    "identifier",
    "title",
    "creator",
    "date",
    "description",
    "language",
    "publisher",
    "subject",
];

/// Element nesting limit, so a hostile packet cannot exhaust memory through depth.
const MAX_DEPTH: usize = 64;

/// An XML element with namespaces resolved; names keep the prefix they were written with.
#[derive(Debug, Clone, Default)]
pub(crate) struct Node {
    namespace: String,
    name: String,
    local: String,
    attributes: Vec<Attribute>,
    text: String,
    children: Vec<Node>,
}

#[derive(Debug, Clone)]
struct Attribute {
    namespace: String,
    name: String,
    local: String,
    value: String,
}

impl Node {
    fn is(&self, namespace: &str, local: &str) -> bool {
        self.namespace == namespace && self.local == local
    }

    fn attribute(&self, namespace: &str, local: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attribute| attribute.namespace == namespace && attribute.local == local)
            .map(|attribute| attribute.value.as_str())
    }

    /// Every element below this one named `namespace`/`local`, in document order (`XPath` `//`).
    fn descendants<'node>(&'node self, namespace: &str, local: &str, out: &mut Vec<&'node Node>) {
        for child in &self.children {
            if child.is(namespace, local) {
                out.push(child);
            }
            child.descendants(namespace, local, out);
        }
    }

    fn find_all(&self, namespace: &str, local: &str) -> Vec<&Node> {
        let mut found = Vec::new();
        self.descendants(namespace, local, &mut found);
        found
    }

    /// The `rdf:li` items of the `rdf:Seq`, `rdf:Bag` or `rdf:Alt` inside this property.
    fn items(&self) -> impl Iterator<Item = &Node> {
        self.children
            .iter()
            .filter(|child| {
                child.namespace == RDF && matches!(child.local.as_str(), "Seq" | "Bag" | "Alt")
            })
            .flat_map(|array| array.children.iter().filter(|item| item.is(RDF, "li")))
    }

    /// A simple property's value: its text, else its `rdf:resource`.
    fn simple(&self) -> &str {
        if self.text.is_empty() {
            self.attribute(RDF, "resource").unwrap_or_default()
        } else {
            &self.text
        }
    }
}

/// Parse an XMP packet. `None` if it is not well-formed XML.
pub(crate) fn parse(bytes: &[u8]) -> Option<Node> {
    let text = decode_packet(bytes);
    let mut reader = NsReader::from_str(&text);
    let mut stack = vec![Node::default()];
    loop {
        let (resolved, event) = reader.read_resolved_event().ok()?;
        // Owned at once: the resolved name borrows the reader, which `element` needs again.
        let namespace = namespace_of(&resolved);
        match event {
            Event::Start(tag) => {
                if stack.len() > MAX_DEPTH {
                    return None;
                }
                stack.push(element(&reader, namespace, &tag)?);
            }
            Event::Empty(tag) => {
                let node = element(&reader, namespace, &tag)?;
                stack.last_mut()?.children.push(node);
            }
            Event::End(_) => {
                let node = stack.pop()?;
                stack.last_mut()?.children.push(node);
            }
            Event::Text(content) => stack.last_mut()?.text.push_str(&content.xml10_content()),
            Event::CData(content) => stack.last_mut()?.text.push_str(&content.xml10_content()),
            Event::GeneralRef(reference) => {
                let top = stack.last_mut()?;
                if let Ok(Some(character)) = reference.resolve_char_ref() {
                    top.text.push(character);
                } else {
                    top.text.push_str(
                        predefined_entity(&reference.xml10_content()).unwrap_or_default(),
                    );
                }
            }
            Event::Eof => break,
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
        }
    }
    (stack.len() == 1).then(|| stack.pop()).flatten()
}

/// The packet as text: UTF-16 or UTF-8 by its byte-order mark, anything before the first `<`
/// dropped.
fn decode_packet(bytes: &[u8]) -> String {
    let text = match bytes {
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    let start = text.find('<').unwrap_or(text.len());
    text[start..].to_owned()
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    char::decode_utf16(
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unit([pair[0], pair[1]])),
    )
    .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
    .collect()
}

fn namespace_of(resolved: &ResolveResult<'_>) -> String {
    match resolved {
        ResolveResult::Bound(namespace) => namespace.0.to_owned(),
        _ => String::new(),
    }
}

fn element(reader: &NsReader<&[u8]>, namespace: String, tag: &BytesStart<'_>) -> Option<Node> {
    let mut attributes = Vec::new();
    for attribute in tag.attributes() {
        let attribute = attribute.ok()?;
        let (resolved, local) = reader.resolver().resolve_attribute(attribute.key);
        let mut namespace = namespace_of(&resolved);
        // The `xml:` prefix is bound by definition.
        if attribute.key.as_ref().starts_with("xml:") {
            XML.clone_into(&mut namespace);
        }
        attributes.push(Attribute {
            namespace,
            name: attribute.key.as_ref().to_owned(),
            local: local.as_ref().to_owned(),
            value: attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()?
                .into_owned(),
        });
    }
    Some(Node {
        namespace,
        name: tag.name().as_ref().to_owned(),
        local: tag.local_name().as_ref().to_owned(),
        attributes,
        text: String::new(),
        children: Vec::new(),
    })
}

/// The fields Calibre reads from an XMP packet.
#[derive(Debug, Clone, Default)]
pub(crate) struct XmpFields {
    pub(crate) metadata: BookMetadata,
    /// The newer of `xmp:MetadataDate` and `xmp:ModifyDate`.
    pub(crate) metadata_date: Option<Timestamp>,
}

/// Read the fields of a parsed packet.
pub(crate) fn read(document: &Node, context: &ReadContext) -> XmpFields {
    let first_simple = |namespace: &str, local: &str| -> Option<String> {
        document
            .find_all(namespace, local)
            .into_iter()
            .map(Node::simple)
            .find(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let sequence = |namespace: &str, local: &str| -> Vec<String> {
        let mut values: Vec<String> = Vec::new();
        for property in document.find_all(namespace, local) {
            for item in property.items() {
                let value = item.simple();
                if !value.is_empty() && !values.iter().any(|seen| seen == value) {
                    values.push(value.to_owned());
                }
            }
        }
        values
    };
    let first_alt = |namespace: &str, local: &str| -> Option<String> {
        document
            .find_all(namespace, local)
            .into_iter()
            .find_map(|property| {
                let items: Vec<&Node> = property.items().collect();
                items
                    .iter()
                    .find(|item| item.attribute(XML, "lang") == Some("x-default"))
                    .or_else(|| items.first())
                    .map(|item| item.simple().to_owned())
                    .filter(|value| !value.is_empty())
            })
    };

    let mut metadata = BookMetadata {
        title: first_alt(DC, "title")
            .map(|title| collapse(&title))
            .filter(|title| !title.is_empty()),
        authors: sequence(DC, "creator")
            .iter()
            .flat_map(|names| split_authors(names))
            .collect(),
        comments: first_alt(DC, "description"),
        publisher: sequence(DC, "publisher").into_iter().next(),
        title_sort: first_simple(CALIBRE, "title_sort"),
        author_sort: first_simple(CALIBRE, "author_sort"),
        series: series(document),
        rating: first_simple(CALIBRE, "rating").and_then(|value| rating(&value)),
        languages: sequence(DC, "language")
            .iter()
            .filter_map(|tag| language_code(tag))
            .collect(),
        ..BookMetadata::default()
    };
    let tags = |values: Vec<String>| -> Vec<String> {
        // Calibre's tags never hold commas: a value with commas is several tags.
        values
            .iter()
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(str::to_owned)
            .collect()
    };
    metadata.tags = tags(sequence(DC, "subject"));
    if metadata.tags.is_empty() {
        metadata.tags = tags(sequence(PDF, "Keywords"));
    }
    let date = document
        .find_all(DC, "date")
        .into_iter()
        .flat_map(Node::items)
        .map(Node::simple)
        .find(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| first_simple(XMP, "CreateDate"));
    metadata.published = date.and_then(|date| parse_date(&date, &context.time_zone, context.today));
    metadata.identifiers = identifiers(document, &first_simple);
    let dates = [
        first_simple(XMP, "MetadataDate"),
        first_simple(XMP, "ModifyDate"),
    ]
    .into_iter()
    .flatten()
    .filter_map(|date| parse_date(&date, &context.time_zone, context.today));
    XmpFields {
        metadata,
        metadata_date: dates.max(),
    }
}

/// `calibre:series` with its `rdf:value` and `calibreSI:series_index`.
fn series(document: &Node) -> Option<Series> {
    document
        .find_all(CALIBRE, "series")
        .into_iter()
        .find_map(|item| {
            let name = item.find_all(RDF, "value").first()?.text.clone();
            if name.trim().is_empty() {
                return None;
            }
            let index = item
                .find_all(CALIBRE_SERIES_INDEX, "series_index")
                .into_iter()
                .find_map(|index| index.text.trim().parse::<f64>().ok())
                .filter(|index| index.is_finite())
                .unwrap_or(1.0);
            Some(Series { name, index })
        })
}

/// A `calibre:rating` in half stars: 0 to 10 counts, anything else is ignored.
fn rating(value: &str) -> Option<Rating> {
    let value: f64 = value.trim().parse().ok()?;
    if !(0.0..=10.0).contains(&value) {
        return None;
    }
    // In 0..=10 after the check, so the conversion is exact.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked to be within 0..=10"
    )]
    let half_stars = value.round() as u8;
    Rating::from_half_stars(half_stars)
}

/// Identifiers: `xmp:Identifier` entries, then `prism:`/`pdfx:` ISBN and DOI, then a DOI or
/// ISBN in `dc:identifier`.
fn identifiers(
    document: &Node,
    first_simple: &dyn Fn(&str, &str) -> Option<String>,
) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for property in document.find_all(XMP, "Identifier") {
        for item in property.items() {
            let value = item
                .find_all(RDF, "value")
                .first()
                .map(|value| value.text.clone());
            let scheme = item
                .find_all(XMP_ID_QUALIFIER, "Scheme")
                .first()
                .map(|scheme| scheme.text.clone());
            if let (Some(scheme), Some(value)) = (scheme, value) {
                let scheme = scheme.trim().to_lowercase().replace([':', ','], "");
                let value = value.trim().replace(',', "|");
                if !scheme.is_empty() && !value.is_empty() {
                    found.insert(scheme, value);
                }
            }
        }
    }
    for namespace in [PRISM, PDFX] {
        for scheme in ["isbn", "doi"] {
            if found.contains_key(scheme) {
                continue;
            }
            let value = first_simple(namespace, scheme).and_then(|value| match scheme {
                "isbn" => check_isbn(&value),
                _ => check_doi(&value),
            });
            if let Some(value) = value {
                found.insert(scheme.to_owned(), value);
            }
        }
    }
    let dc_identifier = first_simple(DC, "identifier");
    if !found.contains_key("doi")
        && let Some(doi) = dc_identifier.as_deref().and_then(check_doi)
    {
        found.insert("doi".to_owned(), doi);
    }
    if !found.contains_key("isbn")
        && let Some(isbn) = dc_identifier.as_deref().and_then(check_isbn)
    {
        found.insert("isbn".to_owned(), isbn);
    }
    found
}

/// Calibre's `check_isbn`: the digits (and `X`) of `text`, if they form a valid ISBN that is
/// not one digit repeated.
pub(crate) fn check_isbn(text: &str) -> Option<String> {
    let digits: String = text
        .to_uppercase()
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == 'X')
        .collect();
    let first = digits.chars().next()?;
    if digits.chars().all(|c| c == first) {
        return None;
    }
    valid_isbn(&digits).then_some(digits)
}

/// Calibre's `check_doi`: the first `10.NNNN/...` in `text`.
pub(crate) fn check_doi(text: &str) -> Option<String> {
    static DOI: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"10\.\d{4}/\S+").expect("valid regular expression")
    });
    DOI.find(text).map(|found| found.as_str().to_owned())
}

/// A new packet: `existing` (if any) without the properties LoreForge manages, plus a
/// description holding `metadata`, stamped with `now` as `xmp:MetadataDate`.
pub(crate) fn write(existing: Option<&Node>, metadata: &BookMetadata, now: Timestamp) -> Vec<u8> {
    let mut document = existing.cloned().unwrap_or_default();
    let has_rdf = !document.find_all(RDF, "RDF").is_empty();
    if has_rdf {
        remove_managed(&mut document);
    } else {
        document = Node::default();
    }
    let mut out = String::from("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n");
    let descriptions = descriptions(metadata, now);
    if has_rdf {
        for child in &document.children {
            serialize(child, 0, &descriptions, &mut out);
        }
    } else {
        out.push_str("<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n");
        let _ = writeln!(out, "  <rdf:RDF xmlns:rdf=\"{RDF}\">");
        for line in descriptions.lines() {
            let _ = writeln!(out, "    {line}");
        }
        out.push_str("  </rdf:RDF>\n</x:xmpmeta>\n");
    }
    out.push_str("<?xpacket end=\"w\"?>");
    out.into_bytes()
}

/// Drop every property LoreForge writes (as Calibre does before merging) from the
/// descriptions of the packet.
fn remove_managed(node: &mut Node) {
    if node.is(RDF, "Description") {
        node.children.retain(|property| {
            let managed = match property.namespace.as_str() {
                DC => MANAGED_DC.contains(&property.local.as_str()),
                XMP => matches!(property.local.as_str(), "MetadataDate" | "Identifier"),
                PRISM | PDFX => matches!(property.local.as_str(), "isbn" | "doi"),
                CALIBRE => true,
                _ => false,
            };
            !managed
        });
    }
    for child in &mut node.children {
        remove_managed(child);
    }
}

/// Write `node` (indented `depth` levels), inserting `extra` at the end of the first `rdf:RDF`.
fn serialize(node: &Node, depth: usize, extra: &str, out: &mut String) {
    let indent = "  ".repeat(depth);
    out.push_str(&indent);
    out.push('<');
    out.push_str(&node.name);
    for attribute in &node.attributes {
        out.push(' ');
        out.push_str(&attribute.name);
        out.push_str("=\"");
        push_attribute(out, &attribute.value);
        out.push('"');
    }
    let is_rdf = node.is(RDF, "RDF");
    if node.children.is_empty() && !is_rdf {
        if node.text.is_empty() {
            out.push_str("/>\n");
        } else {
            out.push('>');
            push_text(out, &node.text);
            let _ = writeln!(out, "</{}>", node.name);
        }
        return;
    }
    out.push_str(">\n");
    // Mixed content is not used in XMP; white space between elements is re-indented.
    if !node.text.trim().is_empty() {
        out.push_str(&indent);
        push_text(out, node.text.trim());
        out.push('\n');
    }
    for child in &node.children {
        serialize(child, depth + 1, extra, out);
    }
    if is_rdf {
        let inner = "  ".repeat(depth + 1);
        for line in extra.lines() {
            out.push_str(&inner);
            out.push_str(line);
            out.push('\n');
        }
    }
    let _ = writeln!(out, "{indent}</{}>", node.name);
}

/// LoreForge's fields as `rdf:Description` elements in Calibre's layout.
fn descriptions(metadata: &BookMetadata, now: Timestamp) -> String {
    [
        dublin_core(metadata),
        xmp_basic(metadata, now),
        isbn_aliases(metadata),
        calibre_fields(metadata),
    ]
    .concat()
}

/// An `rdf:Description` declaring `namespaces` (prefix, URI) around `body`, or nothing when
/// `body` is empty.
fn description(namespaces: &[(&str, &str)], body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    let mut out = format!("<rdf:Description xmlns:rdf=\"{RDF}\"");
    for (prefix, uri) in namespaces {
        let _ = write!(out, " xmlns:{prefix}=\"{uri}\"");
    }
    out.push_str(" rdf:about=\"\">\n");
    out.push_str(body);
    out.push_str("</rdf:Description>\n");
    out
}

/// Title, description, creators, subjects, publisher, date and languages.
fn dublin_core(metadata: &BookMetadata) -> String {
    let mut body = String::new();
    let alt = |out: &mut String, name: &str, value: &str| {
        let _ = write!(
            out,
            "  <dc:{name}>\n    <rdf:Alt>\n      <rdf:li xml:lang=\"x-default\">"
        );
        push_text(out, value);
        let _ = writeln!(out, "</rdf:li>\n    </rdf:Alt>\n  </dc:{name}>");
    };
    let list = |out: &mut String, name: &str, kind: &str, values: &[String]| {
        if values.is_empty() {
            return;
        }
        let _ = writeln!(out, "  <dc:{name}>\n    <rdf:{kind}>");
        for value in values {
            out.push_str("      <rdf:li>");
            push_text(out, value);
            out.push_str("</rdf:li>\n");
        }
        let _ = writeln!(out, "    </rdf:{kind}>\n  </dc:{name}>");
    };
    if let Some(title) = &metadata.title {
        alt(&mut body, "title", title);
    }
    if let Some(comments) = &metadata.comments {
        alt(&mut body, "description", comments);
    }
    list(&mut body, "creator", "Seq", &metadata.authors);
    list(&mut body, "subject", "Bag", &metadata.tags);
    let publisher: Vec<String> = metadata.publisher.iter().cloned().collect();
    list(&mut body, "publisher", "Bag", &publisher);
    let dates: Vec<String> = metadata
        .published
        .iter()
        .map(Timestamp::to_string)
        .collect();
    list(&mut body, "date", "Seq", &dates);
    let languages: Vec<String> = metadata
        .languages
        .iter()
        .map(|code| two_letter(code))
        .collect();
    list(&mut body, "language", "Bag", &languages);
    description(&[("dc", DC)], &body)
}

/// Identifiers and the metadata date.
fn xmp_basic(metadata: &BookMetadata, now: Timestamp) -> String {
    let mut body = String::new();
    if !metadata.identifiers.is_empty() {
        body.push_str("  <xmp:Identifier>\n    <rdf:Bag>\n");
        for (scheme, value) in &metadata.identifiers {
            body.push_str("      <rdf:li rdf:parseType=\"Resource\">\n        <xmpidq:Scheme>");
            push_text(&mut body, scheme);
            body.push_str("</xmpidq:Scheme>\n        <rdf:value>");
            push_text(&mut body, value);
            body.push_str("</rdf:value>\n      </rdf:li>\n");
        }
        body.push_str("    </rdf:Bag>\n  </xmp:Identifier>\n");
    }
    let _ = writeln!(body, "  <xmp:MetadataDate>{now}</xmp:MetadataDate>");
    description(&[("xmp", XMP), ("xmpidq", XMP_ID_QUALIFIER)], &body)
}

/// The ISBN again as `prism:isbn` and `pdfx:isbn`, which other tools read.
fn isbn_aliases(metadata: &BookMetadata) -> String {
    let Some(isbn) = metadata.identifiers.get("isbn") else {
        return String::new();
    };
    [("prism", PRISM), ("pdfx", PDFX)]
        .iter()
        .map(|&(prefix, namespace)| {
            let mut body = format!("  <{prefix}:isbn>");
            push_text(&mut body, isbn);
            let _ = writeln!(body, "</{prefix}:isbn>");
            description(&[(prefix, namespace)], &body)
        })
        .collect()
}

/// Rating, series and sorts in Calibre's own namespace.
fn calibre_fields(metadata: &BookMetadata) -> String {
    let mut body = String::new();
    let simple = |out: &mut String, name: &str, value: &str| {
        let _ = write!(out, "  <calibre:{name}>");
        push_text(out, value);
        let _ = writeln!(out, "</calibre:{name}>");
    };
    if let Some(rating) = metadata.rating {
        simple(&mut body, "rating", &rating.half_stars().to_string());
    }
    if let Some(series) = &metadata.series {
        body.push_str("  <calibre:series rdf:parseType=\"Resource\">\n    <rdf:value>");
        push_text(&mut body, &series.name);
        // The shortest exact form: Calibre's two decimals would round an index like 1.125.
        let _ = writeln!(
            body,
            "</rdf:value>\n    <calibreSI:series_index>{}</calibreSI:series_index>\n  </calibre:series>",
            series.index
        );
    }
    if let Some(sort) = &metadata.title_sort {
        simple(&mut body, "title_sort", sort);
    }
    if let Some(sort) = &metadata.author_sort {
        simple(&mut body, "author_sort", sort);
    }
    description(
        &[("calibre", CALIBRE), ("calibreSI", CALIBRE_SERIES_INDEX)],
        &body,
    )
}

/// The two-letter form of a language code when it has one, as Calibre writes XMP.
fn two_letter(code: &str) -> String {
    isolang::Language::from_639_3(code)
        .and_then(|language| language.to_639_1())
        .map_or_else(|| code.to_owned(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> ReadContext {
        ReadContext::at(
            "2026-12-18T12:00:00Z".parse().expect("timestamp"),
            jiff::tz::TimeZone::fixed(jiff::tz::offset(-6)),
        )
    }

    /// The packet Calibre 9.20 wrote for a test book, abridged.
    const CALIBRE_PACKET: &str = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" rdf:about="">
      <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Dune: Part One</rdf:li></rdf:Alt></dc:title>
      <dc:description><rdf:Alt><rdf:li xml:lang="x-default">&lt;p&gt;Spice&lt;/p&gt;</rdf:li></rdf:Alt></dc:description>
      <dc:creator><rdf:Seq><rdf:li>Frank Herbert</rdf:li><rdf:li>Brian Herbert</rdf:li></rdf:Seq></dc:creator>
      <dc:subject><rdf:Bag><rdf:li>sf</rdf:li><rdf:li>classic</rdf:li></rdf:Bag></dc:subject>
      <dc:publisher><rdf:Bag><rdf:li>Ace</rdf:li></rdf:Bag></dc:publisher>
      <dc:date><rdf:Seq><rdf:li>1965-08-01T00:00:00-05:00</rdf:li></rdf:Seq></dc:date>
      <dc:language><rdf:Bag><rdf:li>en</rdf:li></rdf:Bag></dc:language>
    </rdf:Description>
    <rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:xmpidq="http://ns.adobe.com/xmp/Identifier/qual/1.0/" rdf:about="">
      <xmp:Identifier><rdf:Bag>
        <rdf:li rdf:parseType="Resource"><xmpidq:Scheme>isbn</xmpidq:Scheme><rdf:value>9780441013593</rdf:value></rdf:li>
        <rdf:li rdf:parseType="Resource"><xmpidq:Scheme>goodreads</xmpidq:Scheme><rdf:value>123</rdf:value></rdf:li>
      </rdf:Bag></xmp:Identifier>
      <xmp:MetadataDate>2026-12-18T07:46:23.033544-06:00</xmp:MetadataDate>
      <xmp:CreatorTool>Some Tool</xmp:CreatorTool>
    </rdf:Description>
    <rdf:Description xmlns:calibre="http://calibre-ebook.com/xmp-namespace" xmlns:calibreSI="http://calibre-ebook.com/xmp-namespace-series-index" rdf:about="">
      <calibre:rating>8</calibre:rating>
      <calibre:series rdf:parseType="Resource"><rdf:value>Dune</rdf:value><calibreSI:series_index>1.50</calibreSI:series_index></calibre:series>
      <calibre:title_sort>Dune Part One</calibre:title_sort>
      <calibre:author_sort>Herbert, Frank &amp; Herbert, Brian</calibre:author_sort>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;

    fn expected() -> BookMetadata {
        BookMetadata {
            title: Some("Dune: Part One".to_owned()),
            title_sort: Some("Dune Part One".to_owned()),
            authors: vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()],
            author_sort: Some("Herbert, Frank & Herbert, Brian".to_owned()),
            tags: vec!["sf".to_owned(), "classic".to_owned()],
            series: Some(Series {
                name: "Dune".to_owned(),
                index: 1.5,
            }),
            publisher: Some("Ace".to_owned()),
            published: Some("1965-08-01T05:00:00Z".parse().expect("timestamp")),
            languages: vec!["eng".to_owned()],
            identifiers: BTreeMap::from([
                ("goodreads".to_owned(), "123".to_owned()),
                ("isbn".to_owned(), "9780441013593".to_owned()),
            ]),
            comments: Some("<p>Spice</p>".to_owned()),
            rating: Rating::from_half_stars(8),
        }
    }

    #[test]
    fn calibre_packets_read_back() {
        let document = parse(CALIBRE_PACKET.as_bytes()).expect("well-formed");

        let fields = read(&document, &context());

        assert_eq!(fields.metadata, expected());
        assert_eq!(
            fields.metadata_date.map(|date| date.to_string()).as_deref(),
            Some("2026-12-18T13:46:23.033544Z")
        );
    }

    #[test]
    fn written_packets_read_back_and_keep_other_properties() {
        let existing = parse(CALIBRE_PACKET.as_bytes()).expect("well-formed");
        let changed = BookMetadata {
            title: Some("Children <of> Dune".to_owned()),
            tags: Vec::new(),
            ..expected()
        };
        let now: Timestamp = "2026-12-18T12:00:00Z".parse().expect("timestamp");

        let written = write(Some(&existing), &changed, now);
        let document = parse(&written).expect("written packet is well-formed");
        let fields = read(&document, &context());

        assert_eq!(fields.metadata, changed);
        assert_eq!(fields.metadata_date, Some(now));
        assert_eq!(document.find_all(XMP, "CreatorTool").len(), 1);
        assert_eq!(document.find_all(DC, "title").len(), 1);
    }

    #[test]
    fn fresh_packets_are_well_formed() {
        let now: Timestamp = "2026-12-18T12:00:00Z".parse().expect("timestamp");

        let written = write(None, &expected(), now);
        let document = parse(&written).expect("well-formed");

        assert_eq!(read(&document, &context()).metadata, expected());
    }

    #[test]
    fn identifier_checks_follow_calibre() {
        assert_eq!(
            check_isbn("978-0-441-01359-3").as_deref(),
            Some("9780441013593")
        );
        assert_eq!(check_isbn("0000000000"), None);
        assert_eq!(
            check_doi("see doi:10.1000/xyz123 here").as_deref(),
            Some("10.1000/xyz123")
        );
    }

    #[test]
    fn malformed_packets_are_rejected() {
        assert!(parse(b"<x:xmpmeta><unclosed>").is_none());
    }
}
