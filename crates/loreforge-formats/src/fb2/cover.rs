//! An FB2 book's cover: the `<binary>` its `<coverpage>` image links to, decoded from base64
//! the way Calibre decodes it.

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, XmlVersion};

use super::tree::FB2_NAMESPACE;
use crate::FormatError;
use crate::cover::Cover;
use crate::tree::{bound, invalid};

/// How errors name the document.
const DOCUMENT: &str = "the FB2 document";
/// The `XLink` namespace of the coverpage image's link.
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
/// Image media types Calibre's MIME table knows, which it accepts as named.
const KNOWN_IMAGE_TYPES: [&str; 14] = [
    "image/bmp",
    "image/gif",
    "image/ief",
    "image/jpeg",
    "image/png",
    "image/svg+xml",
    "image/tiff",
    "image/webp",
    "image/x-icon",
    "image/x-ms-bmp",
    "image/x-portable-anymap",
    "image/x-portable-bitmap",
    "image/x-portable-graymap",
    "image/x-portable-pixmap",
];
/// Image file extensions Calibre can tell an image type from, when a binary's own type is an
/// `image/` type it does not know.
const IMAGE_EXTENSIONS: [&str; 11] = [
    "jpg", "jpeg", "jpe", "png", "gif", "bmp", "webp", "svg", "tif", "tiff", "ico",
];

/// A `<binary>` element: its id, media type and the text before any child element.
#[derive(Debug, Default)]
struct Binary {
    id: String,
    content_type: Option<String>,
    text: String,
}

/// A `<binary>` being read.
#[derive(Debug)]
struct OpenBinary {
    binary: Binary,
    /// How many elements were open outside it.
    depth: usize,
    /// Whether a child element has ended its leading text.
    text_ended: bool,
}

/// The cover of the FB2 document `text`: the first `<binary>` whose id the first
/// `<coverpage><image xlink:href="#id">` names.
///
/// # Errors
///
/// [`FormatError::Xml`] if the document is malformed before the cover is found.
pub(super) fn cover(text: &str) -> Result<Option<Cover>, FormatError> {
    let mut reader = NsReader::from_str(text);
    let mut namespace: Option<String> = None;
    // For each open element: whether it is `<coverpage>`.
    let mut open: Vec<bool> = Vec::new();
    let mut wanted: Option<String> = None;
    // Binaries met before the coverpage named one.
    let mut seen: Vec<Binary> = Vec::new();
    let mut current: Option<OpenBinary> = None;
    loop {
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| invalid(DOCUMENT, error.to_string()))?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let element_namespace = bound(&resolved);
                // Calibre takes FB2 elements to be in the root's namespace.
                let fb2 = namespace.get_or_insert_with(|| {
                    element_namespace
                        .clone()
                        .filter(|namespace| !namespace.is_empty())
                        .unwrap_or_else(|| FB2_NAMESPACE.to_owned())
                });
                let in_fb2 = element_namespace.as_deref() == Some(fb2.as_str());
                let local = tag.local_name();
                let local = local.as_ref();
                if let Some(open_binary) = &mut current {
                    open_binary.text_ended = true;
                }
                if wanted.is_none() && in_fb2 && local == "image" && open.last() == Some(&true) {
                    wanted = cover_id(&reader, &tag)?;
                    if let Some(id) = &wanted {
                        // An id Calibre cannot put in its query finds nothing.
                        if id.contains('"') {
                            return Ok(None);
                        }
                        if let Some(binary) = seen.iter().find(|binary| &binary.id == id) {
                            return Ok(decode_binary(binary));
                        }
                    }
                }
                if in_fb2 && local == "binary" && current.is_none() {
                    let binary = Binary {
                        id: plain_attribute(&tag, "id")?.unwrap_or_default(),
                        content_type: plain_attribute(&tag, "content-type")?,
                        text: String::new(),
                    };
                    if is_empty {
                        if let Settled::Done(found) = finish(binary, wanted.as_deref(), &mut seen) {
                            return Ok(found);
                        }
                    } else {
                        current = Some(OpenBinary {
                            binary,
                            depth: open.len(),
                            text_ended: false,
                        });
                    }
                }
                if !is_empty {
                    open.push(in_fb2 && local == "coverpage");
                }
            }
            Event::End(_) => {
                open.pop();
                if current
                    .as_ref()
                    .is_some_and(|binary| binary.depth == open.len())
                    && let Some(OpenBinary { binary, .. }) = current.take()
                    && let Settled::Done(found) = finish(binary, wanted.as_deref(), &mut seen)
                {
                    return Ok(found);
                }
            }
            Event::Text(content) => {
                if let Some(open_binary) = current.as_mut().filter(|binary| !binary.text_ended) {
                    open_binary.binary.text.push_str(&content.xml10_content());
                }
            }
            Event::CData(content) => {
                if let Some(open_binary) = current.as_mut().filter(|binary| !binary.text_ended) {
                    open_binary.binary.text.push_str(&content.xml10_content());
                }
            }
            Event::Eof => return Ok(None),
            Event::GeneralRef(_)
            | Event::Comment(_)
            | Event::Decl(_)
            | Event::PI(_)
            | Event::DocType(_) => {}
        }
    }
}

