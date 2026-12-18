//! A Word document's cover, as Calibre finds it: the first image of a drawing, in document
//! order, that is shaped like a cover (height 0.8 to 1.8 times the width) and large enough
//! (at least 160,000 pixels).

use std::collections::HashMap;
use std::io::{Read, Seek};

use encoding_rs::UTF_8;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, XmlVersion};
use zip::ZipArchive;

use super::package::{RELATIONSHIPS, part_text};
use crate::FormatError;
use crate::archive::entry_bytes;
use crate::cover::{Cover, dimensions};
use crate::tree::{invalid, parse_root};
use crate::xml::decode_xml;

/// How errors name the main document.
const DOCUMENT: &str = "the DOCX main document";
/// The relationship type naming the main document ends with this, in both flavors.
const DOCUMENT_TYPE_SUFFIX: &str = "/officeDocument";
/// The namespaces of relationship ids (`r:embed`), transitional and strict.
const RELATIONSHIP_NAMESPACES: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    "http://purl.oclc.org/ooxml/officeDocument/relationships",
];
/// The smallest cover Calibre accepts, in pixels.
const MIN_AREA: u64 = 160_000;

/// The cover of the DOCX `archive`.
pub(super) fn cover<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Option<Cover>, FormatError> {
    let Some(document) = main_document(archive)? else {
        return Ok(None);
    };
    let targets = relationship_targets(archive, &document)?;
    let Some(bytes) = entry_bytes(archive, &document)? else {
        return Ok(None);
    };
    let text = decode_xml(&bytes, UTF_8);
    let mut reader = NsReader::from_str(&text);
    // Whether each open element is a drawing, and for each open drawing whether its first
    // image has been met.
    let mut open: Vec<bool> = Vec::new();
    let mut drawings: Vec<bool> = Vec::new();
    loop {
        let event = reader
            .read_event()
            .map_err(|error| invalid(DOCUMENT, error.to_string()))?;
        let is_start = matches!(event, Event::Start(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.name();
                let name = name.as_ref();
                // Calibre matches these names with their usual prefixes, as written.
                let relationship = match name {
                    "a:blip" => relationship_id(&reader, &tag, "embed")?,
                    "v:imagedata" => relationship_id(&reader, &tag, "id")?,
                    _ => None,
                };
                // An image counts once, for every open drawing still without one.
                if let Some(id) = relationship
                    && drawings.contains(&false)
                {
                    drawings.fill(true);
                    if let Some(target) = targets.get(&id) {
                        match judge(entry_bytes(archive, target)?) {
                            Judgement::Cover(cover) => return Ok(Some(cover)),
                            Judgement::Stop => return Ok(None),
                            Judgement::Next => {}
                        }
                    }
                }
                if is_start {
                    let is_drawing = matches!(name, "w:drawing" | "w:pict");
                    if is_drawing {
                        drawings.push(false);
                    }
                    open.push(is_drawing);
                }
            }
            Event::End(_) => {
                if open.pop() == Some(true) {
                    drawings.pop();
                }
            }
            Event::Eof => return Ok(None),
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

/// What to do with an image.
enum Judgement {
    /// It is the cover.
    Cover(Cover),
    /// It is not; try the next.
    Next,
    /// Calibre stops looking (its size check divides by a zero width).
    Stop,
}

/// Whether `data` (an image, if present) is shaped and sized like a cover.
fn judge(data: Option<Vec<u8>>) -> Judgement {
    let Some(data) = data else {
        return Judgement::Next;
    };
    let Some((width, height)) = dimensions(&data) else {
        return Judgement::Next;
    };
    if width == 0 {
        return Judgement::Stop;
    }
    // Image sizes are far below 2^52, so the conversions are exact.
    #[expect(clippy::cast_precision_loss, reason = "image sizes are far below 2^52")]
    let ratio = height as f64 / width as f64;
    if (0.8..=1.8).contains(&ratio) && height * width >= MIN_AREA {
        Judgement::Cover(Cover::new(data))
    } else {
        Judgement::Next
    }
}

/// The relationship id in the attribute `local` (in the relationships namespace) of `tag`.
fn relationship_id(
    reader: &NsReader<&[u8]>,
    tag: &BytesStart<'_>,
    local: &str,
) -> Result<Option<String>, FormatError> {
    // Calibre reads `r:embed`, else `r:id`, whichever element it is.
    let mut found = (None, None);
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(|error| invalid(DOCUMENT, error.to_string()))?;
        let (resolved, name) = reader.resolver().resolve_attribute(attribute.key);
        let in_relationships = matches!(resolved, ResolveResult::Bound(namespace)
            if RELATIONSHIP_NAMESPACES.contains(&namespace.as_ref()));
        if !in_relationships {
            continue;
        }
        let value = || {
            attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map(std::borrow::Cow::into_owned)
                .map_err(|error| invalid(DOCUMENT, error.to_string()))
        };
        match name.as_ref() {
            "embed" => found.0 = Some(value()?),
            "id" => found.1 = Some(value()?),
            _ => {}
        }
    }
    // The XPath requires the attribute the element is matched by.
    let required = if local == "embed" { &found.0 } else { &found.1 };
    if required.is_none() {
        return Ok(None);
    }
    Ok(found.0.filter(|id| !id.is_empty()).or(found.1))
}

/// The archive path of the main document: the package relationship of the office document
/// type (the last one, as Calibre keeps it), else the first entry named `document.xml` in any
/// folder.
fn main_document<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Option<String>, FormatError> {
    if let Some(text) = part_text(archive, RELATIONSHIPS)? {
        let root = parse_root(&text, "the DOCX package relationships")?;
        let target = root
            .element
            .elements()
            .filter(|relationship| relationship.local == "Relationship")
            .filter(|relationship| {
                relationship
                    .attribute("Type")
                    .is_some_and(|kind| kind.ends_with(DOCUMENT_TYPE_SUFFIX))
            })
            .filter_map(|relationship| relationship.attribute("Target"))
            .last();
        if let Some(target) = target {
            return Ok(Some(target.trim_start_matches('/').to_owned()));
        }
    }
    Ok(archive
        .file_names()
        .filter_map(Result::ok)
        .find(|name| name == "document.xml" || name.ends_with("/document.xml"))
        .map(std::borrow::Cow::into_owned))
}

/// The targets of the relationships of the part `name`, by id, as Calibre lists them: internal
/// targets joined to the part's folder with `/` (not resolved further), external ones as
/// written. A later relationship with the same id replaces an earlier one.
fn relationship_targets<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<HashMap<String, String>, FormatError> {
    let (folder, file) = name.rsplit_once('/').unwrap_or(("", name));
    let path = if folder.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{folder}/_rels/{file}.rels")
    };
    let Some(text) = part_text(archive, &path)? else {
        return Ok(HashMap::new());
    };
    let root = parse_root(&text, "the DOCX document relationships")?;
    let mut targets = HashMap::new();
    if root.element.local != "Relationships" {
        return Ok(targets);
    }
    for relationship in root.element.elements() {
        let (Some(_), Some(target), "Relationship") = (
            relationship.attribute("Type"),
            relationship.attribute("Target"),
            relationship.local.as_str(),
        ) else {
            continue;
        };
        let external = relationship.attribute("TargetMode") == Some("External");
        let target = if external || target.starts_with('#') {
            target.to_owned()
        } else {
            format!("{folder}/{}", target.trim_start_matches('/'))
        };
        targets.insert(
            relationship.attribute("Id").unwrap_or_default().to_owned(),
            target,
        );
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::io::{Cursor, Write as _};

    use image::{DynamicImage, ImageFormat, RgbImage};
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    /// A PNG of `width` by `height`.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(RgbImage::new(width, height))
            .write_to(&mut out, ImageFormat::Png)
            .expect("encodes");
        out.into_inner()
    }

    /// The cover of a document with `body` and media `images` (named by relationship id).
    fn cover_of(body: &str, images: &[(&str, Vec<u8>)]) -> Option<Vec<u8>> {
        let relationships = images.iter().fold(String::new(), |mut out, (id, _)| {
            // Writing into a `String` cannot fail.
            let _ = write!(
                out,
                r#"<Relationship Id="{id}" Type="image" Target="media/{id}"/>"#
            );
            out
        });
        let document = format!(
            r#"<w:document xmlns:w="w" xmlns:a="a" xmlns:v="v" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{body}</w:body></w:document>"#
        );
        let package_relationships = r#"<Relationships><Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="/word/document.xml"/></Relationships>"#;
        let mut entries: Vec<(String, Vec<u8>)> = vec![
            (
                "_rels/.rels".to_owned(),
                package_relationships.as_bytes().to_vec(),
            ),
            ("word/document.xml".to_owned(), document.into_bytes()),
            (
                "word/_rels/document.xml.rels".to_owned(),
                format!("<Relationships>{relationships}</Relationships>").into_bytes(),
            ),
        ];
        entries.extend(
            images
                .iter()
                .map(|(id, data)| (format!("word/media/{id}"), data.clone())),
        );
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            writer
                .start_file(name, SimpleFileOptions::default())
                .expect("entry");
            writer.write_all(&data).expect("entry data");
        }
        let mut archive =
            ZipArchive::new(Cursor::new(writer.finish().expect("finish").into_inner()))
                .expect("readable archive");
        cover(&mut archive)
            .expect("readable document")
            .map(Cover::into_data)
    }

    fn drawing(id: &str) -> String {
        format!(
            r#"<w:drawing><a:graphic><a:blip r:embed="{id}"/><a:blip r:embed="x"/></a:graphic></w:drawing>"#
        )
    }

    #[test]
    fn the_first_cover_shaped_image_of_a_drawing_is_the_cover() {
        let tall = png(400, 600);
        let body = format!("{}{}{}", drawing("small"), drawing("wide"), drawing("tall"));
        let images = [
            ("small", png(100, 100)),
            ("wide", png(800, 400)),
            ("tall", tall.clone()),
        ];
        assert_eq!(cover_of(&body, &images), Some(tall.clone()));
        let vml = r#"<w:pict><v:shape><v:imagedata r:id="tall"/></v:shape></w:pict>"#;
        assert_eq!(cover_of(vml, &[("tall", tall.clone())]), Some(tall.clone()));
    }

    #[test]
    fn images_outside_drawings_or_too_small_are_not_covers() {
        let outside = r#"<w:p><a:blip r:embed="tall"/></w:p>"#;
        assert_eq!(cover_of(outside, &[("tall", png(400, 600))]), None);
        assert_eq!(
            cover_of(&drawing("small"), &[("small", png(300, 300))]),
            None
        );
        // Only the first image of a drawing is considered.
        let second = r#"<w:drawing><a:blip r:embed="small"/><a:blip r:embed="tall"/></w:drawing>"#;
        assert_eq!(
            cover_of(second, &[("small", png(10, 10)), ("tall", png(400, 600))]),
            None
        );
    }
}
