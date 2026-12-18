//! Writing metadata into a DOCX package: the core properties, the company in the application
//! properties, and the relationships and content types for parts that have to be created.

use std::io::{Read, Seek};

use zip::ZipArchive;

use super::package::{
    CONTENT_TYPES, CORE_TYPE, DEFAULT_APP, DEFAULT_CORE, Flavor, Parts, RELATIONSHIPS, part_text,
};
use super::{CP, DC, KEYWORD_SEPARATORS};
use crate::tree::{Element, Name, Node, Root, parse_root};
use crate::xml::declaration_end;
use crate::{BookMetadata, FormatError};

/// The XML declaration of every part LoreForge writes, which is always UTF-8.
const DECLARATION: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
/// Dublin Core terms, for dates.
const DCTERMS: &str = "http://purl.org/dc/terms/";
/// The XML Schema instance namespace, which typed dates use.
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
/// The core properties in the order Word writes them (the schema allows any order).
const CORE_ORDER: [Name<'static>; 15] = [
    (DC, "title"),
    (DC, "subject"),
    (DC, "creator"),
    (CP, "keywords"),
    (DC, "description"),
    (CP, "lastModifiedBy"),
    (CP, "revision"),
    (CP, "lastPrinted"),
    (DCTERMS, "created"),
    (DCTERMS, "modified"),
    (CP, "category"),
    (CP, "contentStatus"),
    (DC, "language"),
    (DC, "identifier"),
    (CP, "version"),
];
/// The core properties LoreForge writes. Subjects are removed: Calibre reads them as tags,
/// which LoreForge keeps in the keywords.
const CORE_MANAGED: [Name<'static>; 6] = [
    (DC, "title"),
    (DC, "subject"),
    (DC, "creator"),
    (CP, "keywords"),
    (DC, "description"),
    (DC, "language"),
];
/// The content type of core properties.
const CORE_CONTENT_TYPE: &str = "application/vnd.openxmlformats-package.core-properties+xml";
/// The content type of application properties.
const APP_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.extended-properties+xml";

/// A part to replace or add, by name.
pub(super) type Change = (String, Vec<u8>);

/// The parts of `archive` that change when `metadata` is written into it.
///
/// # Errors
///
/// [`FormatError::Xml`] if a part LoreForge edits is malformed, [`FormatError::Zip`] or
/// [`FormatError::Io`] if one cannot be read.
pub(super) fn changes<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    parts: &Parts,
    metadata: &BookMetadata,
) -> Result<Vec<Change>, FormatError> {
    let mut changes = Vec::with_capacity(4);
    // Parts created here, which need a relationship and a content type.
    let mut new_relationships: Vec<(&str, &str)> = Vec::new();
    let mut new_content_types: Vec<(String, &str)> = Vec::new();

    let core_name = parts.core.clone().unwrap_or_else(|| {
        new_relationships.push((CORE_TYPE, DEFAULT_CORE));
        DEFAULT_CORE.to_owned()
    });
    let core = if let Some(text) = part_text(archive, &core_name)? {
        edit_part(&text, "the DOCX core properties", |root| {
            write_core(root, metadata);
        })?
    } else {
        new_content_types.push((core_name.clone(), CORE_CONTENT_TYPE));
        new_part(&core_root(metadata))
    };
    changes.push((core_name, core));

    let app_text = match parts.app.as_deref() {
        Some(app) => part_text(archive, app)?,
        None => None,
    };
    match (app_text, &metadata.publisher) {
        (Some(text), _) => {
            let app = edit_part(&text, "the DOCX application properties", |root| {
                write_company(root, metadata.publisher.as_deref());
            })?;
            changes.push((parts.app.clone().unwrap_or_default(), app));
        }
        (None, Some(publisher)) => {
            let name = parts.app.clone().unwrap_or_else(|| {
                new_relationships.push((parts.flavor.app_type, DEFAULT_APP));
                DEFAULT_APP.to_owned()
            });
            new_content_types.push((name.clone(), APP_CONTENT_TYPE));
            changes.push((name, new_part(&app_root(parts.flavor, publisher))));
        }
        (None, None) => {}
    }

    if !new_relationships.is_empty() {
        let relationships = edit_part(
            &parts.relationships,
            "the DOCX package relationships",
            |root| {
                add_relationships(root, &new_relationships);
            },
        )?;
        changes.push((RELATIONSHIPS.to_owned(), relationships));
    }
    if !new_content_types.is_empty()
        && let Some(text) = part_text(archive, CONTENT_TYPES)?
    {
        let content_types = edit_part(&text, "the DOCX content types", |root| {
            add_content_types(root, &new_content_types);
        })?;
        changes.push((CONTENT_TYPES.to_owned(), content_types));
    }
    Ok(changes)
}

/// The part `text` with its root changed by `edit`, as UTF-8 with a UTF-8 declaration.
pub(super) fn edit_part(
    text: &str,
    document: &'static str,
    edit: impl FnOnce(&mut Element),
) -> Result<Vec<u8>, FormatError> {
    let Root { mut element, range } = parse_root(text, document)?;
    edit(&mut element);
    let mut out = String::with_capacity(text.len() + 512);
    out.push_str(DECLARATION);
    out.push_str(&text[declaration_end(text).min(range.start)..range.start]);
    element.write_to(&mut out);
    out.push_str(&text[range.end..]);
    Ok(out.into_bytes())
}

/// A new part holding `root`.
fn new_part(root: &Element) -> Vec<u8> {
    let mut out = String::with_capacity(1024);
    out.push_str(DECLARATION);
    out.push_str("\r\n");
    root.write_to(&mut out);
    out.into_bytes()
}