/// The id a coverpage image links to: what follows `#` in its `xlink:href`; `None` without a
/// link, and an empty id (which finds no cover) without a `#`.
fn cover_id(reader: &NsReader<&[u8]>, tag: &BytesStart<'_>) -> Result<Option<String>, FormatError> {
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(|error| invalid(DOCUMENT, error.to_string()))?;
        let (resolved, local) = reader.resolver().resolve_attribute(attribute.key);
        let in_xlink =
            matches!(resolved, ResolveResult::Bound(namespace) if namespace.as_ref() == XLINK_NS);
        if in_xlink && local.as_ref() == "href" {
            let value = attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|error| invalid(DOCUMENT, error.to_string()))?;
            let id = value.split_once('#').map_or("", |(_, id)| id);
            return Ok(Some(id.to_owned()));
        }
    }
    Ok(None)
}

/// The value of the unprefixed attribute `name` of `tag`.
fn plain_attribute(tag: &BytesStart<'_>, name: &str) -> Result<Option<String>, FormatError> {
    let found = tag
        .try_get_attribute(name)
        .map_err(|error| invalid(DOCUMENT, error.to_string()))?;
    found
        .map(|attribute| {
            attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map(std::borrow::Cow::into_owned)
                .map_err(|error| invalid(DOCUMENT, error.to_string()))
        })
        .transpose()
}

/// What a finished binary settles.
enum Settled {
    /// The search is over, with this cover (or none).
    Done(Option<Cover>),
    /// The search goes on.
    Pending,
}

/// Settle a finished binary: the cover if it is the one wanted, the end of the search if the
/// coverpage names no id, else kept for a coverpage that may follow.
fn finish(binary: Binary, wanted: Option<&str>, seen: &mut Vec<Binary>) -> Settled {
    match wanted {
        Some("") => Settled::Done(None),
        Some(id) if binary.id == id => Settled::Done(decode_binary(&binary)),
        Some(_) => Settled::Pending,
        None => {
            seen.push(binary);
            Settled::Pending
        }
    }
}

/// The image in a binary, if Calibre accepts its media type and it has data.
fn decode_binary(binary: &Binary) -> Option<Cover> {
    let content_type = binary
        .content_type
        .as_deref()
        .unwrap_or("image/jpeg")
        .to_lowercase();
    let known = KNOWN_IMAGE_TYPES.contains(&content_type.as_str())
        || (content_type.starts_with("image/") && {
            let extension = binary
                .id
                .rsplit_once('.')
                .map(|(_, extension)| extension.to_lowercase());
            extension.is_some_and(|extension| IMAGE_EXTENSIONS.contains(&extension.as_str()))
        });
    let text = binary.text.trim();
    (known && !text.is_empty()).then(|| Cover::new(base64_decode(text)))
}

