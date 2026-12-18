//! Writing metadata into a package: the elements that carry [`BookMetadata`] fields are
//! replaced, everything else is copied byte for byte.

use std::collections::HashSet;
// `as _` brings the trait's `write!` support into scope without naming it. Writing into a
// `String` cannot fail, so each `write!` discards its `fmt::Result` with `let _ =`.
use std::fmt::Write as _;

use jiff::Timestamp;

use super::read::{Refines, creator_role, identifier, is_author_role};
use super::tree::{DC_NS, Element, OPF_NS, Package};
use crate::BookMetadata;
use crate::xml::{push_attribute, push_text};

/// Calibre's own metas, replaced on every write.
const MANAGED_METAS: [&str; 4] = [
    "calibre:title_sort",
    "calibre:series",
    "calibre:series_index",
    "calibre:rating",
];

/// The prefix EPUB 3 packages need to declare for `calibre:` properties.
const CALIBRE_PREFIX: &str = "calibre: https://calibre-ebook.com";

/// Build the new document text.
pub(super) fn write(
    text: &str,
    mut package: Package,
    metadata: &BookMetadata,
    now: Timestamp,
) -> String {
    // Taking the package by value lets the id set move out instead of being copied.
    let mut ids: HashSet<String> = std::mem::take(&mut package.ids);
    let package = &package;
    let kept = kept_children(package);
    let mut extra_namespaces = String::new();
    let dc = prefix_for(
        package.dc_prefix.as_deref(),
        "dc",
        DC_NS,
        &mut extra_namespaces,
    );
    let lines = if package.version3 {
        let meta = format!("{}meta", package.metadata_prefix);
        Lines::epub3(metadata, &dc, &meta, &mut ids, now)
    } else {
        let opf = prefix_for(
            package.opf_prefix.as_deref(),
            "opf",
            OPF_NS,
            &mut extra_namespaces,
        );
        let meta = format!("{}meta", package.metadata_prefix);
        Lines::epub2(metadata, &dc, &opf, &meta)
    };

    let first_child_start = package.children.first().map_or_else(
        || {
            package
                .metadata_close
                .as_ref()
                .map_or(package.metadata_tag.end, |close| close.start)
        },
        |child| child.span.start,
    );
    let indent = indentation(&text[package.metadata_tag.end..first_child_start]).unwrap_or("    ");
    let close_indent = indentation(&text[..package.metadata_tag.start]).unwrap_or("");

    let mut out = String::with_capacity(text.len() + lines.0.len() * 64);
    out.push_str(&text[..package.opening_tag.start]);
    let opening_tag = &text[package.opening_tag.clone()];
    if package.version3 && metadata.rating.is_some() {
        out.push_str(&with_calibre_prefix(opening_tag, package.prefix.as_deref()));
    } else {
        out.push_str(opening_tag);
    }
    out.push_str(&text[package.opening_tag.end..package.metadata_tag.start]);
    out.push_str(&with_attributes(
        &text[package.metadata_tag.clone()],
        &extra_namespaces,
    ));
    for child in kept {
        out.push('\n');
        out.push_str(indent);
        out.push_str(&text[child.span.clone()]);
    }
    for line in &lines.0 {
        out.push('\n');
        out.push_str(indent);
        out.push_str(line);
    }
    out.push('\n');
    out.push_str(close_indent);
    if let Some(close) = &package.metadata_close {
        out.push_str(&text[close.clone()]);
        out.push_str(&text[close.end..]);
    } else {
        out.push_str("</");
        out.push_str(&package.metadata_prefix);
        out.push_str("metadata>");
        out.push_str(&text[package.metadata_tag.end..]);
    }
    out
}

/// The children that carry no [`BookMetadata`] field, in document order.
fn kept_children(package: &Package) -> Vec<&Element> {
    let refines = Refines::of(package);
    let managed: Vec<bool> = package
        .children
        .iter()
        .map(|element| is_managed(element, package, &refines))
        .collect();
    let removed_ids: HashSet<&str> = package
        .children
        .iter()
        .zip(&managed)
        .filter(|(_, managed)| **managed)
        .filter_map(|(element, _)| element.attr("id"))
        .collect();
    package
        .children
        .iter()
        .zip(managed)
        .filter(|(element, managed)| {
            let refines_removed = element
                .attr("refines")
                .and_then(|target| target.strip_prefix('#'))
                .is_some_and(|target| removed_ids.contains(target));
            !managed && !refines_removed
        })
        .map(|(element, _)| element)
        .collect()
}

/// Whether an element carries a field that writing replaces (the same elements reading uses).
fn is_managed(element: &Element, package: &Package, refines: &Refines<'_>) -> bool {
    if element.is_dc("creator") {
        return is_author_role(creator_role(element, refines));
    }
    if element.is_dc("identifier") {
        // The package's own unique identifier stays; one without an id never is it.
        let is_unique = element
            .attr("id")
            .is_some_and(|id| Some(id) == package.unique_id.as_deref());
        return !is_unique && identifier(element, package.version3).is_some();
    }
    if [
        "title",
        "subject",
        "publisher",
        "description",
        "date",
        "language",
    ]
    .iter()
    .any(|local| element.is_dc(local))
    {
        return true;
    }
    let Some((key, _)) = element.meta_entry() else {
        return false;
    };
    if element.attr("refines").is_some() {
        return false;
    }
    MANAGED_METAS.contains(&key)
        || (package.version3
            && (key == "dcterms:modified"
                || (key == "belongs-to-collection"
                    && refines.get(element, "collection-type") == Some("series"))))
}