/// The prefix `root` uses for `namespace`, declaring `preferred` for it on the root if it has
/// none.
fn prefix_for(root: &mut Element, namespace: &str, preferred: &str) -> Option<String> {
    if let Some(prefix) = root.declared_prefix(namespace) {
        return (!prefix.is_empty()).then(|| prefix.to_owned());
    }
    root.attributes
        .push((format!("xmlns:{preferred}"), namespace.to_owned()));
    Some(preferred.to_owned())
}

/// An element `local` in `namespace`, written with `prefix`, holding `text`.
fn text_element(namespace: &str, prefix: Option<&str>, local: &str, text: &str) -> Element {
    let mut element = Element::new(namespace, prefix, local);
    element.children.push(Node::Text(text.to_owned()));
    element
}

/// Replace the managed core properties in `root` with `metadata`.
pub(super) fn write_core(root: &mut Element, metadata: &BookMetadata) {
    let dc = prefix_for(root, DC, "dc");
    let cp = prefix_for(root, CP, "cp");
    let new_dc = |local: &str, text: &str| text_element(DC, dc.as_deref(), local, text);
    let mut elements = Vec::with_capacity(5);
    if let Some(title) = &metadata.title {
        elements.push(new_dc("title", title));
    }
    if !metadata.authors.is_empty() {
        elements.push(new_dc("creator", &metadata.authors.join(" & ")));
    }
    if !metadata.tags.is_empty() {
        // Separators inside a tag would split it when read, so they become underscores, as
        // Calibre writes them.
        let keywords = metadata
            .tags
            .iter()
            .map(|tag| tag.replace(KEYWORD_SEPARATORS, "_"))
            .collect::<Vec<_>>()
            .join(", ");
        elements.push(text_element(CP, cp.as_deref(), "keywords", &keywords));
    }
    if let Some(comments) = &metadata.comments {
        elements.push(new_dc("description", comments));
    }
    if let Some(language) = metadata.languages.first() {
        let code = isolang::Language::from_639_3(language)
            .and_then(|language| language.to_639_1())
            .unwrap_or(language);
        elements.push(new_dc("language", code));
    }
    let indent = root.child_indent("");
    root.update(&CORE_ORDER, &CORE_MANAGED, elements, &indent, "");
}

/// New core properties holding `metadata`.
fn core_root(metadata: &BookMetadata) -> Element {
    let mut root = Element::new(CP, Some("cp"), "coreProperties");
    root.attributes = [("cp", CP), ("dc", DC), ("dcterms", DCTERMS), ("xsi", XSI)]
        .iter()
        .map(|(prefix, namespace)| (format!("xmlns:{prefix}"), (*namespace).to_owned()))
        .collect();
    write_core(&mut root, metadata);
    root
}

/// Set the company in the application properties `root` to `publisher`, or remove it.
fn write_company(root: &mut Element, publisher: Option<&str>) {
    let namespace = root.namespace.clone().unwrap_or_default();
    let prefix = root
        .name
        .split_once(':')
        .map(|(prefix, _)| prefix.to_owned());
    let elements = publisher
        .map(|publisher| text_element(&namespace, prefix.as_deref(), "Company", publisher))
        .into_iter()
        .collect();
    let indent = root.child_indent("");
    root.update(&[], &[(&namespace, "Company")], elements, &indent, "");
}

/// New application properties naming `publisher` as the company.
fn app_root(flavor: Flavor, publisher: &str) -> Element {
    let mut root = Element::new(flavor.app_namespace, None, "Properties");
    root.attributes
        .push(("xmlns".to_owned(), flavor.app_namespace.to_owned()));
    write_company(&mut root, Some(publisher));
    root
}

/// Add a relationship of each `(type, target)` to the package relationships `root`, with ids
/// not yet in use.
fn add_relationships(root: &mut Element, relationships: &[(&str, &str)]) {
    let namespace = root.namespace.clone().unwrap_or_default();
    let prefix = root
        .name
        .split_once(':')
        .map(|(prefix, _)| prefix.to_owned());
    let indent = root.child_indent("");
    let mut number = 1;
    for &(kind, target) in relationships {
        let id = loop {
            let id = format!("rId{number}");
            number += 1;
            if !root
                .elements()
                .any(|element| element.attribute("Id") == Some(id.as_str()))
            {
                break id;
            }
        };
        let mut relationship = Element::new(&namespace, prefix.as_deref(), "Relationship");
        relationship.attributes = vec![
            ("Id".to_owned(), id),
            ("Type".to_owned(), kind.to_owned()),
            ("Target".to_owned(), target.to_owned()),
        ];
        let at = root.insertion_point(&[], (&namespace, "Relationship"));
        root.insert_indented(at, relationship, &indent);
    }
}

/// Add an override of each `(part, content type)` to the content types `root`, unless it has
/// one for that part already.
fn add_content_types(root: &mut Element, content_types: &[(String, &str)]) {
    let namespace = root.namespace.clone().unwrap_or_default();
    let prefix = root
        .name
        .split_once(':')
        .map(|(prefix, _)| prefix.to_owned());
    let indent = root.child_indent("");
    for (part, content_type) in content_types {
        let part_name = format!("/{part}");
        let present = root.elements().any(|element| {
            element.local == "Override"
                && element
                    .attribute("PartName")
                    .is_some_and(|name| name.eq_ignore_ascii_case(&part_name))
        });
        if present {
            continue;
        }
        let mut entry = Element::new(&namespace, prefix.as_deref(), "Override");
        entry.attributes = vec![
            ("PartName".to_owned(), part_name),
            ("ContentType".to_owned(), (*content_type).to_owned()),
        ];
        let at = root.insertion_point(&[], (&namespace, "Override"));
        root.insert_indented(at, entry, &indent);
    }
}