/// The value of a base64 character, `None` for anything else.
fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decode base64 the way Calibre's FB2 reader does: Python's lenient decoder first (other
/// characters skipped, data ending at complete padding), and if that fails (the data does not
/// end on a whole group), a fallback that keeps every group, as `FBReader` decodes.
fn base64_decode(text: &str) -> Vec<u8> {
    strict_base64(text).unwrap_or_else(|| lenient_base64(text))
}

/// Python's `base64.b64decode` without validation: characters outside the alphabet are
/// skipped, padding ends the data, and a final group that is not whole is an error.
fn strict_base64(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut group, mut filled, mut pads) = (0_u32, 0_u8, 0_u8);
    for &byte in text.as_bytes() {
        if byte == b'=' {
            if filled >= 2 {
                pads += 1;
                if filled + pads >= 4 {
                    // Complete padding: the partial group gives `filled - 1` bytes, and what
                    // follows is ignored.
                    let bytes = (group << (6 * (4 - u32::from(filled)))).to_be_bytes();
                    out.extend_from_slice(&bytes[1..usize::from(filled)]);
                    return Some(out);
                }
            }
            continue;
        }
        let Some(value) = base64_value(byte) else {
            continue;
        };
        pads = 0;
        group = (group << 6) | u32::from(value);
        filled += 1;
        if filled == 4 {
            out.extend_from_slice(&group.to_be_bytes()[1..]);
            (group, filled) = (0, 0);
        }
    }
    (filled == 0).then_some(out)
}

/// The `FBReader` decoder Calibre falls back to: each group of four values (`=` counting as 64,
/// other characters skipped) gives three bytes.
fn lenient_base64(text: &str) -> Vec<u8> {
    let values: Vec<u32> = text
        .bytes()
        .filter_map(|byte| {
            if byte == b'=' {
                Some(64)
            } else {
                base64_value(byte).map(u32::from)
            }
        })
        .collect();
    let mut out = Vec::with_capacity(values.len().div_ceil(4) * 3);
    for chunk in values.chunks(4) {
        let total = chunk
            .iter()
            .zip([18_u32, 12, 6, 0])
            .fold(0_u32, |total, (value, shift)| {
                total.wrapping_add(value << shift)
            });
        out.extend_from_slice(&total.to_be_bytes()[1..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_BASE64: &str = "iVBORw0KGgo=";

    fn book(description: &str, binaries: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
<description><title-info>{description}</title-info></description><body><p>x</p></body>{binaries}</FictionBook>"#
        )
    }

    #[test]
    fn the_coverpage_binary_is_decoded() -> Result<(), FormatError> {
        let text = book(
            r##"<coverpage><image l:href="#c.png"/></coverpage>"##,
            &format!(
                r#"<binary id="other" content-type="image/png">AAAA</binary>
<binary id="c.png" content-type="image/png">
{PNG_BASE64}
</binary>"#
            ),
        );
        let cover = cover(&text)?.expect("a cover");
        assert_eq!(cover.data(), b"\x89PNG\r\n\x1a\n");
        Ok(())
    }

    #[test]
    fn a_binary_before_the_coverpage_is_found() -> Result<(), FormatError> {
        let text = format!(
            r##"<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink"><binary id="c">{PNG_BASE64}</binary><description><title-info><coverpage><image l:href="#c"/></coverpage></title-info></description></FictionBook>"##
        );
        assert!(cover(&text)?.is_some());
        Ok(())
    }

    #[test]
    fn unknown_types_and_missing_links_give_no_cover() -> Result<(), FormatError> {
        let odd_type = book(
            r##"<coverpage><image l:href="#c"/></coverpage>"##,
            r#"<binary id="c" content-type="image/jpg">AAAA</binary>"#,
        );
        assert_eq!(cover(&odd_type)?, None);
        let by_extension = odd_type
            .replace("#c\"", "#c.jpg\"")
            .replace("id=\"c\"", "id=\"c.jpg\"");
        assert!(cover(&by_extension)?.is_some());
        let no_hash = book(
            r#"<coverpage><image l:href="c"/></coverpage>"#,
            r#"<binary id="c">AAAA</binary>"#,
        );
        assert_eq!(cover(&no_hash)?, None);
        Ok(())
    }

    #[test]
    fn base64_follows_python_then_fbreader() {
        assert_eq!(base64_decode("aGk=\n"), b"hi");
        assert_eq!(base64_decode("aG k=junk"), b"hi");
        assert_eq!(base64_decode("aGVsbG8"), lenient_base64("aGVsbG8"));
        assert_eq!(lenient_base64("aGk="), [b'h', b'i', 64]);
    }
}