/// The prefix to use for `namespace`: the declared one, or `fallback`, declared through
/// `extra_namespaces` on the metadata element.
fn prefix_for(
    declared: Option<&str>,
    fallback: &str,
    namespace: &str,
    extra_namespaces: &mut String,
) -> String {
    if let Some(prefix) = declared {
        return prefix.to_owned();
    }
    let _ = write!(extra_namespaces, " xmlns:{fallback}=\"{namespace}\"");
    fallback.to_owned()
}

/// The whitespace after the last line break in `text`, if `text` ends in indentation.
fn indentation(text: &str) -> Option<&str> {
    let (_, last) = text.rsplit_once('\n')?;
    last.chars().all(|c| c == ' ' || c == '\t').then_some(last)
}

/// A start tag with `extra` (already formatted attributes) added; an empty-element tag
/// (`<metadata/>`) becomes a start tag.
fn with_attributes(tag: &str, extra: &str) -> String {
    let body = tag
        .strip_suffix("/>")
        .map_or_else(|| tag.strip_suffix('>').unwrap_or(tag), str::trim_end);
    format!("{body}{extra}>")
}

/// The package start tag with the `calibre:` prefix declared.
fn with_calibre_prefix(tag: &str, current: Option<&str>) -> String {
    match current {
        Some(value) if value.split_whitespace().any(|word| word == "calibre:") => tag.to_owned(),
        Some(_) => {
            // Insert before the closing quote of the existing `prefix` attribute.
            let found = tag.match_indices("prefix").find_map(|(offset, _)| {
                let before = tag[..offset].chars().last()?;
                let rest = tag[offset + "prefix".len()..]
                    .trim_start()
                    .strip_prefix('=')?;
                let rest = rest.trim_start();
                let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
                let value_start = tag.len() - rest.len() + 1;
                let value_end = value_start + tag[value_start..].find(quote)?;
                before.is_whitespace().then_some(value_end)
            });
            match found {
                Some(end) => format!("{} {CALIBRE_PREFIX}{}", &tag[..end], &tag[end..]),
                None => tag.to_owned(),
            }
        }
        None => with_attributes(tag, &format!(" prefix=\"{CALIBRE_PREFIX}\"")),
    }
}

/// The new metadata elements, one per line.
struct Lines(Vec<String>);

impl Lines {
    /// Calibre's EPUB 2 form.
    fn epub2(metadata: &BookMetadata, dc: &str, opf: &str, meta: &str) -> Self {
        let mut lines = Self(Vec::new());
        if let Some(title) = &metadata.title {
            lines.element(&format!("{dc}:title"), &[], title);
        }
        for (position, author) in metadata.authors.iter().enumerate() {
            let role = (format!("{opf}:role"), "aut");
            let sort = metadata.author_sort.as_deref().filter(|_| position == 0);
            let file_as = format!("{opf}:file-as");
            let mut attributes = vec![(role.0.as_str(), role.1)];
            if let Some(sort) = sort {
                attributes.push((file_as.as_str(), sort));
            }
            lines.element(&format!("{dc}:creator"), &attributes, author);
        }
        lines.common(metadata, dc, |scheme, value| {
            (
                vec![(format!("{opf}:scheme"), scheme.to_ascii_uppercase())],
                value.to_owned(),
            )
        });
        if let Some(sort) = &metadata.title_sort {
            lines.meta_pair(meta, "calibre:title_sort", sort);
        }
        if let Some(series) = &metadata.series {
            lines.meta_pair(meta, "calibre:series", &series.name);
            lines.meta_pair(meta, "calibre:series_index", &series.index.to_string());
        }
        if let Some(rating) = metadata.rating {
            lines.meta_pair(meta, "calibre:rating", &rating.half_stars().to_string());
        }
        lines
    }

    /// The EPUB 3 form, with `refines` for sorts and roles and a collection for the series.
    fn epub3(
        metadata: &BookMetadata,
        dc: &str,
        meta: &str,
        ids: &mut HashSet<String>,
        now: Timestamp,
    ) -> Self {
        let mut lines = Self(Vec::new());
        if let Some(title) = &metadata.title {
            let id = fresh_id("title", ids);
            lines.element(&format!("{dc}:title"), &[("id", &id)], title);
            if let Some(sort) = &metadata.title_sort {
                lines.refine(meta, &id, "file-as", None, sort);
            }
        } else if let Some(sort) = &metadata.title_sort {
            lines.meta_pair(meta, "calibre:title_sort", sort);
        }
        // One sort per author when the combined sort splits into as many parts, as Calibre
        // writes it; otherwise the whole sort goes on the first author.
        let sorts: Vec<&str> = metadata
            .author_sort
            .as_deref()
            .map_or_else(Vec::new, |sort| sort.split(" & ").collect());
        let per_author = sorts.len() == metadata.authors.len();
        for (position, author) in metadata.authors.iter().enumerate() {
            let id = fresh_id("creator", ids);
            lines.element(&format!("{dc}:creator"), &[("id", &id)], author);
            lines.refine(meta, &id, "role", Some("marc:relators"), "aut");
            let sort = if per_author {
                sorts.get(position).copied()
            } else {
                metadata.author_sort.as_deref().filter(|_| position == 0)
            };
            if let Some(sort) = sort {
                lines.refine(meta, &id, "file-as", None, sort);
            }
        }
        lines.common(metadata, dc, |scheme, value| {
            (Vec::new(), format!("{scheme}:{value}"))
        });
        if let Some(series) = &metadata.series {
            let id = fresh_id("series", ids);
            let mut line = format!("<{meta} property=\"belongs-to-collection\" id=\"");
            push_attribute(&mut line, &id);
            line.push_str("\">");
            push_text(&mut line, &series.name);
            let _ = write!(line, "</{meta}>");
            lines.0.push(line);
            lines.refine(meta, &id, "collection-type", None, "series");
            lines.refine(meta, &id, "group-position", None, &series.index.to_string());
        }
        if let Some(rating) = metadata.rating {
            lines.property(meta, "calibre:rating", &rating.half_stars().to_string());
        }
        lines.property(
            meta,
            "dcterms:modified",
            &now.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
        );
        lines
    }

    /// Fields written the same way in both versions; `identifier` gives an identifier's
    /// attributes and text.
    fn common(
        &mut self,
        metadata: &BookMetadata,
        dc: &str,
        identifier: impl Fn(&str, &str) -> (Vec<(String, String)>, String),
    ) {
        for code in &metadata.languages {
            self.element(&format!("{dc}:language"), &[], &language_tag(code));
        }
        for (scheme, value) in &metadata.identifiers {
            let (attributes, text) = identifier(scheme, value);
            let attributes: Vec<(&str, &str)> = attributes
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect();
            self.element(&format!("{dc}:identifier"), &attributes, &text);
        }
        if let Some(publisher) = &metadata.publisher {
            self.element(&format!("{dc}:publisher"), &[], publisher);
        }
        for tag in &metadata.tags {
            self.element(&format!("{dc}:subject"), &[], tag);
        }
        if let Some(comments) = &metadata.comments {
            self.element(&format!("{dc}:description"), &[], comments);
        }
        if let Some(published) = metadata.published {
            // An explicit offset, so readers do not apply their own time zone.
            let date = published.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string();
            self.element(&format!("{dc}:date"), &[], &date);
        }
    }

    fn element(&mut self, name: &str, attributes: &[(&str, &str)], text: &str) {
        let mut line = format!("<{name}");
        for (key, value) in attributes {
            line.push(' ');
            line.push_str(key);
            line.push_str("=\"");
            push_attribute(&mut line, value);
            line.push('"');
        }
        line.push('>');
        push_text(&mut line, text);
        let _ = write!(line, "</{name}>");
        self.0.push(line);
    }

    /// `<meta name="key" content="value"/>`.
    fn meta_pair(&mut self, meta: &str, key: &str, value: &str) {
        let mut line = format!("<{meta} name=\"{key}\" content=\"");
        push_attribute(&mut line, value);
        line.push_str("\"/>");
        self.0.push(line);
    }

    /// `<meta property="key">value</meta>`.
    fn property(&mut self, meta: &str, key: &str, value: &str) {
        let mut line = format!("<{meta} property=\"{key}\">");
        push_text(&mut line, value);
        let _ = write!(line, "</{meta}>");
        self.0.push(line);
    }

    /// `<meta refines="#id" property="property">value</meta>`.
    fn refine(&mut self, meta: &str, id: &str, property: &str, scheme: Option<&str>, value: &str) {
        let mut line = format!("<{meta} refines=\"#");
        push_attribute(&mut line, id);
        let _ = write!(line, "\" property=\"{property}\"");
        if let Some(scheme) = scheme {
            let _ = write!(line, " scheme=\"{scheme}\"");
        }
        line.push('>');
        push_text(&mut line, value);
        let _ = write!(line, "</{meta}>");
        self.0.push(line);
    }
}

/// An id based on `base` that no element in the document uses yet; it is then reserved.
fn fresh_id(base: &str, ids: &mut HashSet<String>) -> String {
    let mut candidate = format!("lf-{base}");
    let mut counter = 1;
    while ids.contains(&candidate) {
        counter += 1;
        candidate = format!("lf-{base}-{counter}");
    }
    ids.insert(candidate.clone());
    candidate
}

/// The language tag written for an ISO 639-2/3 code: the two-letter code where one exists.
fn language_tag(code: &str) -> String {
    isolang::Language::from_639_3(code)
        .and_then(|language| language.to_639_1())
        .map_or_else(|| code.to_owned(), str::to_owned)
}
